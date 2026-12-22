//! 从已核验的执行来源直接生成独立测量秘密集，不依赖测量审阅或环境。
use super::{GuardError, facts, files, finish};
use crate::{
    Result,
    local_test_path::LocalTestPathKind,
    recovery::{
        clone::native::target_verify::input::request_physical::defaults_connection,
        fixture_control::{
            file_binding, read_json, source_pair::execution, validate_path, write_new,
        },
    },
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn require_private_path(tree: &Path, path: &Path) -> Result<()> {
    let boundary = tree.join(".local-tests/reference-fixture");
    let child = path
        .strip_prefix(&boundary)
        .ok()
        .and_then(|rest| rest.iter().next())
        .ok_or("测量目录必须在执行树 reference-fixture 下")?;
    if path.parent() != Some(boundary.as_path())
        || !path.is_absolute()
        || child.as_encoded_bytes().eq_ignore_ascii_case(b"secrets")
    {
        return Err("测量不得使用默认秘密目录".into());
    }
    Ok(())
}

fn client(root: &Path, path: &Path) -> Result<(Value, Value, Vec<u8>)> {
    validate_path(path, root, LocalTestPathKind::ExistingFile, "测量凭据")?;
    let binding = file_binding(path, "测量凭据")?;
    let bytes = fs::read(path)?;
    let fields = defaults_connection(
        root,
        &json!({"defaults_file":path,"defaults_sha256":binding["sha256"],"database":"measurement"}),
    )
    .map_err(|_| GuardError("MySQL 客户端配置无效"))?;
    if file_binding(path, "测量凭据")? != binding || !files::matches_bytes(&binding, &bytes) {
        return Err("MySQL 客户端配置发生变化".into());
    }
    Ok((binding, fields, bytes))
}

fn independent(original: &Value, selected: &Value) -> Result<()> {
    if selected["host"] != "127.0.0.1"
        || selected["tls_mode"] != "required"
        || !matches!(selected["port"].as_u64(), Some(1024..=65535))
        || original["port"] == selected["port"]
        || original["username"]
            .as_str()
            .ok_or("缺少原账号")?
            .eq_ignore_ascii_case(selected["username"].as_str().ok_or("缺少新账号")?)
        || original["password"] == selected["password"]
    {
        return Err("测量必须绑定新端口、独立账号和密码的本机 TLS MySQL 客户端".into());
    }
    Ok(())
}

fn distinct(values: &files::Contents, prior: &files::Frozen) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for (set, is_new) in [(&prior.contents, false), (values, true)] {
        for name in &files::NAMES[1..] {
            let value = std::str::from_utf8(&set[*name])
                .map_err(|_| GuardError("测量秘密必须为 UTF-8"))?
                .trim();
            if value.is_empty() || (!seen.insert(value) && is_new) {
                return Err("测量秘密不能为空、重复或复用原秘密".into());
            }
        }
    }
    prior.check()
}

fn inputs(
    root: &Path,
    publication: &Value,
    descriptor: &Value,
    path: &Path,
) -> Result<(Value, Vec<u8>, Value, files::Frozen)> {
    let original = Path::new(
        publication["original"]["paths"]["backend"]
            .as_str()
            .ok_or("原始来源缺失")?,
    );
    let tree = Path::new(
        publication["published"]["backend"]["path"]
            .as_str()
            .ok_or("发布根缺失")?,
    );
    let private = root.join(".local-tests/measurement-private");
    if path.parent() != Some(private.as_path())
        || [tree, original]
            .iter()
            .any(|base| private.starts_with(base) || base.starts_with(&private))
    {
        return Err("独立客户端必须在协调后端隔离的 measurement-private 目录内".into());
    }
    let previous = files::Frozen::open(root, original, None)?;
    let old = previous.bindings[files::NAMES[0]]["path"]
        .as_str()
        .ok_or("原 MySQL 客户端路径缺失")?;
    let (prior, original_client, _) = client(root, Path::new(old))?;
    let (binding, fields, bytes) = client(root, path)?;
    independent(&original_client, &fields)?;
    if previous.bindings[files::NAMES[0]] != prior {
        return Err("原 MySQL 绑定漂移".into());
    }
    previous.check()?;
    Ok((
        json!({"execution_source":descriptor,"original_files":previous.bindings,"mysql_client":binding}),
        bytes,
        fields["port"].clone(),
        previous,
    ))
}

fn fresh(bytes: Vec<u8>) -> Result<files::Contents> {
    let mut values = files::Contents::new();
    values.insert(files::NAMES[0].into(), bytes);
    for name in &files::NAMES[1..] {
        let mut random = [0u8; 32];
        rustls::crypto::aws_lc_rs::default_provider()
            .secure_random
            .fill(&mut random)
            .map_err(|_| "独立秘密随机数生成失败")?;
        let encoded = URL_SAFE_NO_PAD.encode(random);
        let value = match *name {
            "rustfs-access-key.txt" => encoded[..20].to_owned(),
            "rustfs-secret-key.txt" => encoded[..40].to_owned(),
            "reset-admin-password.txt" => {
                let value = format!("Aa1!{encoded}");
                super::super::guards::reset_password(&json!({"admin_password":value}))?;
                value
            }
            _ => encoded,
        };
        values.insert((*name).into(), format!("{value}\n").into_bytes());
    }
    Ok(values)
}

