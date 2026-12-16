//! 身份准备只允许独立测量目标，原恢复目标和源端均不得写入。
use super::{Inputs, Result, Value, check, document, json, path, schema};
use crate::recovery::clone::native::target_verify::input::request_review::{self, Kind};
use std::path::Path;

pub(crate) fn validate_identity_receipt(runtime: &Value, environment: &Value) -> Result<()> {
    schema::performance_runtime(runtime)?;
    let selected = &environment["runtime"];
    let directory = path(&selected["directory"])?;
    let api = &runtime["processes"]["api"];
    let url =
        crate::recovery::inputs::canonical_endpoint(&environment["api_url"], "", "测量 API 地址")?;
    check(
        runtime["restore"]["scope_id"] == environment["scope_id"]
            && runtime["paths"]["frontend_root"] == environment["frontend_dir"]
            && runtime["paths"]["runtime_dir"] == selected["directory"]
            && runtime["source"]["backend_adapter_contract"].is_null()
            && runtime["endpoints"]["api"] == format!("{url}/readyz")
            && runtime["endpoints"]["frontend"] == environment["frontend_url"]
            && api["receipt_path"] == json!(directory.join("api.json"))
            && api["receipt_sha256"] == selected["api_process_sha256"],
        "身份准备的代次、来源、端点或 API 角色与恢复收据不一致",
    )
}

