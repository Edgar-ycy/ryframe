//! 仅观察独立副本的配额。SQL 用量没有 API 全部可编辑字段，不能作为 PUT 授权。
use super::{inspection, measurement_quota, plan};
use crate::{
    Result,
    devex::import_samples,
    recovery::{inputs::document, runtime::performance},
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn workload_root(source: &Value) -> Result<&Path> {
    document::exact(source, &["root", "template"], "导入负载来源")?;
    let root = Path::new(plan::text(source, "root")?);
    let template = document::binding_shape(&source["template"], "运行负载模板")?;
    if !root.is_absolute() || !template.path.starts_with(root.join(".local-tests")) {
        return Err("导入负载模板不在登记根的验收目录".into());
    }
    Ok(root)
}

pub(super) fn bind_workload(source: &Value, floor: u64) -> Result<Value> {
    use crate::local_test_path::{LocalTestPathKind, validate_absolute_path};
    let root = workload_root(source)?;
    validate_absolute_path(root, LocalTestPathKind::ExistingDirectory)?;
    let (_, template) = document::bound_file(root, &source["template"], "导入负载模板")?;
    super::measurement_capture::single_file(&template.path)?;
    let cycles = import_samples::registered_cycles(&template.value)?;
    template.assert_unchanged()?;
    super::measurement_capture::single_file(&template.path)?;
    Ok(json!({"source":source,"cycles":cycles,"registered_floor":floor}))
}

pub(super) fn effective_headroom(model: &Value) -> Result<u64> {
    document::exact(
        model,
        &["source", "cycles", "registered_floor"],
        "导入余量模型",
    )?;
    workload_root(&model["source"])?;
    let floor = model["registered_floor"]
        .as_u64()
        .filter(|n| (1..=i32::MAX as u64).contains(n))
        .ok_or("原导入余量不在配额范围内")?;
    Ok(floor.max(import_samples::import_headroom(&model["cycles"])?))
}

fn recheck_workload(model: &Value, floor: u64) -> Result<u64> {
    let required = effective_headroom(model)?;
    if *model != bind_workload(&model["source"], floor)? {
        return Err("登记的导入周期、原余量或模板已变化".into());
    }
    Ok(required)
}

/// 准备配置和派发负载都核对实际周期。旧计划保留原签收，不能按不足的余量开跑。
pub(crate) fn check_runtime(identity: &Value, cycles: &Value) -> Result<()> {
    let environment = &identity["environment"];
    let headroom = document::integer(
        &environment["quota"]["import_headroom_per_tenant"],
        "测量导入余量",
    )?;
    if let Some(model) = environment.get("import_workload") {
        let floor = document::integer(&model["registered_floor"], "原导入余量")?;
        if model["cycles"] != *cycles || recheck_workload(model, floor)? != headroom {
            return Err("测量周期或导入余量与登记模型不一致".into());
        }
    }
    if !environment["runtime"]["restore_receipt"].is_object()
        || headroom < import_samples::import_headroom(cycles)?
    {
        return Err("独立测量导入余量未覆盖全部正式样本及预热".into());
    }
    Ok(())
}

// 原计划仅校验公开模型与语义摘要，不加载其关联的私有环境和凭据。
fn bound_reserve(original: &Value, measurement: &Value) -> Result<u64> {
    plan::validate(original).map_err(|_| "原导入余量计划结构或语义摘要无效")?;
    let reserve = original["environment"]["quota"]["import_headroom_per_tenant"]
        .as_u64()
        .ok_or("原导入余量缺失")?;
    let reserve = match measurement["environment"].get("import_workload") {
        Some(model) => recheck_workload(model, reserve)?,
        None => reserve,
    };
    if measurement["environment"]["quota"]["import_headroom_per_tenant"].as_u64() != Some(reserve)
        || !measurement["environment"]["runtime"]["restore_receipt"].is_object()
    {
        return Err("测量身份计划未绑定原导入余量及独立副本".into());
    }
    Ok(reserve)
}

pub(super) fn request(root: &Path, path: &Path) -> Result<Value> {
    let request = document::read(path, root, "测量配额观察请求")?;
    let (driver, original_root) = decode(&request.value)?;
    let observed = observe(
        driver,
        &request.value["identity_plan"],
        original_root,
        &request.value["reserve_plan"],
    )?;
    request.assert_unchanged()?;
    Ok(observed)
}

pub(super) fn decode(value: &Value) -> Result<(&Path, &Path)> {
    use crate::local_test_path::{
        LocalTestPathKind, validate_absolute_path, validate_local_test_path,
    };
    document::exact(
        value,
        &[
            "format_version",
            "driver",
            "identity_plan",
            "original_root",
            "reserve_plan",
        ],
        "配额观察请求",
    )?;
    if value["format_version"].as_u64() != Some(1) {
        return Err("配额观察请求版本无效".into());
    }
    let driver = Path::new(plan::text(value, "driver")?);
    let original = Path::new(plan::text(value, "original_root")?);
    let identity = document::binding_shape(&value["identity_plan"], "测量身份计划")?;
    let reserve = document::binding_shape(&value["reserve_plan"], "原余量计划")?;
    if identity.path == reserve.path {
        return Err("测量身份计划不能复用原余量计划".into());
    }
    for (base, binding) in [(driver, identity), (original, reserve)] {
        validate_absolute_path(base, LocalTestPathKind::ExistingDirectory)?;
        validate_local_test_path(&binding.path, base, LocalTestPathKind::ExistingFile)?;
    }
    Ok((driver, original))
}

/// 两个根目录分别来自本轮协调工作树和原余量计划所在工作树。
fn observe(
    driver: &Path,
    identity_binding: &Value,
    original_root: &Path,
    reserve_binding: &Value,
) -> Result<Value> {
    let (_, original) = document::bound_file(original_root, reserve_binding, "原导入余量计划")?;
    let (_, identity) = document::bound_file(driver, identity_binding, "测量身份计划")?;
    let reserve = bound_reserve(&original.value, &identity.value)?;
    let private = plan::load(&identity.value, driver)?;
    let authority = performance::measurement_authority(driver, &private)?;
    let actor = &authority["source"]["administrator"];
    let database =
        inspection::measurement_admin(&identity.value, plan::text(actor, "subject_id")?)?;
    if database["subject_id"] != actor["subject_id"]
        || database["scope_id"] != authority["scope_id"]
        || database["api_process"] != authority["api_process"]
        || database["server_uuid"] != private["database"]["server_uuid"]
        || authority["generation"].is_null()
    {
        return Err("测量管理员、数据库与受验运行代次不一致".into());
    }
    let observations = project(
        &measurement_quota::targets(&identity.value)?,
        &database["tenants"],
    )?;
    if private != plan::load(&identity.value, driver)? {
        return Err("配额观察期间测量身份计划来源变化".into());
    }
    identity.assert_unchanged()?;
    original.assert_unchanged()?;
    let mut basis = json!({"plan":reserve_binding,"import_headroom_per_tenant":reserve});
    if let Some(model) = identity.value["environment"].get("import_workload") {
        basis["import_workload"] = model.clone();
    }
    Ok(
        json!({"format_version":1,"kind":"measurement-quota-sql-observation",
        "status":"observed","remote_writes":0,"api_before_required":true,
        "identity_plan":identity_binding,"plan_sha256":identity.value["plan_sha256"],
        "reserve":basis,
        "authority":authority,"server_uuid":database["server_uuid"],"observations":observations}),
    )
}

pub(super) fn project(targets: &[Value], rows: &Value) -> Result<Vec<Value>> {
    let rows = plan::array(rows)?;
    if rows.len() != 11 || targets.len() != rows.len() {
        return Err("配额 SQL 观察必须覆盖全部十一组".into());
    }
    targets
        .iter()
        .zip(rows)
        .map(|(target, row)| {
            let tenant = &row["tenant"];
            let used = tenant["roles"].as_u64().ok_or("实际角色计数缺失")?;
            let roles = tenant["max_roles"].as_u64().ok_or("实际角色容量缺失")?;
            if row["slot"] != target["slot"]
                || tenant["tenant_id"] != target["tenant_id"]
                || tenant["status"] != "enabled"
                || (roles > 0 && roles <= used)
            {
                return Err("配额 SQL 观察槽位、租户或角色容量不符".into());
            }
            let current = &tenant["max_users"];
            let proposed = measurement_quota::required_limit(target, current, &tenant["users"])?;
            Ok(json!({"slot":row["slot"],"tenant_id":tenant["tenant_id"],
            "users":tenant["users"],"roles":used,"max_roles":roles,
            "new_users":target["new_users"],"import_headroom":target["import_headroom"],
            "current_max_users":current,"proposed_max_users":proposed}))
        })
        .collect()
}

#[cfg(test)]
mod workload_tests {
    use super::*;

    fn template() -> Result<Value> {
        let workflows: Value =
            serde_json::from_str(include_str!("../../devex/runtime_workloads.json"))?;
        let slots = (0..100)
            .map(|i| json!({"tenant_slot":format!("tenant-{:02}",i%10+1)}))
            .collect::<Vec<_>>();
        let mut selections = json!({});
        for n in [10, 50, 100] {
            for i in 1..=10 {
                selections[n.to_string()][format!("tenant-{i:02}")] = json!(n / 10);
            }
        }
        Ok(
            json!({"schema_version":1,"contract":{"cycles":10,"workloads":workflows,
            "measurement_model":{"import_rows_per_file":1},
            "identity_pools":{"tenants":{"slots":slots,"selections":selections}}}}),
        )
    }

    #[test]
    fn import_reserve_counts_all_warmups_and_rejects_understatement() -> Result<()> {
        let template = template()?;
        assert_eq!(import_samples::registered_cycles(&template)?, 10);
        for (cycles, total) in [(10, 1120), (11, 1232), (100, 11200)] {
            assert_eq!(import_samples::import_headroom(&json!(cycles))?, total);
        }
        for cycles in [
            json!(-1),
            json!(0),
            json!(9),
            json!(101),
            json!(65546),
            json!(u64::MAX),
            json!("10"),
        ] {
            assert!(import_samples::import_headroom(&cycles).is_err());
        }
        for (pointer, value) in [
            ("/cycles", json!(9)),
            ("/measurement_model/import_rows_per_file", json!(0)),
            ("/workloads/jobs/1/identity_pool", json!("system")),
            ("/workloads/jobs/1/steps", json!([])),
            (
                "/identity_pools/tenants/slots/0/tenant_slot",
                json!("tenant-02"),
            ),
            ("/identity_pools/tenants/selections/100/tenant-01", json!(9)),
        ] {
            let mut invalid = template.clone();
            *invalid["contract"].pointer_mut(pointer).unwrap() = value;
            assert!(
                import_samples::registered_cycles(&invalid).is_err(),
                "{pointer}"
            );
        }
        Ok(())
    }

    #[test]
    fn import_reserve_binds_template_original_floor_and_runtime_cycles() -> Result<()> {
        let fixture = super::super::test_fixture::Fixture::new();
        let root = crate::workspace::root_dir();
        let path = fixture.directory.join("runtime-template.json");
        std::fs::write(&path, serde_json::to_vec(&template()?)?)?;
        let source = json!({"root":root,"template":document::binding(&document::read(&path,&root,"测试模板")?)});
        let mut env = plan::load(&fixture.plan, &root)?;
        env["quota"]["import_headroom_per_tenant"] = json!(960);
        let private = fixture.directory.join("reserve-environment.json");
        super::super::evidence::new(&private, &env)?;
        let original = plan::create(&env, &root, &private)?;
        let before = document::hash(&original)?;
        let model = bind_workload(&source, 960)?;
        let identity = json!({"environment":{"runtime":{"restore_receipt":{}},
            "quota":{"import_headroom_per_tenant":1120},"import_workload":model}});
        assert_eq!(bound_reserve(&original, &identity)?, 1120);
        check_runtime(&identity, &json!(10))?;
        assert!(check_runtime(&identity, &json!(11)).is_err());
        assert_eq!(effective_headroom(&bind_workload(&source, 1500)?)?, 1500);
        for key in ["registered_floor", "cycles"] {
            let mut forged = identity.clone();
            forged["environment"]["import_workload"][key] = json!(11);
            assert!(bound_reserve(&original, &forged).is_err());
        }
        for limit in [960, 1119, 1121] {
            let mut changed = identity.clone();
            changed["environment"]["quota"]["import_headroom_per_tenant"] = json!(limit);
            assert!(bound_reserve(&original, &changed).is_err());
            assert!(check_runtime(&changed, &json!(10)).is_err());
        }
        let mut legacy = identity.clone();
        legacy["environment"]
            .as_object_mut()
            .unwrap()
            .remove("import_workload");
        legacy["environment"]["quota"]["import_headroom_per_tenant"] = json!(960);
        assert_eq!(bound_reserve(&original, &legacy)?, 960);
        assert!(check_runtime(&legacy, &json!(10)).is_err());
        assert_eq!(before, document::hash(&original)?);
        let mut replaced = template()?;
        replaced["contract"]["cycles"] = json!(11);
        std::fs::write(&path, serde_json::to_vec(&replaced)?)?;
        assert!(bound_reserve(&original, &identity).is_err());
        assert!(check_runtime(&identity, &json!(10)).is_err());
        Ok(())
    }

    #[test]
    fn import_reserve_limits_are_idempotent_and_system_unchanged() -> Result<()> {
        let (mut identity, mut rows) = measurement_quota::tests::fixture();
        let headroom = import_samples::import_headroom(&json!(10))?;
        identity["environment"]["quota"]["import_headroom_per_tenant"] = json!(headroom);
        identity["environment"]["quota"]["tenant_max_users"] = json!(1500);
        let set_limit = |row: &mut Value, limit: u64| {
            row["tenant"]["data"]["max_users"] = json!(limit);
            row["tenant"]["data"]["usage"]["users"]["limit"] = json!(limit);
            row["usage"]["data"]["users"]["limit"] = json!(limit);
        };
        set_limit(&mut rows[1], 1131);
        set_limit(&mut rows[2], 1500);
        let actions = measurement_quota::actions(&identity, &rows, headroom)?;
        assert_eq!(actions[0]["target"]["max_users"], 101);
        assert_eq!(actions[0]["target"]["import_headroom"], 0);
        assert!(
            actions[1..=2]
                .iter()
                .all(|row| row["before"] == row["after"])
        );
        for (row, action) in rows.iter_mut().zip(&actions) {
            let limit = action["target"]["max_users"].as_u64().unwrap();
            set_limit(row, limit);
        }
        let repeated = measurement_quota::actions(&identity, &rows, headroom)?;
        assert!(repeated.iter().all(|row| row["before"] == row["after"]));
        assert!(
            repeated[3..]
                .iter()
                .all(|row| row["target"]["max_users"] == 1131)
        );
        assert!(measurement_quota::actions(&identity, &rows, 960).is_err());
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn quota_observation_rejects_ambiguous_or_unbound_input() -> Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let directory = root.join(".local-tests");
    std::fs::create_dir(&directory)?;
    let file = |name: &str| -> Result<Value> {
        let path = directory.join(name);
        std::fs::write(&path, b"{}")?;
        Ok(json!({"path":path,"bytes":2,"sha256":"a".repeat(64)}))
    };
    let request = json!({"format_version":1,"driver":root,"original_root":root,
        "identity_plan":file("identity.json")?,"reserve_plan":file("reserve.json")?});
    assert_eq!(decode(&request)?, (root, root));
    for (field, value) in [
        ("format_version", json!(2)),
        ("write", json!(false)),
        ("driver", json!("relative")),
        ("original_root", json!(null)),
        ("reserve_plan", request["identity_plan"].clone()),
        ("identity_plan", json!({})),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        assert!(decode(&invalid).is_err());
    }
    let mut missing = request.clone();
    missing.as_object_mut().unwrap().remove("original_root");
    assert!(decode(&missing).is_err());
    let mut changed = request;
    changed["reserve_plan"]["extra"] = json!(true);
    assert!(decode(&changed).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn reserve_uses_only_the_bound_public_plan_and_rejects_drift() -> Result<()> {
    let fixture = super::test_fixture::Fixture::new();
    let root = crate::workspace::root_dir();
    let path = fixture.directory.join("reserve.json");
    std::fs::write(&path, serde_json::to_vec(&fixture.plan)?)?;
    let binding = document::binding(&document::read(&path, &root, "原余量测试计划")?);
    let (_, original) = document::bound_file(&root, &binding, "原余量测试计划")?;
    let mut measurement = json!({"environment":{"quota":{"import_headroom_per_tenant":100},
        "runtime":{"restore_receipt":{}}}});
    assert_eq!(bound_reserve(&original.value, &measurement)?, 100);
    measurement["environment"]["quota"]["import_headroom_per_tenant"] = json!(101);
    assert!(bound_reserve(&original.value, &measurement).is_err());
    let mut changed = original.value.clone();
    changed["environment"]["quota"]["import_headroom_per_tenant"] = json!(101);
    assert!(bound_reserve(&changed, &measurement).is_err());
    std::fs::write(&path, serde_json::to_vec(&changed)?)?;
    assert!(document::bound_file(&root, &binding, "原余量测试计划").is_err());
    assert!(original.assert_unchanged().is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn sql_preview_is_slot_bound_and_does_not_supply_api_actions() -> Result<()> {
    let mut targets = vec![];
    let mut rows = vec![];
    for index in 0..11 {
        let (slot, count, headroom) = if index == 0 {
            ("system".to_string(), 100, 0)
        } else {
            (format!("tenant-{index:02}"), 10, 100)
        };
        targets.push(
            json!({"slot":slot,"tenant_id":slot,"new_users":count,"import_headroom":headroom}),
        );
        rows.push(
            json!({"slot":slot,"tenant":{"tenant_id":slot,"users":1,"roles":1,"max_roles":2,
            "status":"enabled","max_users":100}}),
        );
    }
    rows[2]["tenant"]["max_users"] = json!(1200);
    let observed = project(&targets, &json!(rows))?;
    assert_eq!(observed[0]["proposed_max_users"], 101);
    assert_eq!(observed[1]["proposed_max_users"], 111);
    assert_eq!(observed[2]["proposed_max_users"], 1200);
    assert!(
        observed
            .iter()
            .all(|item| item.get("before").is_none() && item.get("body").is_none())
    );
    rows.swap(1, 2);
    assert!(project(&targets, &json!(rows)).is_err());
    rows.swap(1, 2);
    rows[3]["tenant"]["roles"] = json!(2);
    assert!(project(&targets, &json!(rows)).is_err());
    Ok(())
}
