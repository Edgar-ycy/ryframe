use super::*;

fn identity_plan() -> Value {
    let tenants = (1..=10)
        .map(|n| json!({"tenant_id":format!("tenant_{n}")}))
        .collect::<Vec<_>>();
    let mut groups = vec![
        json!({"slot":"system","tenant_id":"system","kind":"system","count":100,"users":vec![json!({});100]}),
    ];
    for (index, tenant) in tenants.iter().enumerate() {
        groups.push(json!({"slot":format!("tenant-{:02}",index+1),"tenant_id":tenant["tenant_id"],"kind":"tenant","count":10,"users":vec![json!({});10]}));
    }
    json!({"groups":groups,"environment":{"tenants":tenants,"quota":{"system_max_users":150,"tenant_max_users":30,"import_headroom_per_tenant":5}}})
}

fn quota_usage(used: u64, limit: u64) -> Value {
    let points = (u128::from(used) * 10_000)
        .checked_div(u128::from(limit))
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    let status = match points {
        None => "unlimited",
        Some(10_000..) => "exceeded",
        Some(9_000..) => "critical",
        Some(8_000..) => "warning",
        Some(_) => "normal",
    };
    json!({"used":used,"limit":(limit > 0).then_some(limit),"percentage_basis_points":points,"status":status})
}

fn observed(max_users: u64, max_roles: u64, users: u64, roles: u64) -> Value {
    let usage = json!({
        "tenant_id":"tenant_1","calculated_at":"2026-01-01T00:00:00Z",
        "users":quota_usage(users,max_users),"roles":quota_usage(roles,max_roles),
        "storage":quota_usage(0,0),
        "request_window":{"current":1,"limit":1000,"percentage_basis_points":10,"remaining_secs":60,"status":"normal"},
        "auxiliary":{"pending_jobs":0,"running_jobs":0,"dead_jobs":0,"enabled_schedules":0,"active_user_imports":0,"cron_enabled":false}
    });
    let capacity = ["exceeded", "critical", "warning", "normal"]
        .into_iter()
        .find(|status| usage["users"]["status"] == *status || usage["roles"]["status"] == *status)
        .unwrap_or("unlimited");
    let tenant = json!({"tenant_id":"tenant_1","name":"租户一","domain":null,"expire_at":null,"status":"enabled",
        "max_users":max_users,"max_roles":max_roles,"max_storage_mb":0,"max_requests_per_min":1000,
        "usage":usage,"expiration_status":"never","capacity_status":capacity});
    let response = |id: &str, data: &Value| json!({"code":200,"message":"成功","error_key":null,"details":null,"request_id":id,"data":data});
    json!({
        "tenant":response("019b76da-a800-7000-8000-000000000001",&tenant),
        "usage":response("019b76da-a800-7000-8000-000000000002",&usage)
    })
}

#[test]
fn quota_observation_and_update_images_match_the_current_http_dtos() -> Result<()> {
    let path = crate::workspace::root_dir().join("openapi/openapi.json");
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let openapi: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let schemas = &openapi["components"]["schemas"];
    let raw = observed(20, 5, 8, 2);
    let item = action(&targets(&identity_plan())?[1], &raw)?;
    let usage = &raw["usage"]["data"];
    for (name, value) in [
        ("ApiResponse_TenantCapacityVo", &raw["tenant"]),
        ("ApiResponse_TenantUsageVo", &raw["usage"]),
        ("TenantCapacityVo", &raw["tenant"]["data"]),
        ("TenantVo", &item["before"]["tenant"]),
        ("TenantVo", &item["after"]["tenant"]),
        ("TenantUsageVo", usage),
        ("TenantQuotaUsageVo", &usage["users"]),
        ("TenantQuotaUsageVo", &usage["roles"]),
        ("TenantQuotaUsageVo", &usage["storage"]),
        ("TenantRequestWindowUsageVo", &usage["request_window"]),
        ("TenantAuxiliaryUsageVo", &usage["auxiliary"]),
    ] {
        let properties = document::object(&schemas[name]["properties"], name)?;
        let fields = properties.keys().map(String::as_str).collect::<Vec<_>>();
        document::exact(value, &fields, name)?;
    }
    assert!(raw["tenant"]["data"]["capacity_status"].is_string());
    assert_eq!(raw["tenant"]["data"]["usage"], *usage);
    assert_eq!(item["observed"], raw);
    Ok(())
}

