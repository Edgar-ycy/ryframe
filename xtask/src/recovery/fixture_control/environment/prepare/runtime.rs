//! 私有运行环境只证明文件与目录归属，不授权后续请求。
use super::{create_output, files, finish, output_path};
use crate::{
    Result,
    cli::SuccessorRuntimeEnvironment,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            cache::binding::source::relationship, digest, json as native, resources::common,
            target_verify::guard::Inputs,
        },
        fixture_control::path_text_canonical,
        inputs::document,
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const RECEIPT: &str = "successor-runtime.json";

pub(in crate::recovery::fixture_control) fn run(
    root: &Path,
    options: &SuccessorRuntimeEnvironment,
) -> Result<Value> {
    let path =
        validate_local_test_path(&options.relationship, root, LocalTestPathKind::ExistingFile)?;
    let directory = output_path(root, &options.output)?;
    require_sibling(&path, &options.output)?;
    let parent = path.parent().ok_or("后继关系缺少父目录")?;
    let directory = directory.components().collect::<std::path::PathBuf>();
    path_text_canonical(&path, "已签后继关系")?;
    let parent_guard = Inputs::directory(parent)?;
    let descriptor = json!({"path":path,"bytes":options.bytes,"sha256":options.sha256});
    if options.bytes == 0
        || options.bytes > document::MAX_JSON_BYTES
        || fs::symlink_metadata(&path)?.len() != options.bytes
    {
        return Err("后继关系长度与签发结果不符或超限".into());
    }
    let held = Inputs::open([path.clone()])?;
    let relation = relationship::read_successor(root, &descriptor)?;
    disjoint(&relation, &directory)?;
    let check = || -> Result<()> {
        parent_guard.check()?;
        held.check()?;
        if common::binding(&path)? != descriptor {
            return Err("已签后继关系在运行环境签发期间变化".into());
        }
        Ok(())
    };
    check()?;
    create_output(&directory)?;
    let owned = Inputs::directory(&directory)?;
    let result = publish(root, &directory, &descriptor, &relation, || {
        owned.check()?;
        check()
    });
    // 目录身份丢失时禁止给替代目录补写失败标记。
    parent_guard.check()?;
    owned.check()?;
    finish(&directory, result)
}

fn require_sibling(path: &Path, directory: &Path) -> Result<()> {
    let parent = path.parent().ok_or("后继关系缺少父目录")?;
    let leaf = directory
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("后继环境目录名无效")?;
    if !directory.is_absolute()
        || directory.parent() != Some(parent)
        || !leaf
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        || leaf.ends_with('.')
        || directory.to_string_lossy().replace('\\', "/")
            != parent.join(leaf).to_string_lossy().replace('\\', "/")
    {
        return Err("后继运行环境必须使用关系文件同级的独立规范新目录".into());
    }
    Ok(())
}

fn disjoint(relation: &Value, output: &Path) -> Result<()> {
    for side in ["seed", "previous_candidate", "measurement", "candidate"] {
        let paths = native::array(
            &relation["collision_projection"][side]["paths"],
            "后继保护路径",
        )?;
        if paths.is_empty() {
            return Err("后继关系保护路径为空".into());
        }
        for entry in paths {
            if relationship::paths_overlap(
                native::text(&entry["identity"], "后继路径身份")?,
                &output.to_string_lossy(),
            ) {
                return Err("后继运行环境与受保护路径重叠".into());
            }
        }
    }
    Ok(())
}

