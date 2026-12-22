//! 从同一代次的恢复登记、原激活链和备份库存投影观察输入。
use super::{Result, Value, document, json, plan};
use crate::recovery::{
    clone::native::{
        session::credentials, target_verify::input::request_physical::defaults_connection,
    },
    fixture_control::successor::measurement,
    runtime::performance,
};
use std::{collections::BTreeMap, path::Path};

fn bound(root: &Path, binding: &Value) -> Result<document::Document> {
    let (_, file) = document::bound_file(root, binding, "测量身份原件")?;
    super::capture::single_file(&file.path)?;
    Ok(file)
}

fn runtime_file(root: &Path, runtime: &Value, name: &str) -> Result<document::Document> {
    let path = Path::new(plan::text(&runtime["paths"], name)?);
    let file = document::read(path, root, "运行原件")?;
    super::capture::single_file(path)?;
    if runtime["digests"][name] != file.sha256() {
        return Err("恢复运行原件摘要不符".into());
    }
    Ok(file)
}

fn verify_copy(
    runtime: &Value,
    source: &Value,
    target: &Value,
    registration: &Value,
    manifest: &document::Document,
    dataset: &Value,
    scope: &str,
) -> Result<()> {
    let same_source = match runtime["kind"].as_str() {
        Some("restore-runtime") => {
            document::exact(source, &["record", "manifest"], "正式恢复数据来源")?;
            source["record"]["status"] == "data_verified"
                && source["manifest"] == manifest.value
                && source["record"]["plan"] == target["product_plan"]
        }
        Some(performance::MEASUREMENT_RUNTIME) => {
            let mut unsigned = source.clone();
            unsigned
                .as_object_mut()
                .ok_or("独立测量数据来源必须为对象")?
                .remove("measurement_sha256");
            runtime["restore_qualified"] == false
                && source["measurement_sha256"] == document::hash(&unsigned)?
                && matches!(source["format_version"].as_u64(), Some(1 | 2))
                && source["remote_writes"] == 0
                && source.get("record").is_none()
                && source["scope_id"] == runtime["restore"]["scope_id"]
                && source["kind"] == performance::MEASUREMENT_SOURCE
                && source["restore_qualified"] == false
                && source["measurement_sha256"] == runtime["restore"]["measurement_sha256"]
                && source["manifest"] == document::binding(manifest)
                && source["dataset"] == *dataset
                && source["target_plan"] == registration["target_plan"]
                && source["runtime_registration"] == registration["registration"]
                && source["backup_receipt"] == target["backup_receipt"]
                && source["product_failure"]["status"] == "failed"
                && source["product_failure"]["plan"] == target["product_plan"]
        }
        _ => false,
    };
    if !same_source
        || manifest.value["scope_id"] != scope
        || manifest.value["id"] != runtime["restore"]["backup_id"]
    {
        return Err("测量副本未签收同一正式备份".into());
    }
    Ok(())
}

/// 正常恢复和仅测量签收的副本都必须重验原登记，不能仅按收据类型放宽租户模板。
pub(in crate::data::performance_identities) fn template_source(
    root: &Path,
    environment: &Value,
    runtime: &Value,
) -> Result<()> {
    let launch = runtime_file(root, runtime, "launch")?;
    let request = &launch.value["request"];
    let registration = &request["registration"];
    let target = bound(root, &registration["target_plan"])?;
    let backup = bound(root, &target.value["backup_receipt"])?;
    let manifest = bound(root, &backup.value["result"]["manifest"])?;
    let scope = plan::text(&manifest.value, "scope_id")?;
    let stop = bound(root, &backup.value["result"]["source_generation"])?;
    let lineage = bound(root, &stop.value["dataset_lineage"])?;
    let dataset = bound(root, &lineage.value["dataset"])?;
    let verified = runtime_file(root, runtime, "bindings")?;
    verify_copy(
        runtime,
        &verified.value,
        &target.value,
        registration,
        &manifest,
        &lineage.value["dataset"],
        scope,
    )?;
    let product = &target.value["product_plan"];
    let record = if runtime["kind"] == performance::MEASUREMENT_RUNTIME {
        &verified.value["product_failure"]
    } else {
        &verified.value["record"]
    };
    if dataset.value["source_scope_id"] != scope
        || target.value["product_plan_sha256"] != document::hash(product)?
        || product["scope_id"] != environment["scope_id"]
        || product["id"] != runtime["restore"]["id"]
        || product["backup_id"] != runtime["restore"]["backup_id"]
        || record["plan_hash"] != runtime["restore"]["plan_hash"]
        || (runtime["kind"] == "restore-runtime"
            && record["data_verified_at"] != runtime["restore"]["data_verified_at"])
    {
        return Err("身份模板与原数据集、目标恢复计划或签收结果不符".into());
    }
    measurement::verify_templates(root, environment, runtime, request, scope, &verified.value)?;
    for file in [
        &launch, &target, &backup, &manifest, &stop, &lineage, &dataset, &verified,
    ] {
        super::capture::single_file(&file.path)?;
        file.assert_unchanged()?;
    }
    Ok(())
}