pub(super) fn generate(
    root: &Path,
    receipt: &Path,
    mysql: &Path,
    output: &Path,
    after_sync: &mut impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    validate_path(receipt, root, LocalTestPathKind::ExistingFile, "执行来源")?;
    let canonical = crate::recovery::fixture_control::portable_path(&fs::canonicalize(receipt)?);
    let descriptor = file_binding(&canonical, "执行来源")?;
    let publication = execution::verify(root, &descriptor)?;
    let tree = Path::new(
        publication["published"]["backend"]["path"]
            .as_str()
            .ok_or("发布后端缺失")?,
    );
    facts::output(root, tree, output)?;
    require_private_path(tree, output)?;
    let (source, bytes, _, previous) = inputs(root, &publication, &descriptor, mysql)?;
    let contents = fresh(bytes)?;
    distinct(&contents, &previous)?;
    crate::ci::databases::files::private_directory(output)
        .map_err(|_| GuardError("测量秘密目录创建或权限限制失败"))?;
    let mut stage = "写入独立秘密";
    let result = (|| {
        files::publish(output, &contents, after_sync)?;
        stage = "复核执行来源和客户端";
        if execution::verify(root, &descriptor)? != publication
            || inputs(root, &publication, &descriptor, mysql)?.0 != source
        {
            return Err("测量来源发生变化".into());
        }
        stage = "核对七文件并发布收据";
        let bindings = files::verify(output, &contents)?;
        let path = output.join("secret-set.json");
        let manifest = json!({"format_version":1,"kind":"reference-fixture-secret-set","status":"generated","source":source,"files":bindings});
        write_new(&path, &manifest)?;
        if read_json(&path, "测量秘密收据", 16 * 1024 * 1024)? != manifest
            || files::Frozen::open(root, tree, Some(output))?.bindings != bindings
        {
            return Err("测量秘密收据发布后变化".into());
        }
        Ok(())
    })();
    finish(output, false, stage, result)
}

pub(in crate::recovery::fixture_control) fn verify_review(
    root: &Path,
    publication: &Value,
    review: &Value,
    directory: Option<&Path>,
) -> Result<()> {
    let databases = review["scopes"]["candidate"]["databases"]
        .as_array()
        .filter(|rows| rows.len() == 4)
        .ok_or("测量四库缺失")?;
    let path = Path::new(
        databases[0]["connection_file"]
            .as_str()
            .ok_or("测量客户端缺失")?,
    );
    let parent = path.parent().ok_or("测量秘密目录缺失")?;
    if directory.is_some_and(|selected| selected != parent) {
        return Err("测量秘密目录不匹配".into());
    }
    let binding = verify(
        root,
        publication,
        &review["execution_source"],
        parent,
        &databases[0]["port"],
    )?;
    if review["measurement_secret_set"] != binding["receipt"]
        || databases
            .iter()
            .any(|row| row["connection_file"] != binding["client"]["path"])
    {
        return Err("测量秘密收据与审阅不一致".into());
    }
    crate::recovery::fixture_control::review::registered::verify(root, review, &binding)
}

pub(in crate::recovery::fixture_control) fn verify(
    root: &Path,
    publication: &Value,
    descriptor: &Value,
    directory: &Path,
    port: &Value,
) -> Result<Value> {
    let tree = Path::new(
        publication["published"]["backend"]["path"]
            .as_str()
            .ok_or("发布后端缺失")?,
    );
    require_private_path(tree, directory)?;
    let default = tree.join(".local-tests/reference-fixture/secrets");
    if default.try_exists()? && fs::canonicalize(default)? == fs::canonicalize(directory)? {
        return Err("测量不得使用默认秘密目录".into());
    }
    let frozen = files::Frozen::open(root, tree, Some(directory))?;
    let receipt = directory.join("secret-set.json");
    let saved = file_binding(&receipt, "测量秘密收据")?;
    let document = read_json(&receipt, "测量秘密收据", 16 * 1024 * 1024)?;
    let mysql = Path::new(
        document["source"]["mysql_client"]["path"]
            .as_str()
            .ok_or("测量客户端来源缺失")?,
    );
    let (source, bytes, actual, previous) = inputs(root, publication, descriptor, mysql)?;
    distinct(&frozen.contents, &previous)?;
    if source["execution_source"] != document["source"]["execution_source"] {
        return Err("测量秘密集绑定的执行来源不符".into());
    }
    if source != document["source"] {
        return Err("测量秘密集的原文件或客户端来源不符".into());
    }
    if actual != *port
        || frozen.contents[files::NAMES[0]] != bytes
        || document["files"] != frozen.bindings
        || file_binding(&receipt, "测量秘密收据")? != saved
    {
        return Err("测量秘密来源、端口或内容不符".into());
    }
    frozen.check()?;
    Ok(json!({"client":frozen.bindings[files::NAMES[0]],"receipt":saved}))
}
