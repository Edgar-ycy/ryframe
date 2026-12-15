use crate::{
    Result,
    devex::{
        DevexSuite, execution, job_evidence::mysql::options::permissions, metadata,
        runtime_identities, runtime_input, runtime_native::provenance, runtime_selection,
    },
    recovery::{
        clone::native::{json::exact, resources::common},
        fixture_control::successor::measurement,
        inputs::document,
        monitoring::execution::ProtectedInputs,
    },
};
use serde_json::{Value, json};
use std::path::Path;

pub(in crate::devex) fn prepare(driver: &Path, frontend: &Path, path: &Path) -> Result<()> {
    let app_env = runtime_input::test_environment()?;
    let request = document::read(path, driver, "测量准备请求")
        .map_err(|_| "无法读取协调树中的测量准备请求")?;
    permissions::verify(path, false).map_err(|_| "测量准备请求须仅当前用户可读写")?;
    let guard = ProtectedInputs::open([request.path.clone()])?;
    request.assert_unchanged()?;
    let value = &request.value;
    check_request(value)?;
    let backend = execution::validate_source_backend(absolute(&value["source_backend"])?)?;
    super::publish::exclusive(&backend, || {
        let mut bindings = value["bindings"].clone();
        let settings = &value["settings"];
        bindings["source_fingerprints"] = serde_json::to_value(
            metadata::collect_runtime_source_fingerprints(&backend, frontend, Some(frontend))?,
        )?;
        let source = &bindings["identity_source"];
        let seed = absolute(&source["backend"])?;
        let plan = common::read_bound(seed, &source["plan"], "身份计划")
            .map_err(|_| "身份计划绑定无效")?;
        let dataset = common::read_bound(seed, &source["dataset"], "身份数据集")
            .map_err(|_| "数据集绑定无效")?;
        let private = derive(driver, &backend, &bindings, &plan, &dataset)?;
        let identities =
            runtime_identities::load(seed, &plan, absolute(&source["identity_state"])?)?;
        let prefix = runtime_identities::dataset_prefix(&dataset, &identities["bindings"])?;
        for key in DERIVED {
            bindings[key] = private[key].clone();
        }
        let config = super::project(&identities, prefix, settings, &bindings)?;
        crate::devex::job_evidence::protocol::binding(
            &bindings["job_timings"],
            bindings["scope_id"].as_str().ok_or("缺少测量范围")?,
        )?;
        runtime_input::validate(&backend, &config, DevexSuite::RuntimeJobs, 100, &app_env)?;
        runtime_selection::validate_suite(&config, "homepage", 0)?;
        for suite in ["api", "jobs", "tenants"] {
            for count in [10, 50, 100] {
                runtime_selection::validate_suite(&config, suite, count)?;
            }
        }
        verify_live(driver, &backend, frontend, &bindings, settings)?;
        guard.assert_unchanged()?;
        request.assert_unchanged()?;
        Ok(config)
    })
}

fn absolute(path: &Value) -> Result<&Path> {
    path.as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "测量准备要求绝对路径".into())
}

pub(super) fn check_request(value: &Value) -> Result<()> {
    exact(
        value,
        &["schema_version", "source_backend", "settings", "bindings"],
        "测量请求",
    )
    .map_err(|_| "测量请求字段不符")?;
    if value["schema_version"] != 1 {
        return Err("测量请求版本无效".into());
    }
    let bindings = &value["bindings"];
    exact(
        bindings,
        &[
            "scope_id",
            "api_url",
            "frontend_url",
            "metrics_urls",
            "database_metrics_urls",
            "provenance",
            "pacing",
            "identity_source",
        ],
        "测量登记",
    )
    .map_err(|_| "测量登记缺项或试图覆盖派生值")?;
    exact(&bindings["pacing"], &["login_budget_state"], "登录预算")
        .map_err(|_| "登录预算字段无效")?;
    absolute(&bindings["pacing"]["login_budget_state"])?;
    Ok(())
}

fn verify_live(
    driver: &Path,
    backend: &Path,
    frontend: &Path,
    b: &Value,
    settings: &Value,
) -> Result<()> {
    let fingerprint = metadata::collect_source_fingerprints(driver, None)?.backend;
    provenance::verify_request(&json!({"backend":backend,"frontend":frontend,"driver":driver,"runner_frontend":frontend,
 "driver_fingerprint":fingerprint,"runner_frontend_fingerprint":b["source_fingerprints"]["runner_frontend"],
 "scope_id":b["scope_id"],"source_fingerprints":b["source_fingerprints"],"api_url":b["api_url"],"frontend_url":b["frontend_url"],
 "metrics_urls":b["metrics_urls"],"environment_sha256":settings["environment_sha256"],"provenance":b["provenance"]}))
 .map_err(|_|"运行现场、环境、目标计划或源码指纹与登记不符")?;
    Ok(())
}

const DERIVED: [&str; 3] = ["job_timings", "app_config_dir", "metrics_token"];

fn derive(
    driver: &Path,
    backend: &Path,
    bindings: &Value,
    plan: &Value,
    dataset: &Value,
) -> Result<Value> {
    let scope = dataset["source_scope_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("数据集缺少来源范围")?;
    if plan["environment"]["scope_id"] != scope {
        return Err("身份计划与数据集来源范围不符".into());
    }
    measurement::derive(driver, backend, bindings, scope)
        .map_err(|_| "无法核验独立测量目标与原始运行登记".into())
}

pub(in crate::devex) fn verify_independent(
    driver: &Path,
    backend: &Path,
    config: &Value,
) -> Result<()> {
    let b = &config["bindings"];
    let source = &b["identity_source"];
    let seed = absolute(&source["backend"])?;
    let plan = common::read_bound(seed, &source["plan"], "身份计划")?;
    let dataset = common::read_bound(seed, &source["dataset"], "数据集")?;
    let expected = derive(driver, backend, b, &plan, &dataset)?;
    if DERIVED.iter().any(|key| expected[*key] != b[*key]) {
        return Err("测量私有绑定漂移".into());
    }
    Ok(())
}