pub(super) fn project(
    root: &Path,
    request: &Value,
    output: &Path,
    passwords: &Value,
) -> Result<Value> {
    let receipt = bound(root, &request["restore_receipt"])?;
    let runtime = &receipt.value;
    let dataset = bound(root, &request["dataset"])?;
    let scope = plan::text(&dataset.value, "source_scope_id")?;
    let launch = runtime_file(root, runtime, "launch")?;
    let registration = &launch.value["request"]["registration"];
    let api = plan::text(&runtime["endpoints"], "api")?
        .strip_suffix("/readyz")
        .ok_or("缺少 API 就绪地址")?;
    let bindings = json!({"provenance":{"target_plan":registration["target_plan"],"runtime_registration":registration["registration"]},
        "scope_id":runtime["restore"]["scope_id"],"api_url":api,"frontend_url":runtime["endpoints"]["frontend"],
        "identity_source":{"dataset":request["dataset"]}});
    let backend = Path::new(plan::text(&runtime["paths"], "backend_execution_root")?);
    let derived = measurement::derive(root, backend, &bindings, scope)
        .map_err(|_| "独立测量副本、文件配置或同源数据集核验失败")?;
    let target = bound(root, &registration["target_plan"])?;
    let fresh = bound(root, &target.value["fresh_target"]["registration"])?;
    let input = bound(root, &fresh.value["request"])?;
    let backup = bound(root, &target.value["backup_receipt"])?;
    let manifest = bound(root, &backup.value["result"]["manifest"])?;
    let verified = runtime_file(root, runtime, "bindings")?;
    verify_copy(
        runtime,
        &verified.value,
        &target.value,
        registration,
        &manifest,
        &request["dataset"],
        scope,
    )?;
    let stop = bound(root, &backup.value["result"]["source_generation"])?;
    let lineage = bound(root, &stop.value["dataset_lineage"])?;
    let intent = bound(root, &lineage.value["source_authority"])?;
    let original = bound(root, &intent.value["admission"]["runtime"])?;
    let reference = bound(root, &lineage.value["reference_plan"])?;
    if lineage.value["dataset"] != request["dataset"]
        || reference.value["source"]["scope_id"] != scope
        || intent.value["admission"]["dataset_plan"] != lineage.value["reference_plan"]
    {
        return Err("原激活链和测量数据集不同".into());
    }
    let reserve = bound(
        Path::new(plan::text(request, "original_root")?),
        &request["reserve_plan"],
    )?;
    plan::validate(&reserve.value).map_err(|_| "原余量计划不完整或语义摘要不符")?;
    let floor = document::integer(
        &reserve.value["environment"]["quota"]["import_headroom_per_tenant"],
        "原导入余量",
    )?;
    let workload = request
        .get("import_workload")
        .map(|source| super::measurement_plan::bind_workload(source, floor))
        .transpose()?;
    let headroom = match &workload {
        Some(model) => super::measurement_plan::effective_headroom(model)?,
        None => floor,
    };
    let actors = plan::array(&dataset.value["tenants"])?;
    let targets = plan::array(&reference.value["dataset"]["tenant_targets"])?;
    let placements = placements(&manifest.value, actors, targets)?;
    let quota = limits(&manifest.value, headroom)?;
    // 原激活逐组使用同一份改密后凭据。发布前仍由 measurement_authority 回查原激活收据和主体。
    let password = credentials::load_account(
        Path::new(plan::text(&original.value, "backend_root")?),
        &reference.value["dataset"]["administrator_credentials"],
        "system",
        plan::text(&actors[0], "username")?,
    )?;
    let admin = |index: usize| {
        json!({"tenant_id":actors[index]["tenant_id"],"username":actors[index]["username"],
        "client_address":format!("198.18.30.{}",index+1),"password":password})
    };
    let tenants = targets
        .iter()
        .enumerate()
        .map(|(i, key)| {
            json!({"slot":format!("tenant-{:02}",i+1),
        "tenant_id":actors[i+1]["tenant_id"],"target_key":key,"admin":admin(i+1)})
        })
        .collect::<Vec<_>>();
    let mut database = derived["job_timings"].clone();
    database["targets"] = connections(root, &input.value["target"], &placements, &database)?;
    let config = Path::new(plan::text(&derived, "app_config_dir")?);
    let pacing = super::pacing(root, config, output, &request["pacing"])?;
    let mut environment = json!({"format_version":1,"plan_id":request["plan_id"],"scope_id":bindings["scope_id"],
        "backend_dir":root,"frontend_dir":runtime["paths"]["frontend_root"],"api_url":api,
        "frontend_url":bindings["frontend_url"],"environment_document":request["environment_document"],
        "runtime":{"directory":runtime["paths"]["runtime_dir"],"restore_receipt":request["restore_receipt"],
        "api_process_sha256":runtime["processes"]["api"]["receipt_sha256"]},"database":database,
        "system_admin":admin(0),"tenants":tenants,"passwords":passwords,"quota":quota,"pacing":pacing});
    if let Some(model) = workload {
        environment["import_workload"] = model;
    }
    let table = crate::rate_limit::load_app_table(root, Some(config), "test")
        .map_err(|_| "测量配置读取失败")?;
    super::inspection::bindings(&environment, &serde_json::to_value(table)?)?;
    let authority = performance::measurement_authority(root, &environment)
        .map_err(|_| "测量恢复代次或原管理员激活证明核验失败")?;
    if authority["source"]["dataset"] != request["dataset"]
        || authority["source"]["backup"] != target.value["backup_receipt"]
        || authority["generation"].is_null()
        || authority["source"]["administrator"]["subject_id"].is_null()
    {
        return Err("测量代次、主体或备份来源漂移".into());
    }
    for file in [
        &receipt, &dataset, &launch, &target, &fresh, &input, &backup, &manifest, &verified, &stop,
        &lineage, &intent, &original, &reference, &reserve,
    ] {
        super::capture::single_file(&file.path)?;
        file.assert_unchanged()?;
    }
    Ok(environment)
}

