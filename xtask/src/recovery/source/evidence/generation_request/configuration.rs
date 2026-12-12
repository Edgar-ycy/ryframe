//! 请求绑定的配置窗口；新请求不从执行根或环境变量推断配置。
use crate::{
    Result,
    recovery::clone::native::{
        json as document, resources::common, s3::app_configuration, seed::generation::coordinator,
        target_verify::input::request_configuration::configuration_identity,
    },
};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) fn capture(backend: &Path, directory: &Path) -> Result<Value> {
    let canonical = crate::recovery::clone::native::target_verify::input::request_configuration::canonical_path(directory)?;
    if canonical != directory {
        return Err("来源配置必须是规范绝对目录".into());
    }
    for name in ["app.toml", "app.test.toml"] {
        let path = directory.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(error) if name == "app.toml" && error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
            Ok(_) => {
                crate::local_test_path::validate_external_existing_file(&path)?;
            }
        }
    }
    app_configuration::configuration_value(backend, directory, "test")
}

pub(crate) fn verify(backend: &Path, request: &Value) -> Result<Value> {
    coordinator::request(request)?;
    if request["format_version"].as_u64() == Some(1) {
        let execution = Path::new(document::text(&request["execution_backend"], "历史执行根")?);
        return app_configuration::configuration_value(
            execution,
            &execution.join("config"),
            "test",
        );
    }
    let expected = &request["configuration"];
    let directory = Path::new(document::text(&expected["directory"], "来源配置目录")?);
    let first = capture(backend, directory)?;
    if first != *expected {
        return Err("来源配置的目录、文件或缺省共同配置状态发生漂移；保留原请求，禁止重放".into());
    }
    let mut snapshots = Vec::new();
    app_configuration::load(backend, expected, &mut snapshots)?;
    if capture(backend, directory)? != first {
        return Err("来源配置在读取期间发生漂移，包括原缺省app.toml的出现".into());
    }
    app_configuration::unchanged(&snapshots)?;
    Ok(first)
}

pub(crate) fn directory(backend: &Path, request: &Value) -> Result<PathBuf> {
    let binding = verify(backend, request)?;
    Ok(PathBuf::from(document::text(
        &binding["directory"],
        "来源配置目录",
    )?))
}

pub(crate) fn for_start(backend: &Path, start: &Value) -> Result<(PathBuf, Value)> {
    let receipt = common::read_bound(backend, start, "来源原START")?;
    if receipt["kind"] == "restore-candidate-direct-session-intent" {
        let intent = super::super::candidate_direct::read_intent(backend, start)?;
        let role = common::read_bound(
            backend,
            &intent["admission"]["runtime"],
            "候选原 API 运行登记",
        )?;
        let execution = PathBuf::from(document::text(&role["backend_root"], "候选源执行根")?);
        let directory = Path::new(document::text(
            &role["api_config_dir"],
            "候选源 API 应用配置目录",
        )?);
        let configuration = capture(&execution, directory)?;
        if configuration != intent["api_configuration"]
            || role["scope_id"] != intent["admission"]["scope_id"]
        {
            return Err("候选业务生产者原 API 配置或作用域发生变化".into());
        }
        return Ok((execution, configuration));
    }
    let request = common::read_bound(backend, &receipt["request"], "来源原请求")?;
    let binding = verify(backend, &request)?;
    let guard = if request["format_version"].as_u64() == Some(1) {
        PathBuf::from(document::text(&request["execution_backend"], "历史执行根")?)
    } else {
        backend.to_owned()
    };
    Ok((guard, binding))
}

/// 后继导出绑定实际运行的 API 副本，原 START 请求仍绑定原始配置。
pub(crate) fn published_api_configuration(
    backend: &Path,
    runtime_directory: &Path,
    runtime_binding: &Value,
    request: &Value,
    scope: &Value,
) -> Result<Option<Value>> {
    coordinator::request(request)?;
    if request["format_version"].as_u64() == Some(1) {
        return Ok(None);
    }
    let runtime_path = runtime_directory.join("runtime.json");
    if common::bound_file(backend, runtime_binding, "后继运行收据")? != runtime_path {
        return Err("后继配置必须绑定同代 runtime.json".into());
    }
    let runtime = common::read_bound(backend, runtime_binding, "后继运行收据")?;
    let scope = document::text(scope, "后继来源范围")?;
    let configuration_directory = runtime_directory
        .parent()
        .ok_or("后继运行目录缺少代次")?
        .join("runtime-configuration")
        .join("config");
    let api = Path::new(document::text(
        &runtime["api_config_dir"],
        "后继 API 配置目录",
    )?);
    if runtime["format_version"] != 1
        || runtime["scope_id"] != scope
        || runtime["backend_root"] != request["execution_backend"]
        || api != configuration_directory
    {
        return Err("后继 API 配置不属于同代运行范围、后端或私有目录".into());
    }
    let binding = capture(backend, api)?;
    let files = document::object(&binding["files"], "后继 API 配置文件")?
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if runtime["api_configuration_sha256"] != configuration_identity(api, &files)? {
        return Err("后继 API 配置与同代运行收据的文件摘要不同".into());
    }
    common::bound_file(backend, runtime_binding, "后继运行收据")?;
    Ok(Some(binding))
}

pub(crate) fn execution_source(backend: &Path, request: &Value) -> Result<()> {
    coordinator::request(request)?;
    if request["format_version"].as_u64() == Some(1) {
        return Ok(());
    }
    let execution = Path::new(document::text(&request["execution_backend"], "执行源码根")?);
    if request["execution_source"].is_null() {
        if execution.parent().is_some_and(|parent| {
            parent.join("fixture.json").exists() || parent.join("execution-source.json").exists()
        }) || execution.join("execution-source.json").exists()
        {
            return Err(
                "生成业务执行根必须显式绑定正式execution-source.json；不能作为普通源码略过发布证明"
                    .into(),
            );
        }
        return Ok(());
    }
    let manifest = crate::recovery::fixture_control::source_pair::execution::verify(
        backend,
        &request["execution_source"],
    )?;
    if manifest["format_version"].as_u64() != Some(1)
        || manifest["kind"] != "reference-fixture-execution-source"
        || manifest["published"]["backend"]["path"] != request["execution_backend"]
        || manifest["published"]["backend"]["head"] != request["expected_backend_sha"]
    {
        return Err("执行源码发布收据与请求的规范后端根或精确提交不同".into());
    }
    common::bound_file(backend, &request["execution_source"], "执行源码发布收据")?;
    Ok(())
}
