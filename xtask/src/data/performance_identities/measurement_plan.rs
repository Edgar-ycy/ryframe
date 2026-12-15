//! 仅观察独立副本的配额。SQL 用量没有 API 全部可编辑字段，不能作为 PUT 授权。
use super::{inspection, measurement_quota, plan};
use crate::{
    Result,
    recovery::{inputs::document, runtime::performance},
};
use serde_json::{Value, json};
use std::path::Path;

// 原计划仅校验公开模型与语义摘要，不加载其关联的私有环境和凭据。
fn bound_reserve(original: &Value, measurement: &Value) -> Result<u64> {
    plan::validate(original).map_err(|_| "原导入余量计划结构或语义摘要无效")?;
    let reserve = original["environment"]["quota"]["import_headroom_per_tenant"]
        .as_u64()
        .ok_or("原导入余量缺失")?;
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
    Ok(
        json!({"format_version":1,"kind":"measurement-quota-sql-observation",
        "status":"observed","remote_writes":0,"api_before_required":true,
        "identity_plan":identity_binding,"plan_sha256":identity.value["plan_sha256"],
        "reserve":{"plan":reserve_binding,"import_headroom_per_tenant":reserve},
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