#[test]
fn fixed_identity_plan_keeps_eleven_targets_and_rejects_invalid_plan() {
    let plan = identity_plan();
    let result = targets(&plan).unwrap();
    assert_eq!(result.len(), 11);
    assert_eq!(
        result[0],
        json!({"slot":"system","tenant_id":"system","new_users":100,"import_headroom":0,"max_users":150})
    );
    assert_eq!(
        result[10],
        json!({"slot":"tenant-10","tenant_id":"tenant_10","new_users":10,"import_headroom":5,"max_users":30})
    );
    for case in [
        "missing-quota",
        "missing-tenant",
        "duplicate-tenant",
        "duplicate-system",
        "unicode-tenant",
        "wrong-group",
        "wrong-count",
        "missing-user",
        "boolean-quota",
        "zero-headroom",
        "oversized-quota",
    ] {
        let mut invalid = plan.clone();
        match case {
            "missing-quota" => {
                invalid["environment"]
                    .as_object_mut()
                    .unwrap()
                    .remove("quota");
            }
            "missing-tenant" => {
                invalid["environment"]["tenants"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }
            "duplicate-tenant" => {
                invalid["environment"]["tenants"][1]["tenant_id"] = json!("tenant_1")
            }
            "duplicate-system" => {
                invalid["environment"]["tenants"][0]["tenant_id"] = json!("system");
                invalid["groups"][1]["tenant_id"] = json!("system");
            }
            "unicode-tenant" => invalid["environment"]["tenants"][0]["tenant_id"] = json!("租户"),
            "wrong-group" => invalid["groups"][1]["slot"] = json!("tenant-02"),
            "wrong-count" => invalid["groups"][0]["count"] = json!(99),
            "missing-user" => {
                invalid["groups"][1]["users"].as_array_mut().unwrap().pop();
            }
            "boolean-quota" => invalid["environment"]["quota"]["tenant_max_users"] = json!(true),
            "zero-headroom" => {
                invalid["environment"]["quota"]["import_headroom_per_tenant"] = json!(0)
            }
            _ => invalid["environment"]["quota"]["tenant_max_users"] = json!(2147483648_u64),
        }
        assert!(targets(&invalid).is_err(), "{case}");
    }
}

#[test]
fn complete_action_images_classify_before_after_and_unrelated_changes() {
    let target = targets(&identity_plan()).unwrap().remove(1);
    let before = observed(20, 5, 8, 2);
    let item = action(&target, &before).unwrap();
    let expected_before = json!({"tenant":{"tenant_id":"tenant_1","name":"租户一","domain":null,"expire_at":null,"status":"enabled",
        "max_users":20,"max_roles":5,"max_storage_mb":0,"max_requests_per_min":1000},"users":8,"roles":2});
    let mut expected_after = expected_before.clone();
    expected_after["tenant"]["max_users"] = json!(30);
    assert_eq!(
        item,
        json!({"target":target,"before":expected_before,"after":expected_after,"observed":before})
    );
    assert_eq!(classification(&item, &before).unwrap(), "before");
    let mut fresh = before.clone();
    for (path, current) in [("/tenant/data/usage", 2), ("/usage/data", 3)] {
        let usage = fresh.pointer_mut(path).unwrap();
        usage["calculated_at"] = json!(format!("2026-01-01T00:00:0{current}Z"));
        usage["request_window"]["current"] = json!(current);
        usage["request_window"]["percentage_basis_points"] = json!(current * 10);
        usage["request_window"]["remaining_secs"] = json!(60 - current);
    }
    assert_eq!(classification(&item, &fresh).unwrap(), "before");
    fresh["tenant"]["data"]["domain"] = json!("changed.example");
    assert_eq!(classification(&item, &fresh).unwrap(), "mismatch");
    assert_eq!(item["observed"], before);
    assert_eq!(
        classification(&item, &observed(30, 5, 8, 2)).unwrap(),
        "after"
    );
    let mut changed = observed(30, 5, 8, 2);
    changed["tenant"]["data"]["name"] = json!("另一个名称");
    assert_eq!(classification(&item, &changed).unwrap(), "mismatch");
    let unchanged = action(&target, &observed(30, 0, 8, 2)).unwrap();
    assert_eq!(
        classification(&unchanged, &observed(30, 0, 8, 2)).unwrap(),
        "after"
    );
}

#[test]
fn capacity_rejects_shrinking_headroom_role_exhaustion_and_overflow() {
    let target = targets(&identity_plan()).unwrap().remove(1);
    for (label, snapshot) in [
        ("shrinking", observed(31, 5, 8, 2)),
        ("unlimited-users", observed(0, 5, 8, 2)),
        ("headroom", observed(20, 5, 16, 2)),
        ("role-full", observed(20, 2, 8, 2)),
        ("users-overflow", observed(20, 0, u64::MAX, 2)),
        ("roles-overflow", observed(20, u64::MAX, 8, u64::MAX)),
    ] {
        assert!(action(&target, &snapshot).is_err(), "{label}");
    }
    assert!(action(&target, &observed(20, 0, 15, 100)).is_ok());
    let mut desired = target;
    desired["import_headroom"] = json!(60);
    let original = observed(20, 10, 2, 2);
    for maximum in [10, 71] {
        desired["max_users"] = json!(maximum);
        assert!(action(&desired, &original).is_err(), "{maximum}");
    }
    desired["max_users"] = json!(72);
    assert!(action(&desired, &original).is_ok());
    let mut full = original;
    full["usage"]["data"]["roles"]["used"] = json!(10);
    assert!(action(&desired, &full).is_err());
}

#[test]
fn raw_envelopes_and_matching_embedded_usage_are_required() {
    let target = targets(&identity_plan()).unwrap().remove(1);
    let valid = observed(20, 5, 8, 2);
    let item = action(&target, &valid).unwrap();
    assert_eq!(data(&valid["usage"]).unwrap(), &valid["usage"]["data"]);
    for case in [
        "code",
        "usage",
        "wrong-tenant",
        "missing-embedded",
        "limit",
        "boolean-used",
        "null-name",
        "numeric-domain",
        "extra-detail",
        "expiration",
    ] {
        let mut invalid = valid.clone();
        match case {
            "code" => invalid["tenant"]["code"] = json!(403),
            "usage" => invalid["usage"]["data"]["users"]["used"] = json!(9),
            "wrong-tenant" => invalid["usage"]["data"]["tenant_id"] = json!("unknown"),
            "missing-embedded" => invalid["tenant"]["data"]["usage"] = Value::Null,
            "limit" => invalid["usage"]["data"]["roles"]["limit"] = Value::Null,
            "boolean-used" => {
                invalid["usage"]["data"]["roles"]["used"] = json!(true);
                invalid["tenant"]["data"]["usage"]["roles"]["used"] = json!(true);
            }
            "null-name" => invalid["tenant"]["data"]["name"] = Value::Null,
            "numeric-domain" => invalid["tenant"]["data"]["domain"] = json!(123),
            "extra-detail" => invalid["tenant"]["data"]["unexpected"] = json!(true),
            _ => invalid["tenant"]["data"]["expiration_status"] = json!("expired"),
        }
        assert!(action(&target, &invalid).is_err(), "{case}");
        assert!(classification(&item, &invalid).is_err(), "{case}");
    }
    assert_eq!(item["observed"], valid);
}

#[test]
fn authorization_keeps_registered_system_admin_and_required_permissions() {
    let post =
        json!({"source_admin":{"subject_id":"42","tenant_id":"system","username":"private-admin"}});
    let auth = json!({"subject_id":"42","tenant_id":"system","username":"private-admin","is_super_admin":false,"permissions":["tenant:list","tenant:edit","tenant:usage:list"]});
    assert!(authorization(&post, &auth).is_ok());
    for case in [
        "subject",
        "tenant",
        "username",
        "permission",
        "string-super-admin",
    ] {
        let mut invalid = auth.clone();
        match case {
            "subject" => invalid["subject_id"] = json!("43"),
            "tenant" => invalid["tenant_id"] = json!("tenant_1"),
            "username" => invalid["username"] = json!("other-private-admin"),
            _ => {
                invalid["permissions"] = json!(["tenant:list"]);
                if case == "string-super-admin" {
                    invalid["is_super_admin"] = json!("true");
                }
            }
        }
        let error = authorization(&post, &invalid).unwrap_err().to_string();
        assert!(!error.contains("private-admin"));
    }
    let mut wildcard = auth;
    wildcard["permissions"] = json!(["*"]);
    assert!(authorization(&post, &wildcard).is_ok());
    wildcard["is_super_admin"] = json!(true);
    wildcard["permissions"] = json!([]);
    assert!(authorization(&post, &wildcard).is_ok());
    wildcard["permissions"] = Value::Null;
    assert!(authorization(&post, &wildcard).is_err());
}
