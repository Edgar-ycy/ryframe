//! 独立测量副本只补足本租户缺少的用户额度，已满足的行仍参与前后像核验。
use crate::{Result, recovery::clone::native::seed::capacity::model};
use serde_json::{Value, json};

pub(super) fn validate_limits(environment: &Value) -> Result<()> {
    let quota = &environment["quota"];
    let tenants = &quota["tenant_max_users"];
    let upper = if tenants.is_object() {
        i32::MAX as u64
    } else {
        9_007_199_254_740_991
    };
    let number = |value: &Value| {
        value
            .as_u64()
            .filter(|n| (1..=upper).contains(n))
            .ok_or("配额必须为范围内正整数")
    };
    let minimum = 11 + number(&quota["import_headroom_per_tenant"])?;
    if number(&quota["system_max_users"])? < 101 {
        return Err("系统配额必须覆盖管理员和固定普通身份".into());
    }
    if let Some(slots) = tenants.as_object() {
        if !environment["runtime"]["restore_receipt"].is_object() || slots.len() != 10 {
            return Err("逐租户配额仅适用于绑定恢复收据的独立副本，必须登记十个槽位".into());
        }
        for index in 1..=10 {
            if number(&tenants[format!("tenant-{index:02}")])? < minimum {
                return Err("逐租户配额不足以覆盖管理员、普通身份及导入余量".into());
            }
        }
    } else if number(tenants)? < minimum {
        return Err("配额必须覆盖管理员、固定普通身份及导入余量".into());
    }
    Ok(())
}

pub(super) fn maximum(environment: &Value, group: &Value) -> Result<u64> {
    let quota = &environment["quota"];
    let tenants = &quota["tenant_max_users"];
    let limit = match group["kind"].as_str() {
        Some("system") => &quota["system_max_users"],
        Some("tenant") if tenants.is_object() => {
            validate_limits(environment)?;
            &tenants[group["slot"].as_str().ok_or("逐租户配额缺少槽位")?]
        }
        Some("tenant") => tenants,
        _ => return Err("身份配额组无效".into()),
    };
    limit.as_u64().ok_or_else(|| "用户配额配置无效".into())
}

pub(super) fn targets(identity: &Value) -> Result<Vec<Value>> {
    let environment = &identity["environment"];
    let tenants = &environment["quota"]["tenant_max_users"];
    if !tenants.is_object() {
        return model::targets(identity);
    }
    validate_limits(environment)?;
    // 原种子模型只接受单值。临时投影仅用于复核固定组和槽位，逐槽还原真实上限。
    let mut projection = json!({"groups":identity["groups"],"environment":{
        "tenants":environment["tenants"],"quota":environment["quota"]}});
    projection["environment"]["quota"]["tenant_max_users"] = tenants["tenant-01"].clone();
    let mut entries = model::targets(&projection)?;
    for (entry, group) in entries
        .iter_mut()
        .zip(identity["groups"].as_array().ok_or("缺少身份组")?)
    {
        entry["max_users"] = json!(maximum(environment, group)?);
    }
    Ok(entries)
}

pub(super) fn required_limit(target: &Value, current: &Value, used: &Value) -> Result<u64> {
    let current = current
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("原用户配额无效")?;
    let needed = used
        .as_u64()
        .and_then(|count| count.checked_add(target["new_users"].as_u64()?))
        .and_then(|count| count.checked_add(target["import_headroom"].as_u64()?))
        .ok_or("测量副本用户计数无效或配额加法溢出")?;
    let limit = current.max(needed);
    if limit > i32::MAX as u64 {
        return Err("测量副本用户上限超出产品范围".into());
    }
    Ok(limit)
}