fn publish(
    root: &Path,
    directory: &Path,
    descriptor: &Value,
    relation: &Value,
    check: impl Fn() -> Result<()>,
) -> Result<Value> {
    check()?;
    validate_local_test_path(directory, root, LocalTestPathKind::ExistingDirectory)?;
    path_text_canonical(directory, "新运行环境目录")?;
    #[cfg(windows)]
    crate::windows_acl::secure_directory(directory)?;
    files::private_permissions(directory, true)?;
    let tmp = directory.join("tmp");
    fs::create_dir(&tmp)?;
    files::private_permissions(&tmp, true)?;
    let tmp_guard = Inputs::directory(&tmp)?;
    let private = runtime_document(&tmp)?;
    let path = directory.join("environment.json");
    check()?;
    native::publish_new(&path, &private, "私有运行环境")?;
    files::private_permissions(&path, false)?;
    let environment = Inputs::open([path])?;
    let receipt = verify_material(root, directory, descriptor, relation, false, true)?;
    check()?;
    environment.check()?;
    tmp_guard.check()?;
    let output = directory.join(RECEIPT);
    native::publish_new(&output, &receipt, "后继运行环境收据")?;
    files::private_permissions(&output, false)?;
    let held = Inputs::open([output.clone()])?;
    let issued = common::binding(&output)?;
    let (verified, env, tmp_id) = read(root, &issued, descriptor, true)?;
    if verified != *relation {
        return Err("签发期间后继关系发生变化".into());
    }
    if env != receipt["environment"] || tmp_id != receipt["temporary_directory"] {
        return Err("后继环境签发前后变化".into());
    }
    check()?;
    environment.check()?;
    tmp_guard.check()?;
    held.check()?;
    Ok(json!({"status":"environment_only","receipt":issued,
        "ready_for_execution":false,"restore_qualified":false,"services_started":false,"remote_writes":0}))
}

/// 首次接收需验证目录位置、权限及临时目录为空。后续阶段只允许使用原签收描述符。
pub(in crate::recovery::fixture_control) fn read(
    root: &Path,
    receipt_binding: &Value,
    relationship_binding: &Value,
    first: bool,
) -> Result<(Value, Value, Value)> {
    let relation = relationship::read_successor(root, relationship_binding)?;
    let (environment, temporary) = read_verified(
        root,
        receipt_binding,
        relationship_binding,
        &relation,
        first,
    )?;
    Ok((relation, environment, temporary))
}

fn read_verified(
    root: &Path,
    receipt_binding: &Value,
    relationship_binding: &Value,
    verified_relationship: &Value,
    first: bool,
) -> Result<(Value, Value)> {
    let path = bound_path(root, receipt_binding, "后继运行环境收据")?;
    let relation_path = bound_path(root, relationship_binding, "已签后继关系")?;
    let directory = path.parent().ok_or("后继运行环境收据缺少父目录")?;
    if path.file_name() != Some(std::ffi::OsStr::new(RECEIPT)) {
        return Err("运行环境收据文件名不同".into());
    }
    if first {
        require_sibling(&relation_path, directory)?;
        disjoint(verified_relationship, directory)?;
    }
    let tmp = directory.join("tmp");
    let parent = Inputs::directory(directory)?;
    let temporary = Inputs::directory(&tmp)?;
    let held = Inputs::open([
        path.clone(),
        relation_path,
        directory.join("environment.json"),
    ])?;
    let (_, relation) = document::bound_file(root, relationship_binding, "已签后继关系")?;
    if relation.raw != document::canonical_bytes(verified_relationship)?
        || verified_relationship["format_version"] != 2
        || verified_relationship["kind"] != "ryframe-candidate-successor-relationship"
        || verified_relationship["ready_for_execution"] != false
        || verified_relationship["restore_qualified"] != false
        || verified_relationship["remote_writes"] != 0
    {
        return Err("运行环境绑定的后继关系与已核验原件不同".into());
    }
    let (_, issued) = document::bound_file(root, receipt_binding, "后继运行环境收据")?;
    let expected = verify_material(
        root,
        directory,
        relationship_binding,
        verified_relationship,
        true,
        first,
    )?;
    if issued.raw != document::canonical_bytes(&expected)? {
        return Err("运行环境收据与关系、配置或临时目录身份不符".into());
    }
    held.check()?;
    temporary.check()?;
    parent.check()?;
    Ok((
        expected["environment"].clone(),
        expected["temporary_directory"].clone(),
    ))
}