fn check_target(
    environment: &Value,
    review: &Value,
    request: &Value,
    reference: &Value,
) -> Result<()> {
    let scope = environment["scope_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("未指定测量范围")?;
    let selected = &review["scopes"]["candidate"];
    let plan = &reference["reference_plan"];
    check(
        Kind::read(review)? == Kind::B1RuntimeMeasurement
            && request["side"] == "candidate"
            && request["target"]["scope_id"] == scope
            && plan["target"]["scope_id"] == scope
            && plan["source"]["scope_id"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && s != scope)
            && selected["scope_id"] == scope
            && selected["api_url"] == environment["api_url"]
            && selected["frontend_url"] == environment["frontend_url"],
        "仅允许在独立测量副本准备身份，审阅、端点和副本范围必须一致",
    )
}

pub(crate) fn identity_proof(driver: &Path, environment: &Value) -> Result<Value> {
    inspect(driver, environment, false)
}

/// 仅测量配额规划需要原管理员的完整来源，普通身份检查不重复追溯备份。
pub(crate) fn measurement_authority(driver: &Path, environment: &Value) -> Result<Value> {
    inspect(driver, environment, true)
}

fn inspect(driver: &Path, environment: &Value, quota: bool) -> Result<Value> {
    if std::env::var("APP_ENV").as_deref() != Ok("test") {
        return Err("测量身份核验只允许 APP_ENV=test".into());
    }
    let mut inputs = Inputs::new(driver);
    let result = (|| {
        let descriptor = &environment["runtime"]["restore_receipt"];
        let runtime = inputs.bound(descriptor)?;
        let value = &runtime.value;
        validate_identity_receipt(value, environment)?;
        let launch = inputs.read(&path(&value["paths"]["launch"])?)?;
        check(
            launch.sha256() == value["digests"]["launch"],
            "身份准备启动收据摘要不符",
        )?;
        let binding = &launch.value["request"]["registration"];
        let registration = inputs.bound(&binding["registration"])?;
        let target = inputs.bound(&binding["target_plan"])?;
        let reference = inputs.bound(&registration.value["reference_plan"])?;
        let fresh = inputs.bound(&target.value["fresh_target"]["registration"])?;
        let request = inputs.bound(&fresh.value["request"])?;
        let review = request_review::read(driver, &request.value["review"])?;
        check_target(environment, &review, &request.value, &reference.value)?;
        let private = inputs.bound(&registration.value["runtime_environment"])?;
        check(
            private.value["scope_id"] == environment["scope_id"]
                && launch.value["request"]["environment"]["document"]
                    == registration.value["runtime_environment"]
                && target.value["target_side"] == "candidate"
                && registration.value["target_plan"] == binding["target_plan"],
            "身份准备未绑定原测量环境和目标登记",
        )?;
        let directory = path(&private.value["api_config_dir"])?;
        let receipts = json!({"runtime_receipt":descriptor,"runtime_launch":document::binding(&launch),
            "runtime_registration":binding["registration"],"target_plan":binding["target_plan"]});
        let live = super::observe(
            driver,
            &path(&value["paths"]["backend_execution_root"])?,
            &path(&value["paths"]["frontend_root"])?,
            &receipts,
        )?;
        if quota {
            let scope = &reference.value["reference_plan"]["source"]["scope_id"];
            let original = original_admin(
                driver,
                &mut inputs,
                &target.value["backup_receipt"],
                scope,
                environment,
            )?;
            return Ok(json!({"source":original,"scope_id":environment["scope_id"],
                "generation":live["generation"],"api_process":value["processes"]["api"]["identity"],
                "receipts":receipts,"review":request.value["review"]}));
        }
        Ok(
            json!({"runtime":{"api_config_dir":directory},"api_process":value["processes"]["api"]["identity"]}),
        )
    })();
    inputs.finish(result)
}

fn original_admin(
    driver: &Path,
    inputs: &mut Inputs,
    backup_binding: &Value,
    scope: &Value,
    environment: &Value,
) -> Result<Value> {
    use crate::recovery::{
        clone::native::session::credentials,
        runtime::dataset_authority::verify_measurement_dataset,
        source::evidence::candidate_verified_runtime,
    };
    let scope = scope.as_str().ok_or("测量目标缺少原范围")?;
    let backup = inputs.bound(backup_binding)?;
    let stop = inputs.bound(&backup.value["result"]["source_generation"])?;
    let lineage = inputs.bound(&stop.value["dataset_lineage"])?;
    let dataset = &lineage.value["dataset"];
    verify_measurement_dataset(driver, backup_binding, dataset, scope)?;
    check(
        stop.value["kind"] == "restore-candidate-direct-source-stop",
        "配额规划仅支持已封口直建来源",
    )?;
    let original = candidate_verified_runtime(driver, &stop.value["source_runtime"])?;
    let proof = &original.admission.dataset;
    check(
        original.authority == stop.value["candidate_admission"]
            && original.receipt["dataset_lineage"] == stop.value["dataset_lineage"]
            && document::binding(&proof.dataset) == *dataset
            && proof.dataset.value["source_scope_id"] == scope,
        "测量配额原代次、数据集或血缘与正式备份不同",
    )?;
    let admin = &environment["system_admin"];
    let username = admin["username"].as_str().ok_or("测量系统管理员缺失")?;
    let actor = original.measurement_admin(username)?;
    let password = credentials::load_account(
        &original.admission.runtime.execution,
        &proof.plan.value["dataset"]["administrator_credentials"],
        "system",
        username,
    )?;
    check(
        admin["tenant_id"] == "system" && admin["password"].as_str() == Some(password.as_str()),
        "测量管理员与原激活账号不符",
    )?;
    let members = proof.dataset.value["tenants"]
        .as_array()
        .ok_or("原租户列表缺失")?;
    let selected = environment["tenants"]
        .as_array()
        .ok_or("测量租户列表缺失")?;
    check(
        selected.len() == 10
            && members.len() == 11
            && selected.iter().zip(&members[1..]).all(|(tenant, actor)| {
                tenant["tenant_id"] == actor["tenant_id"]
                    && tenant["admin"]["username"] == actor["username"]
            }),
        "测量租户槽位或管理员与原激活租户不同",
    )?;
    Ok(
        json!({"scope_id":scope,"backup":backup_binding,"stop":document::binding(&stop),
        "source_runtime":stop.value["source_runtime"],"dataset_lineage":document::binding(&lineage),
        "dataset":dataset,"administrator":actor}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_writes_require_a_separate_reviewed_measurement_target() {
        let env = json!({"scope_id":"copy","api_url":"http://127.0.0.1:34501","frontend_url":"http://127.0.0.1:34503"});
        let mut review = json!({"kind":Kind::MEASUREMENT,"scopes":{"candidate":env}});
        let request = json!({"side":"candidate","target":{"scope_id":"copy"}});
        let mut reference =
            json!({"reference_plan":{"source":{"scope_id":"seed"},"target":{"scope_id":"copy"}}});
        check_target(&env, &review, &request, &reference).unwrap();
        for key in ["api_url", "frontend_url", "scope_id"] {
            let mut other = env.clone();
            other[key] = json!("other");
            assert!(check_target(&other, &review, &request, &reference).is_err());
        }
        reference["reference_plan"]["source"]["scope_id"] = json!("copy");
        assert!(check_target(&env, &review, &request, &reference).is_err());
        reference["reference_plan"]["source"]["scope_id"] = json!("seed");
        review["kind"] = json!(Kind::CANDIDATE);
        review["format_version"] = json!(1);
        assert!(check_target(&env, &review, &request, &reference).is_err());
    }
}
