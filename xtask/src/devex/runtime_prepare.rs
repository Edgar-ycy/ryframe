//! 受管准备命令核验现场，纯投影函数只接收已核验的登记值。
#[path = "runtime_prepare/command.rs"]
pub(super) mod command;
#[path = "runtime_prepare/publish.rs"]
mod publish;
use serde_json::{Value, json};

use super::{runtime_configuration, runtime_identities, runtime_workloads};
use crate::{Result, recovery::clone::native::json as document};

/// 返回值含实际凭据，只能交给受管私有文件发布流程。
pub(super) fn project(
    identities: &Value,
    prefix: &str,
    settings: &Value,
    bindings: &Value,
) -> Result<Value> {
    document::exact(
        settings,
        &[
            "environment_sha256",
            "cycles",
            "timeout_ms",
            "visitor_interval_ms",
            "pacing",
        ],
        "测量合同参数",
    )
    .map_err(|_| "测量合同参数缺失或包含未登记字段")?;
    if !settings["cycles"]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .is_some_and(|cycles| super::import_samples::valid_dimensions(100, cycles))
    {
        return Err("测量周期无效或 100 并发导入超过 10000 个文件".into());
    }
    if settings["timeout_ms"].as_u64().is_none()
        || settings["visitor_interval_ms"]
            .as_u64()
            .is_none_or(|ms| ms > 60_000)
    {
        return Err("测量超时或首页访问间隔无效".into());
    }
    validate_bindings(bindings, identities)?;
    let (samples, paths) = runtime_identities::import_templates(&identities["templates"])?;
    let workloads = runtime_workloads::render(prefix, &identities["message_audience"])?;
    let contract = json!({
        "dataset_sha256":bindings["identity_source"]["dataset"]["sha256"],
        "environment_sha256":settings["environment_sha256"],
        "cycles":settings["cycles"],
        "timeout_ms":settings["timeout_ms"],
        "homepage":{"identity_pool":"tenants","visitor_interval_ms":settings["visitor_interval_ms"]},
        "pacing":settings["pacing"],
        "identity_pools":identities["contract"],
        "workloads":workloads,
        "import_samples":samples,
    });
    let mut config = json!({"schema_version":1,"contract":contract,"bindings":bindings});
    config["bindings"]["import_samples"] = paths;
    config["bindings"]["identity_pools"] = identities["bindings"].clone();
    for suite in ["homepage", "api", "jobs", "tenants"] {
        runtime_configuration::validate(&config, suite)?;
    }
    Ok(config)
}

fn validate_bindings(bindings: &Value, identities: &Value) -> Result<()> {
    let mut keys = vec![
        "scope_id",
        "api_url",
        "frontend_url",
        "metrics_urls",
        "database_metrics_urls",
        "source_fingerprints",
        "provenance",
        "identity_source",
        "pacing",
        "job_timings",
    ];
    for optional in ["app_config_dir", "metrics_token"] {
        if bindings.get(optional).is_some() {
            keys.push(optional);
        }
    }
    document::exact(bindings, &keys, "测量私有绑定")
        .map_err(|_| "测量私有绑定缺失、含未知字段或尝试覆盖派生值")?;
    let source = &bindings["identity_source"];
    document::exact(
        source,
        &["backend", "plan", "identity_state", "proof", "dataset"],
        "测量身份来源",
    )
    .map_err(|_| "测量身份来源字段无效")?;
    if !source["proof"].is_object()
        || source["proof"] != identities["proof"]
        || !identities["contract"].is_object()
        || ["source_fingerprints", "provenance", "pacing", "job_timings"]
            .iter()
            .any(|key| !bindings[*key].is_object())
    {
        return Err("测量来源、身份发布证明或运行绑定无效".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/devex/runtime_prepare.rs"]
mod tests;
