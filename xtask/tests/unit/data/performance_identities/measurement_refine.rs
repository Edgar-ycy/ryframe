use super::*;

fn fixture() -> Result<(Value, Value, Value)> {
    let (identity, _) = measurement_quota::tests::fixture();
    let mut environment = identity["environment"].clone();
    environment["scope_id"] = json!("copy");
    environment["runtime"] = json!({"restore_receipt":{"sha256":"a".repeat(64)}});
    environment["pacing"] = json!({"bindings":{"login_budget_state":"fixed"}});
    environment["passwords"] =
        json!({"system":"private-fixture-system","tenant":"private-fixture-tenant"});
    let targets = measurement_quota::targets(&identity)?;
    let rows = targets
        .iter()
        .enumerate()
        .map(|(i, target)| {
            json!({"slot":target["slot"],"tenant":{
        "tenant_id":target["tenant_id"],"users":i+1,"roles":1,"max_roles":10,"status":"enabled",
        "max_users":if i==2 {1300} else {50}}})
        })
        .collect::<Vec<_>>();
    let observations = measurement_plan::project(&targets, &json!(rows))?;
    let live = json!({"format_version":1,"kind":"measurement-quota-sql-observation",
        "status":"observed","remote_writes":0,"api_before_required":true,
        "authority":{"generation":7,"scope_id":"copy","receipts":{"runtime_receipt":environment["runtime"]["restore_receipt"]}},
        "observations":observations});
    Ok((identity, environment, live))
}

#[test]
fn exact_limits_preserve_credentials_budget_and_every_other_input() -> Result<()> {
    let (identity, environment, live) = fixture()?;
    let exact = project(&identity, &environment, &live, &live)?;
    assert_eq!(exact["quota"]["system_max_users"], 101);
    assert_eq!(exact["quota"]["tenant_max_users"]["tenant-02"], 1300);
    assert_eq!(exact["quota"]["tenant_max_users"]["tenant-10"], 981);
    let mut restored = exact.clone();
    restored["quota"] = environment["quota"].clone();
    assert_eq!(restored, environment);
    for pointer in [
        "/passwords/tenant",
        "/pacing/bindings/login_budget_state",
        "/quota/import_headroom_per_tenant",
        "/quota/tenant_max_users/tenant-02",
    ] {
        let mut changed = exact.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(verify_output(&exact, &changed).is_err());
    }
    let mut matching = identity;
    matching["environment"] = exact.clone();
    assert!(project(&matching, &exact, &live, &live).is_err());
    Ok(())
}

#[test]
fn full_observation_comparison_rejects_another_generation_unknown_fields_or_truncation()
-> Result<()> {
    let (identity, environment, live) = fixture()?;
    for pointer in [
        "/authority/generation",
        "/authority/receipts/runtime_receipt/sha256",
        "/observations/5/proposed_max_users",
    ] {
        let mut drift = live.clone();
        *drift.pointer_mut(pointer).unwrap() = json!(99);
        assert!(project(&identity, &environment, &drift, &live).is_err());
    }
    let mut extra = live.clone();
    extra["observations"][0]["ignored"] = json!(false);
    assert!(project(&identity, &environment, &extra, &live).is_err());
    let mut short = live.clone();
    short["observations"].as_array_mut().unwrap().pop();
    assert!(project(&identity, &environment, &short, &live).is_err());
    assert!(project(&identity, &environment, &short, &short).is_err());
    let mut forged = live.clone();
    forged["observations"][5]["proposed_max_users"] = json!(2000);
    assert!(project(&identity, &environment, &forged, &forged).is_err());
    let mut encoded = serde_json::to_vec(&live)?;
    encoded.pop();
    assert!(evidence::parse(&encoded).is_err());
    Ok(())
}

#[test]
fn refinement_output_is_a_new_direct_child_and_request_fields_are_closed() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let local = root.join(".local-tests");
    std::fs::create_dir(&local)?;
    let path = local.join("exact");
    let mut request = json!({"format_version":1,"first_inputs":{},"observation":{},"output":path});
    assert_eq!(output(root, &request)?, path);
    let mut unknown = request.clone();
    unknown["apply"] = json!(true);
    assert!(output(root, &unknown).is_err());
    std::fs::create_dir(&path)?;
    assert!(output(root, &request).is_err());
    request["output"] = json!(path.join("nested"));
    assert!(output(root, &request).is_err());
    Ok(())
}