pub(super) fn placements<'a>(
    manifest: &'a Value,
    actors: &[Value],
    targets: &[Value],
) -> Result<BTreeMap<&'a str, bool>> {
    if actors.len() != 11 || targets.len() != 10 || actors[0]["tenant_id"] != "system" {
        return Err("原十一槽激活身份不完整".into());
    }
    let mut observed = BTreeMap::new();
    let mut modes = BTreeMap::new();
    for db in plan::array(&manifest["databases"])? {
        let key = plan::text(db, "key")?;
        let shared = db["shared"].as_bool().ok_or("缺少放置模式")?;
        for placement in plan::array(&db["placements"])? {
            let id = plan::text(placement, "tenant_id")?;
            if observed.insert(id, key).is_some() {
                return Err("原租户放置重复".into());
            }
            if id != "system" {
                modes.insert(key, shared);
            }
        }
    }
    for (i, actor) in actors.iter().enumerate() {
        let key = if i == 0 {
            "shared-control"
        } else {
            targets[i - 1].as_str().ok_or("原目标无效")?
        };
        if observed.remove(plan::text(actor, "tenant_id")?) != Some(key) {
            return Err("激活槽与备份放置不同".into());
        }
    }
    if !observed.is_empty() {
        return Err("备份存在额外租户放置".into());
    }
    Ok(modes)
}

fn connections(
    root: &Path,
    target: &Value,
    modes: &BTreeMap<&str, bool>,
    database: &Value,
) -> Result<Value> {
    let mut rows = Vec::new();
    for (&key, &shared) in modes {
        let mut matches = plan::array(&target["databases"])?
            .iter()
            .filter(|db| db["key"] == key);
        let db = matches.next().ok_or("测量目标缺少已放置数据库")?;
        let connection = defaults_connection(root, db)?;
        let mode = if shared { "shared" } else { "dedicated" };
        if matches.next().is_some()
            || db["mode"] != mode
            || db["server_uuid"] != database["server_uuid"]
            || connection["tls_mode"] != "required"
            || connection["host"] != "127.0.0.1"
            || connection["port"] != database["control"]["port"]
        {
            return Err("测量目标的数据库、TLS 或实例身份不符".into());
        }
        rows.push(json!({"key":key,"mode":mode,"connection":connection}));
    }
    Ok(Value::Array(rows))
}

pub(super) fn limits(manifest: &Value, reserve: u64) -> Result<Value> {
    let mut databases = plan::array(&manifest["databases"])?
        .iter()
        .filter(|db| db["key"] == "shared-control");
    let db = databases.next().ok_or("缺少控制库")?;
    let mut users = plan::array(&db["tables"])?
        .iter()
        .filter(|row| row["table"] == "sys_user");
    let count = users
        .next()
        .and_then(|row| row["rows"].as_u64())
        .ok_or("备份缺少用户行数")?;
    if databases.next().is_some()
        || db["kind"] != "combined"
        || users.next().is_some()
        || count < 11
        || reserve == 0
    {
        return Err("控制库用户行数或原余量不可信".into());
    }
    // 仅观察阶段用全库用户总数作单槽已用量的保守上界，实际提额须另取逐槽前像。
    let tenant = count
        .max(10 + 1)
        .checked_add(reserve)
        .filter(|n| *n <= i32::MAX as u64)
        .ok_or("首轮观察额度越界")?;
    Ok(
        json!({"system_max_users":count.max(100+1),"tenant_max_users":tenant,"import_headroom_per_tenant":reserve}),
    )
}
