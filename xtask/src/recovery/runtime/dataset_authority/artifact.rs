//! 在同一读取窗口内核验导出物理检查使用的恢复运行、目标和 API 配置。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    check, environment, inputs::Inputs, path, reads::Window, verified_target::VerifiedTarget,
};
use crate::{
    Result,
    recovery::inputs::document::{self, Document},
};

pub(in crate::recovery) fn artifact(
    backend: &Path,
    runtime_path: &Path,
    target_path: &Path,
    retained: &mut Option<Window>,
) -> Result<(Value, toml::Table)> {
    observe(retained, |window, first| {
        let mut inputs = Inputs::new(backend);
        let result = (|| {
            let verified = VerifiedTarget::read(backend, runtime_path, target_path, &mut inputs)?;
            let request = &verified.documents.launch.value["request"];
            let table = api_table(&mut inputs, request)?;
            let identity = projection(&verified.runtime, &verified.target, &table)?;
            let keep = cfg!(windows)
                && first
                && verified.target.value["format_version"] == 2
                && crate::recovery::inputs::reference::is_independent_b1(
                    &super::registration::reference(
                        &mut inputs,
                        &verified.documents.launch.value,
                        &verified.target,
                    )?
                    .value,
                );
            // 在线核验同一启动代次，重新验证两角色配置与登记快照。
            verified.verify_live(backend, window)?;
            Ok(((identity, table), keep))
        })();
        inputs.finish(result)
    })
}

fn observe<T>(
    retained: &mut Option<Window>,
    verify: impl FnOnce(&Window, bool) -> Result<(T, bool)>,
) -> Result<T> {
    let first = retained.is_none();
    let window = match retained.take() {
        Some(window) => window,
        None => Window::begin()?,
    };
    let (value, keep) = window.finish(verify(&window, first))?;
    // 保留同次读取窗口内已保护的大文件摘要。短锁已释放，后验仍完整重读目标与现场。
    if keep {
        *retained = Some(window);
    }
    Ok(value)
}

fn api_table(inputs: &mut Inputs, request: &Value) -> Result<toml::Table> {
    environment::verify(inputs, request)?;
    let directory = path(&request["environment"]["configurations"]["api"]["directory"])?;
    ryframe_config::AppConfig::read_document(directory, ryframe_config::Environment::Test)
        .map_err(|_| "恢复导出检查无法安全加载已核验的 API 配置".into())
}

fn projection(runtime: &Document, target: &Document, table: &toml::Table) -> Result<Value> {
    let plan = &target.value["product_plan"];
    let scope = document::text(&plan["scope_id"], "恢复目标 scope")?;
    let endpoint = document::text(&plan["object_endpoint"], "恢复目标对象端点")?;
    let databases = document::array(&plan["databases"], "恢复目标库")?;
    let mut controls = databases
        .iter()
        .filter(|db| db["target_key"] == "shared-control");
    let control = controls.next().ok_or("恢复目标缺少控制库")?;
    let database = document::text(&control["database"], "恢复目标控制库名")?;
    let server = document::text(&control["server_uuid"], "恢复目标数据库实例")?;
    check(
        controls.next().is_none()
            && control["source_key"] == "shared-control"
            && !database.is_empty()
            && !server.is_empty(),
        "恢复控制库映射必须唯一且绑定原实例",
    )?;
    let field = |entry: &str| table.get(entry).and_then(toml::Value::as_table);
    let primary = field("database").and_then(|db| db.get("primary"));
    let storage = field("object_storage").ok_or("恢复 API 配置缺少对象存储")?;
    check(
        !scope.is_empty()
            && runtime.value["restore"]["scope_id"] == scope
            && table.get("scope_id").and_then(toml::Value::as_str) == Some(scope)
            && primary
                .and_then(|db| db.get("database"))
                .and_then(toml::Value::as_str)
                == Some(database),
        "导出检查的 API scope 或控制库与恢复目标不同",
    )?;
    check(
        !endpoint.is_empty()
            && plan["object_prefix"] == format!("{scope}/")
            && matches!(
                storage.get("backend").and_then(toml::Value::as_str),
                Some("rustfs" | "minio" | "s3")
            )
            && storage.get("endpoint").and_then(toml::Value::as_str) == Some(endpoint),
        "导出检查的对象存储或前缀与恢复目标不同",
    )?;
    Ok(json!({
        "scope_id":scope, "database":database, "server_uuid":server,
        "runtime_sha256":runtime.sha256(), "target_plan_sha256":target.sha256()
    }))
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/runtime/dataset_authority/artifact.rs"]
mod tests;
