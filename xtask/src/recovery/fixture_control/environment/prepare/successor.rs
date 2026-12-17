//! 只为已封存的独立候选生成新配置，不签发首代 bootstrap 或 fresh 请求。
use super::{configuration, files, finish, mysql_path, output, output_path, plan, render};
use crate::{
    Result,
    cli::SuccessorEnvironment,
    local_test_path::{LocalTestPathKind, same_local_test_file, validate_local_test_path},
    recovery::{
        clone::native::{
            cache::binding::source::relationship,
            digest, json as native, maintenance,
            target_verify::{
                guard::Inputs,
                input::{
                    request_physical,
                    request_review::candidate::{SuccessorInputs, validate_successor},
                },
            },
        },
        fixture_control::{
            file_binding, path_text_canonical,
            request::CandidateConfiguration,
            review::{
                successor::{check_root, disjoint_output},
                successor_origin::{self, VerifiedOrigin},
            },
        },
        inputs::document::{self, Document},
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "successor/bound.rs"]
pub(in crate::recovery::fixture_control) mod bound;

#[cfg(windows)]
#[path = "successor/held.rs"]
mod held;

struct Context {
    review: Document,
    origin: VerifiedOrigin,
    projection: Value,
    previous: CandidateConfiguration,
    bootstrap: Document,
    publication: Document,
    execution: PathBuf,
    maintenance: PathBuf,
    secrets: files::Secrets,
    mysql: PathBuf,
    held: Inputs,
}

fn validate_projection(review: &Value, origin: &VerifiedOrigin) -> Result<Value> {
    validate_successor(
        review,
        "candidate",
        &SuccessorInputs {
            original: &origin.original,
            measurement: &origin.measurement,
            original_review: &origin.original_review,
            measurement_review: &origin.measurement_review,
            failed_output: &origin.failed_output,
        },
    )
}

fn open_origin(root: &Path, review: &Value) -> Result<VerifiedOrigin> {
    let provenance = &review["successor"];
    let original = document::binding_shape(&provenance["original_review"], "原候选审阅")?;
    let failed = document::binding_shape(&provenance["failed_output"], "原失败输出")?;
    let measurement = document::binding_shape(&provenance["measurement_review"], "独立测量审阅")?;
    successor_origin::verify(root, &original.path, &failed.path, &measurement.path)
}

fn require_file(root: &Path, provided: &Path, descriptor: &Value) -> Result<PathBuf> {
    let bound = document::binding_shape(descriptor, "原批准文件")?;
    if !same_local_test_file(root, provided, &bound.path)?
        || file_binding(&bound.path, "原批准文件")? != *descriptor
    {
        return Err("指定文件与原批准路径或摘要不同".into());
    }
    Ok(bound.path)
}

fn verify_secrets(actual: &Value, mysql: &Value, expected: &Value) -> Result<()> {
    let client = &actual["mysql-client.cnf"];
    if actual.as_object().is_none_or(|files| files.len() != 7)
        || !client.is_object()
        || !mysql.is_object()
    {
        return Err("私有文件集合不完整".into());
    }
    let mut bound = actual.clone();
    bound["mysql-client.cnf"] = mysql.clone();
    if client["bytes"] != mysql["bytes"]
        || client["sha256"] != mysql["sha256"]
        || bound != *expected
    {
        return Err("私有文件或 MySQL 客户端与原候选登记不同".into());
    }
    Ok(())
}

impl Context {
    fn open(
        root: &Path,
        review_path: &Path,
        options: Option<&SuccessorEnvironment>,
    ) -> Result<Self> {
        #[cfg(windows)]
        if options.is_some() {
            held::reject_publish()?;
        }
        let path = validate_local_test_path(review_path, root, LocalTestPathKind::ExistingFile)?;
        let review = document::read(&path, root, "后继审阅")?;
        let origin = open_origin(root, &review.value)?;
        let projection = validate_projection(&review.value, &origin)?;
        // 仅原第一版审阅可进入原双仓来源、预检和已登记私有配置核验。
        let previous = relationship::direct_candidate_environment(root, &origin.relation)?;
        let (_, bootstrap) = document::bound_file(root, &previous.binding, "原候选环境")?;
        let receipt = &bootstrap.value;
        let plan = &receipt["plan"];
        let registered = |key: &str, selected: Option<&Path>| {
            let binding = document::binding_shape(&plan[key], "原候选登记输入")?;
            require_file(root, selected.unwrap_or(&binding.path), &plan[key])
        };
        let source = registered(
            "execution_source",
            options.map(|o| o.execution_source.as_path()),
        )?;
        let publication = document::read(&source, root, "原执行源码")?;
        let maintenance = registered(
            "maintenance_build",
            options.map(|o| o.maintenance_build.as_path()),
        )?;
        let execution = PathBuf::from(native::text(
            &publication.value["published"]["backend"]["path"],
            "执行树",
        )?);
        let mut registered = origin.original_review.clone();
        registered["canonical_sha256"] = json!(digest::plan_hash(&origin.original)?);
        if plan["review"] != registered
            || receipt["maintenance"] != plan["maintenance_build"]
            || receipt["execution_backend"] != json!(execution)
            || projection["candidate"]["backend_dir"] != json!(execution)
            || plan["side"] != "candidate"
        {
            return Err("原候选执行树、侧或维护绑定不符".into());
        }
        let original = Path::new(native::text(
            &publication.value["original"]["paths"]["backend"],
            "原始后端",
        )?);
        let expected = &receipt["secret_files"];
        let selected = document::binding_shape(&expected["redis-password.txt"], "原应用秘密绑定")?;
        let directory = selected.path.parent().ok_or("原私有目录缺失")?;
        if validate_local_test_path(
            options.map_or(directory, |o| o.secrets_dir.as_path()),
            root,
            LocalTestPathKind::ExistingDirectory,
        )? != directory
        {
            return Err("必须显式使用原候选登记的应用私有目录".into());
        }
        let secrets = files::Secrets::open(root, original, Some(directory))?;
        let mysql = mysql_path(&projection["candidate"])?;
        verify_secrets(&secrets.bindings, &files::binding(&mysql)?, expected)?;
        let mut paths = vec![
            review.path.clone(),
            bootstrap.path.clone(),
            source,
            maintenance.clone(),
            execution.join("config/app.toml"),
            mysql.clone(),
        ];
        for descriptor in secrets.bindings.as_object().ok_or("缺少秘密集")?.values() {
            paths.push(document::binding_shape(descriptor, "已登记私有文件")?.path);
        }
        paths.sort();
        paths.dedup();
        let held = Inputs::open(paths)?;
        let context = Self {
            review,
            origin,
            projection,
            previous,
            bootstrap,
            publication,
            execution,
            maintenance,
            secrets,
            mysql,
            held,
        };
        context.check()?;
        context.verify_maintenance(root)?;
        Ok(context)
    }

    fn verify_maintenance(&self, root: &Path) -> Result<()> {
        #[cfg(windows)]
        let protected = held::verify(root, self)?;
        #[cfg(not(windows))]
        let protected = {
            let _ = root;
            None
        };
        let verified = match protected {
            Some(receipt) => receipt,
            None => maintenance::verify(&self.execution, &self.maintenance)?,
        };
        if verified["source"] != self.bootstrap.value["maintenance_source"] {
            return Err("维护构建来源与原候选不同".into());
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        self.held.check()?;
        self.review.assert_unchanged()?;
        self.origin.check()?;
        self.previous.check()?;
        self.bootstrap.assert_unchanged()?;
        self.publication.assert_unchanged()?;
        self.secrets.check()?;
        verify_secrets(
            &self.secrets.bindings,
            &files::binding(&self.mysql)?,
            &self.bootstrap.value["secret_files"],
        )?;
        if validate_projection(&self.review.value, &self.origin)? != self.projection {
            return Err("后继审阅投影变化".into());
        }
        Ok(())
    }

    fn output(&self, root: &Path, path: &Path) -> Result<PathBuf> {
        let directory = output_path(root, path)?;
        output::validate(root, &self.publication.value, &directory)?;
        let parent = self.execution.join(".local-tests/reference-fixture");
        let candidate = Path::new(native::text(&self.projection["future_root"], "后继运行根")?);
        validate_local_test_path(candidate, root, LocalTestPathKind::NewDirectory)?;
        disjoint_output(
            &directory,
            &self.origin.old_work,
            &self.origin.original,
            &self.origin.measurement,
            candidate,
        )?;
        // 只允许直接同级新目录，不能嵌入旧环境、私有集、运行树或数据库目录。
        check_root(
            &self.execution,
            &directory,
            &self.origin.original,
            &self.origin.measurement,
        )?;
        path_text_canonical(&parent, "原参考夹具目录")?;
        Ok(directory)
    }
}

fn parsed(text: &str) -> Result<Value> {
    let table = text
        .parse::<toml::Table>()
        .map_err(|_| "后继私有配置无法解析")?;
    serde_json::to_value(table).map_err(|_| "后继私有配置无法核对".into())
}

fn verify_render(settings: &Value, client: &Value, actual: &Value) -> Result<()> {
    let rendered = configuration::text(settings)?;
    let mut expected = parsed(rendered["text"].as_str().ok_or("缺少配置正文")?)?;
    for key in ["username", "password"] {
        expected["database"]["primary"][key] = client[key].clone();
        for target in expected["tenant_data"]["targets"]
            .as_array_mut()
            .ok_or("缺少租户配置")?
        {
            target[key] = client[key].clone();
        }
    }
    if expected != *actual {
        return Err("新配置回读与候选投影或原凭据不符".into());
    }
    Ok(())
}

fn settings_for(root: &Path, context: &Context) -> Result<(Value, Value, Value)> {
    let selected = &context.projection["candidate"];
    let databases = native::array(&selected["databases"], "后继四库")?;
    let shared = databases
        .iter()
        .find(|item| item["key"] == "shared-control")
        .ok_or("缺少共享控制库")?;
    let credentials = json!({"backend":root,"database":{"defaults_file":context.mysql,
        "defaults_sha256":context.bootstrap.value["secret_files"]["mysql-client.cnf"]["sha256"],
        "database":shared["database"]}});
    let client = request_physical::defaults_connection(root, &credentials["database"])?;
    if databases.len() != 4
        || databases
            .iter()
            .any(|item| item["host"] != client["host"] || item["port"] != client["port"])
    {
        return Err("四库与原客户端路由不一致".into());
    }
    let settings = configuration::settings(&json!({"selected":selected,"client":client,
        "values":context.secrets.values()?,"side":"candidate"}))?;
    Ok((settings, client, credentials))
}

fn render_private(root: &Path, context: &Context, directory: &Path) -> Result<Inputs> {
    let (settings, client, credentials) = settings_for(root, context)?;
    render::configuration(&context.execution, directory, &settings, &credentials)?;
    check_private(context, directory, &settings, &client)
}

fn check_private(
    context: &Context,
    directory: &Path,
    settings: &Value,
    client: &Value,
) -> Result<Inputs> {
    let common = directory.join("config/app.toml");
    let private = directory.join("config/app.test.toml");
    let held = Inputs::open([common.clone(), private.clone()])?;
    if fs::read(common)? != fs::read(context.execution.join("config/app.toml"))? {
        return Err("执行树公共配置回读不符".into());
    }
    verify_render(settings, client, &parsed(&fs::read_to_string(private)?)?)?;
    held.check()?;
    Ok(held)
}

fn verify_output(root: &Path, directory: &Path, published: bool) -> Result<()> {
    validate_local_test_path(directory, root, LocalTestPathKind::ExistingDirectory)?;
    #[cfg(windows)]
    crate::windows_acl::read(directory)?.verify_mysql(true)?;
    for path in [directory.to_path_buf(), directory.join("config")] {
        let mut expected = if path == directory {
            vec!["config"]
        } else {
            vec!["app.test.toml", "app.toml"]
        };
        if path == directory && published {
            expected.push("successor-environment.json");
        }
        let mut actual = fs::read_dir(&path)?
            .map(|item| item.map(|entry| entry.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        actual.sort();
        if actual
            != expected
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        {
            return Err("后继配置目录包含未知成员或缺少原件".into());
        }
    }
    #[cfg(windows)]
    for child in ["config", "config/app.toml", "config/app.test.toml"] {
        crate::windows_acl::read(&directory.join(child))?.verify_mysql(false)?;
    }
    Ok(())
}

fn publish(root: &Path, context: &Context, directory: &Path) -> Result<Value> {
    validate_local_test_path(directory, root, LocalTestPathKind::ExistingDirectory)?;
    #[cfg(windows)]
    crate::windows_acl::secure_directory(directory)?;
    files::private_permissions(directory, true)?;
    #[cfg(windows)]
    let owned = Inputs::directory(directory)?;
    context.check()?;
    let held = render_private(root, context, directory)?;
    let config = directory.join("config");
    let hash = render::digest(&context.execution, "test", &config)?;
    let receipt = configuration_receipt(context, &config, &hash)?;
    let path = directory.join("successor-environment.json");
    let check = |published| -> Result<()> {
        #[cfg(windows)]
        owned.check()?;
        context.check()?;
        held.check()?;
        validate_local_test_path(
            Path::new(native::text(
                &context.projection["future_root"],
                "后继运行根",
            )?),
            root,
            LocalTestPathKind::NewDirectory,
        )?;
        verify_output(root, directory, published)?;
        if render::digest(&context.execution, "test", &config)? != hash {
            return Err("后继配置摘要变化".into());
        }
        Ok(())
    };
    check(false)?;
    native::publish_new(&path, &receipt, "后继配置收据")?;
    let written = document::read(&path, root, "后继配置收据")?;
    if written.value != receipt {
        return Err("后继配置收据回读不一致".into());
    }
    plan::inputs(&json!({"backend":root,"plan":context.bootstrap.value["plan"]}))?;
    context.verify_maintenance(root)?;
    check(true)?;
    written.assert_unchanged()?;
    Ok(
        json!({"status":"configuration_only","receipt":document::binding(&written),
        "ready_for_execution":false,"services_started":false,"remote_writes":0}),
    )
}

fn configuration_receipt(context: &Context, config: &Path, hash: &str) -> Result<Value> {
    Ok(
        json!({"format_version":2,"kind":"reference-fixture-successor-configuration",
        "status":"configuration_only","ready_for_execution":false,"side":"candidate","app_env":"test",
        "review":document::binding(&context.review),"original_environment":context.previous.binding,
        "original_review":context.origin.original_review,"measurement_review":context.origin.measurement_review,
        "failed_output":context.origin.failed_output,"execution_source":document::binding(&context.publication),
        "maintenance_build":context.bootstrap.value["maintenance"],
        "secret_files_sha256":digest::plan_hash(&context.bootstrap.value["secret_files"])?,
        "scope_id":context.projection["candidate"]["scope_id"],"projection_sha256":digest::plan_hash(&context.projection)?,
        "config_dir":config,"configuration_sha256":hash,"services_started":false,"remote_writes":0}),
    )
}

pub(in crate::recovery::fixture_control) fn run(
    root: &Path,
    options: &SuccessorEnvironment,
) -> Result<Value> {
    let context = Context::open(root, &options.review, Some(options))?;
    let directory = context.output(root, &options.output)?;
    super::create_output(&directory)?;
    finish(&directory, publish(root, &context, &directory))
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/environment/prepare_successor.rs"]
mod tests;
