//! 从恢复登记反查独立测量副本，拒绝正式恢复资源和外来凭据。
use crate::{
    Result,
    recovery::{
        clone::native::target_verify::input::{
            request,
            request_physical::defaults_connection,
            request_review::{self, Kind},
        },
        fixture_control::{environment::secrets::measurement, source_pair::execution},
        inputs::document,
    },
};
use serde_json::{Value, json};
use std::path::Path;

struct Review<'a> {
    target: &'a Value,
    registration: &'a Value,
    reference: &'a Value,
    input: &'a Value,
    private: &'a Value,
    review: &'a Value,
}

fn with_review<T>(
    driver: &Path,
    backend: &Path,
    bindings: &Value,
    source_scope: &str,
    verify: impl FnOnce(Review<'_>) -> Result<T>,
) -> Result<T> {
    let provenance = &bindings["provenance"];
    let (_, target) = document::bound_file(driver, &provenance["target_plan"], "测量目标计划")?;
    let (_, registration) =
        document::bound_file(driver, &provenance["runtime_registration"], "测量运行登记")?;
    let (_, reference) = document::bound_file(
        driver,
        &registration.value["reference_plan"],
        "测量参考计划",
    )?;
    let (_, environment) = document::bound_file(
        driver,
        &registration.value["runtime_environment"],
        "测量运行环境",
    )?;
    let (_, fresh) = document::bound_file(
        driver,
        &target.value["fresh_target"]["registration"],
        "测量初始化登记",
    )?;
    let (_, input) = document::bound_file(driver, &fresh.value["request"], "测量初始化请求")?;
    let review = request_review::read(driver, &input.value["review"])?;
    if Kind::read(&review)? != Kind::B1RuntimeMeasurement
        || input.value["side"] != "candidate"
        || target.value["format_version"] != 2
        || target.value["kind"] != "restore-reference-target-plan"
        || target.value["target_side"] != "candidate"
        || !crate::recovery::runtime::dataset_authority::commands::same_path(
            Path::new(
                target.value["product_execution"]["roots"]["execution_backend"]
                    .as_str()
                    .ok_or("目标产品执行根缺失")?,
            ),
            backend,
        )?
        || registration.value["target_plan"] != provenance["target_plan"]
        || reference.value["arm_input"] != target.value["arm_input"]
        || document::hash(&reference.value)? != target.value["reference_plan_sha256"]
    {
        return Err("独立测量副本与运行登记、目标计划或原始审阅不符".into());
    }
    let selected = &review["scopes"]["candidate"];
    let scope = bindings["scope_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("缺少测量范围")?;
    let plan = &reference.value["reference_plan"];
    if scope == source_scope
        || source_scope.is_empty()
        || plan["source"]["scope_id"] != source_scope
        || plan["target"]["scope_id"] != scope
        || selected["scope_id"] != scope
        || input.value["target"]["scope_id"] != scope
        || environment.value["scope_id"] != scope
    {
        return Err("独立测量副本与来源范围不符".into());
    }
    for key in ["api_url", "frontend_url"] {
        let endpoint = crate::recovery::inputs::canonical_endpoint;
        if endpoint(&selected[key], "", "审阅地址")? != endpoint(&bindings[key], "", "登记地址")?
        {
            return Err("独立测量副本与来源端点不符".into());
        }
    }
    let result = verify(Review {
        target: &target.value,
        registration: &registration.value,
        reference: &reference.value,
        input: &input.value,
        private: &environment.value,
        review: &review,
    })?;
    for document in [
        &target,
        &registration,
        &reference,
        &environment,
        &fresh,
        &input,
    ] {
        document.assert_unchanged()?;
    }
    Ok(result)
}

pub(crate) fn derive(
    driver: &Path,
    backend: &Path,
    bindings: &Value,
    source_scope: &str,
) -> Result<Value> {
    with_review(driver, backend, bindings, source_scope, |copy| {
        crate::recovery::runtime::dataset_authority::verify_measurement_dataset(
            driver,
            &copy.target["backup_receipt"],
            &bindings["identity_source"]["dataset"],
            source_scope,
        )?;
        let publication = execution::verify(driver, &copy.review["execution_source"])?;
        measurement::verify_review(driver, &publication, copy.review, None)?;
        let timings = job_timings(driver, copy.input, &copy.review["scopes"]["candidate"])?;
        let private = copy.private;
        if private["metrics_bearer_token"]
            .as_str()
            .is_none_or(str::is_empty)
            || !private["api_config_dir"]
                .as_str()
                .is_some_and(|path| Path::new(path).is_absolute())
        {
            return Err("测量环境缺少指标认证或配置目录".into());
        }
        Ok(
            json!({"job_timings":timings,"metrics_token":private["metrics_bearer_token"],"app_config_dir":private["api_config_dir"]}),
        )
    })
}

/// 身份收据可能离线读回，只复核原始登记，不重新启动服务或读取数据库密码。
pub(crate) fn verify_templates(
    driver: &Path,
    environment: &Value,
    runtime: &Value,
    request: &Value,
    source_scope: &str,
    verified: &Value,
) -> Result<()> {
    let binding = &request["registration"];
    let bindings = json!({"provenance":{"target_plan":binding["target_plan"],"runtime_registration":binding["registration"]},
        "scope_id":environment["scope_id"],"api_url":environment["api_url"],"frontend_url":environment["frontend_url"]});
    let backend = Path::new(
        runtime["paths"]["backend_execution_root"]
            .as_str()
            .ok_or("测量运行缺少执行根")?,
    );
    with_review(driver, backend, &bindings, source_scope, |copy| {
        let registration = copy.registration;
        if !crate::recovery::inputs::reference::is_independent_b1(copy.reference)
            || !copy.reference["arm_input"].is_object()
            || copy.input.get("candidate_relationship").is_some()
            || registration["format_version"] != 2
            || registration["kind"] != "restore-runtime-registration"
            || registration["remote_writes"] != 0
            || registration["runtime_environment"] != request["environment"]["document"]
            || (runtime["kind"] == crate::recovery::runtime::performance::MEASUREMENT_RUNTIME
                && verified["reference_plan"] != registration["reference_plan"])
        {
            return Err("身份模板未绑定原测量运行登记或参考计划".into());
        }
        let selected = &copy.review["scopes"]["candidate"];
        let database = &environment["database"];
        let control = control_db(selected)?;
        let requested = copy.input["target"]["databases"]
            .as_array()
            .ok_or("身份模板缺少目标数据库")?;
        let reviewed = selected["databases"]
            .as_array()
            .ok_or("身份模板缺少审阅数据库")?;
        if requested.len() != reviewed.len()
            || reviewed.iter().any(|db| {
                !requested.iter().any(|actual| {
                    actual["key"] == db["key"]
                        && actual["server_uuid"] == db["expected_server_uuid"]
                        && actual["database"] == db["database"]
                })
            })
        {
            return Err("身份模板的四库或实例与审阅不符".into());
        }
        if control["database"] != database["control"]["database"]
            || control["port"] != database["control"]["port"]
            || control["host"] != database["control"]["host"]
            || control["expected_server_uuid"] != database["server_uuid"]
        {
            return Err("身份模板的独立测量控制库或实例身份不符".into());
        }
        Ok(())
    })
}

fn control_db(side: &Value) -> Result<&Value> {
    let mut rows = side["databases"]
        .as_array()
        .ok_or("缺少测量数据库")?
        .iter()
        .filter(|db| db["key"] == "shared-control");
    let row = rows.next().ok_or("缺少测量控制库")?;
    if rows.next().is_some() {
        return Err("测量控制库重复".into());
    }
    Ok(row)
}

fn job_timings(driver: &Path, input: &Value, selected: &Value) -> Result<Value> {
    let db = control_db(&input["target"])?;
    let reviewed = control_db(selected)?;
    let control = defaults_connection(driver, db)?;
    if db["defaults_file"] != reviewed["connection_file"]
        || db["server_uuid"] != reviewed["expected_server_uuid"]
        || control["database"] != reviewed["database"]
        || control["port"] != reviewed["port"]
        || control["host"] != "127.0.0.1"
        || control["tls_mode"] != "required"
    {
        return Err("测量控制库与独立 TLS 客户端登记不符".into());
    }
    let client = request::external_file(&input["tools"]["mysql"])?;
    Ok(json!({"control":control,"server_uuid":db["server_uuid"],"mysql_client":client}))
}