fn bound_path(root: &Path, binding: &Value, label: &str) -> Result<std::path::PathBuf> {
    let expected = document::binding_shape(binding, label)?;
    let path = validate_local_test_path(&expected.path, root, LocalTestPathKind::ExistingFile)?;
    let normalized = path.components().collect::<std::path::PathBuf>();
    let metadata = fs::symlink_metadata(&path)?;
    if normalized.as_os_str() != path.as_os_str()
        || common::link_count_for(&path, &metadata)? != 1
        || expected.bytes > document::MAX_JSON_BYTES
        || expected.bytes != metadata.len()
    {
        return Err("后继环境绑定路径、文件长度或链接数不符".into());
    }
    path_text_canonical(&path, label)?;
    Ok(path)
}

fn verify_material(
    root: &Path,
    directory: &Path,
    descriptor: &Value,
    relation: &Value,
    issued: bool,
    first: bool,
) -> Result<Value> {
    verify_members(directory, issued, first)?;
    let tmp = directory.join("tmp");
    let private = runtime_document(&tmp)?;
    let (device, inode) = common::device_inode_for(&tmp, &fs::symlink_metadata(&tmp)?)?;
    let temporary = json!({"path":private["environment"]["TEMP"],"device":device,"inode":inode});
    verify_temporary(root, &tmp, &temporary, first)?;
    let binding = common::binding(&directory.join("environment.json"))?;
    let (_, actual) = document::bound_file(root, &binding, "私有运行环境")?;
    if actual.raw != document::canonical_bytes(&private)? {
        return Err("私有运行环境回读不符".into());
    }
    let scope = native::text(&relation["target"]["scope_id"], "已签后继范围")?;
    if scope.is_empty() {
        return Err("后继运行环境缺少目标范围".into());
    }
    Ok(
        json!({"format_version":1,"kind":"reference-fixture-successor-runtime-environment",
        "status":"environment_only","side":"candidate","scope_id":scope,
        "relationship":descriptor,"environment":binding,"environment_sha256":digest::plan_hash(&private["environment"])?,
        "temporary_directory":temporary,"ready_for_execution":false,"restore_qualified":false,"services_started":false,"remote_writes":0}),
    )
}

fn runtime_document(tmp: &Path) -> Result<Value> {
    let path = path_text_canonical(tmp, "后继临时目录")?;
    Ok(json!({"environment":{"APP_ENV":"test","TEMP":path,"TMP":path}}))
}

fn verify_temporary(root: &Path, tmp: &Path, identity: &Value, first: bool) -> Result<()> {
    if common::directory_identity(root, identity)? != tmp
        || (first && fs::read_dir(tmp)?.next().transpose()?.is_some())
    {
        return Err("后继临时目录被替换或非空".into());
    }
    Ok(())
}

fn verify_members(directory: &Path, issued: bool, first: bool) -> Result<()> {
    let expected: &[&str] = if issued {
        &["environment.json", "tmp", RECEIPT]
    } else {
        &["environment.json", "tmp"]
    };
    let mut count = 0;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("后继运行环境成员名无效")?;
        if !expected.contains(&name) {
            return Err("后继运行环境包含未知成员".into());
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if digest::linked(&metadata)
            || (name == "tmp" && !metadata.is_dir())
            || (name != "tmp"
                && (!metadata.is_file() || common::link_count_for(&path, &metadata)? != 1))
        {
            return Err("后继运行环境文件或目录身份无效".into());
        }
        if name == "tmp" && !first {
            count += 1;
            continue;
        }
        #[cfg(windows)]
        crate::windows_acl::read(&path)?.verify_mysql(false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if name == "tmp" { 0o700 } else { 0o600 };
            if metadata.permissions().mode() & 0o7777 != mode {
                return Err("后继运行环境成员权限无效".into());
            }
        }
        count += 1;
    }
    #[cfg(windows)]
    if first {
        crate::windows_acl::read(directory)?.verify_mysql(true)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if first && fs::symlink_metadata(directory)?.permissions().mode() & 0o7777 != 0o700 {
            return Err("后继运行环境目录权限无效".into());
        }
    }
    if count != expected.len() {
        return Err("后继运行环境成员缺失".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/environment/prepare_runtime.rs"]
mod tests;