/// 调用方从原身份计划的受验绑定取得导入余量，按身份组顺序提供详情和用量。
pub(super) fn actions(
    identity: &Value,
    observations: &[Value],
    bound_headroom: u64,
) -> Result<Vec<Value>> {
    let targets = targets(identity)?;
    if identity["environment"]["quota"]["import_headroom_per_tenant"].as_u64()
        != Some(bound_headroom)
        || observations.len() != targets.len()
    {
        return Err("测量副本的导入余量或观察数量与原身份计划不一致".into());
    }
    targets
        .into_iter()
        .zip(observations)
        .map(|(mut target, observed)| {
            let detail = model::data(&observed["tenant"])?;
            let usage = model::data(&observed["usage"])?;
            let limit = required_limit(&target, &detail["max_users"], &usage["users"]["used"])?;
            if identity["environment"]["quota"]["tenant_max_users"].is_object()
                && target["max_users"] != limit
            {
                return Err("登记配额不等于该租户实际所需的精确上限".into());
            }
            target["max_users"] = json!(limit);
            // 共用身份、用量、角色容量、i32 上界及完整前后像校验。
            model::action(&target, observed)
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const HEADROOM: u64 = 960;

    pub(in crate::data::performance_identities) fn fixture() -> (Value, Vec<Value>) {
        let mut groups = Vec::new();
        let mut tenants = Vec::new();
        let mut observations = Vec::new();
        for index in 0..=10 {
            let (slot, kind, count, maximum) = if index == 0 {
                ("system".to_owned(), "system", 100, 100)
            } else {
                let slot = format!("tenant-{index:02}");
                tenants.push(json!({"tenant_id":slot}));
                (slot, "tenant", 10, 20)
            };
            groups.push(json!({"slot":slot,"tenant_id":slot,"kind":kind,
                "count":count,"users":vec![json!({});count]}));
            let usage = json!({"tenant_id":slot,"users":{"used":1,"limit":maximum},
                "roles":{"used":1,"limit":10}});
            observations.push(json!({
                "tenant":{"code":200,"data":{"tenant_id":slot,"name":slot,"domain":null,
                    "expire_at":null,"status":"enabled","max_users":maximum,"max_roles":10,
                    "max_storage_mb":512,"max_requests_per_min":60000,"usage":usage,
                    "expiration_status":"never","capacity_status":{"users":"available"}}},
                "usage":{"code":200,"data":usage}
            }));
        }
        let identity = json!({"groups":groups,"environment":{"tenants":tenants,
            "quota":{"system_max_users":1000,"tenant_max_users":1000,
                "import_headroom_per_tenant":HEADROOM}}});
        (identity, observations)
    }

    fn set_usage(row: &mut Value, resource: &str, field: &str, value: u64) {
        row["tenant"]["data"]["usage"][resource][field] = json!(value);
        row["usage"]["data"][resource][field] = json!(value);
    }

    #[test]
    fn keeps_all_slots_and_only_increases_insufficient_limits() {
        let (identity, mut rows) = fixture();
        set_usage(&mut rows[2], "users", "used", 4);
        for (slot, limit) in [(3, 971), (4, 1200)] {
            rows[slot]["tenant"]["data"]["max_users"] = json!(limit);
            set_usage(&mut rows[slot], "users", "limit", limit);
        }
        let items = actions(&identity, &rows, HEADROOM).unwrap();
        assert_eq!(items.len(), 11);
        for (index, item) in items.iter().enumerate() {
            let expected = match index {
                0 => 101,
                2 => 974,
                4 => 1200,
                _ => 971,
            };
            assert_eq!(item["target"]["max_users"], expected);
            assert_eq!(item["observed"], rows[index]);
            let mut after = item["before"].clone();
            after["tenant"]["max_users"] = json!(expected);
            assert_eq!(item["after"], after);
            assert_eq!(item["before"] == item["after"], matches!(index, 3 | 4));
        }
    }

    #[test]
    fn exact_limits_are_bound_to_all_ten_measurement_slots() {
        let (mut plan, mut rows) = fixture();
        set_usage(&mut rows[2], "users", "used", 4);
        let scalar = actions(&plan, &rows, HEADROOM).unwrap();
        let mut limits = json!({});
        for item in &scalar[1..] {
            let target = &item["target"];
            limits[target["slot"].as_str().unwrap()] = target["max_users"].clone();
        }
        plan["environment"]["quota"]["system_max_users"] = json!(101);
        plan["environment"]["quota"]["tenant_max_users"] = limits;
        assert!(targets(&plan).is_err());
        plan["environment"]["runtime"] = json!({"restore_receipt":{"path":"receipt"}});
        assert_eq!(actions(&plan, &rows, HEADROOM).unwrap(), scalar);
        assert_eq!(
            maximum(&plan["environment"], &plan["groups"][2]).unwrap(),
            974
        );
        let mut missing = plan.clone();
        missing["environment"]["quota"]["tenant_max_users"]
            .as_object_mut()
            .unwrap()
            .remove("tenant-10");
        assert!(targets(&missing).is_err());
        missing["environment"]["quota"]["tenant_max_users"]["tenant-11"] = json!(971);
        assert!(targets(&missing).is_err());
        for (key, value) in [
            ("tenant-11", json!(971)),
            ("tenant-01", json!(970)),
            ("tenant-02", json!(2147483648_u64)),
            ("tenant-03", json!("971")),
        ] {
            let mut invalid = plan.clone();
            invalid["environment"]["quota"]["tenant_max_users"][key] = value;
            assert!(targets(&invalid).is_err());
        }
        let mut changed = plan.clone();
        changed["environment"]["quota"]["system_max_users"] = json!(102);
        assert!(actions(&changed, &rows, HEADROOM).is_err());
        plan["environment"]["quota"]["tenant_max_users"]["tenant-02"] = json!(975);
        assert!(actions(&plan, &rows, HEADROOM).is_err());
    }

    #[test]
    fn api_capture_requires_exact_sql_counts_and_limits() {
        use super::super::{measurement_capture::exact_actions, measurement_plan::project};
        let (mut identity, rows) = fixture();
        identity["environment"]["quota"]["system_max_users"] = json!(101);
        identity["environment"]["quota"]["tenant_max_users"] = json!(971);
        let targets = targets(&identity).unwrap();
        let tenants = targets
            .iter()
            .enumerate()
            .map(|(i, target)| {
                json!({"slot":target["slot"],
            "tenant":{"status":"enabled","tenant_id":target["tenant_id"],"users":1,"roles":1,
            "max_roles":10,"max_users":if i==0 {100}else{20}}})
            })
            .collect::<Vec<_>>();
        let sql = json!({"observations":project(&targets,&json!(tenants)).unwrap(),
            "reserve":{"import_headroom_per_tenant":HEADROOM}});
        let observations = json!(rows);
        assert_eq!(
            exact_actions(&identity, &sql, &observations).unwrap().len(),
            11
        );
        for key in [
            "users",
            "roles",
            "current_max_users",
            "max_roles",
            "proposed_max_users",
            "slot",
        ] {
            let mut invalid = sql.clone();
            invalid["observations"][6][key] = json!(123);
            assert!(exact_actions(&identity, &invalid, &observations).is_err());
        }
        identity["environment"]["quota"]["tenant_max_users"] = json!(972);
        assert!(exact_actions(&identity, &sql, &observations).is_err());
    }

    #[test]
    fn rejects_unbound_rows_changed_reserve_exhausted_roles_and_overflow() {
        let (identity, rows) = fixture();
        assert!(actions(&identity, &rows, HEADROOM - 1).is_err());
        assert!(actions(&identity, &rows[..10], HEADROOM).is_err());
        let mut swapped = rows.clone();
        swapped.swap(1, 2);
        assert!(actions(&identity, &swapped, HEADROOM).is_err());
        for (resource, used) in [
            ("roles", 10),
            ("users", i32::MAX as u64),
            ("users", u64::MAX),
        ] {
            let mut invalid = rows.clone();
            set_usage(&mut invalid[1], resource, "used", used);
            assert!(actions(&identity, &invalid, HEADROOM).is_err());
        }
    }
}
