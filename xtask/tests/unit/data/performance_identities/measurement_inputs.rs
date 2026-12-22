use super::*;

// 仅 internal 入口绑定真实 xtask，沿用生产路径创建、写入并复核受限文件。
impl super::super::test_fixture::Fixture {
    pub(crate) fn observation_directory(path: &Path) -> Result<()> {
        capture::create_directory(path)
    }

    pub(crate) fn observation_file(root: &Path, path: &Path, value: &Value) -> Result<Document> {
        private_file(root, path, value)
    }

    pub(crate) fn verify_observation_file(path: &Path) -> Result<()> {
        capture::private(path)
    }
}

#[test]
fn existing_output_is_rejected_before_private_file_operations() -> Result<()> {
    use super::super::test_fixture::Fixture;

    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let directory = root.join(".local-tests");
    std::fs::create_dir(&directory)?;
    let path = directory.join("environment.json");
    let original = b"previous local contents";
    std::fs::write(&path, original)?;

    assert!(Fixture::observation_directory(&directory).is_err());
    assert!(Fixture::observation_file(root, &path, &json!({})).is_err());
    assert!(Fixture::verify_observation_file(&directory.join("absent.json")).is_err());
    assert_eq!(std::fs::read(&path)?, original);
    Ok(())
}

#[test]
fn first_observation_uses_verified_population_and_original_reserve() -> Result<()> {
    let mut manifest = json!({"databases":[{"key":"shared-control","kind":"combined","tables":[{"table":"sys_user","rows":11}]}]});
    let quota = source::limits(&manifest, 350)?;
    assert_eq!(
        quota,
        json!({"system_max_users":101,"tenant_max_users":361,"import_headroom_per_tenant":350})
    );
    manifest["databases"][0]["tables"][0]["rows"] = json!(137);
    let quota = source::limits(&manifest, 455)?;
    assert_eq!(quota["system_max_users"], 137);
    assert_eq!(quota["tenant_max_users"], 592);
    for reserve in [0, u64::MAX, i32::MAX as u64] {
        assert!(source::limits(&manifest, reserve).is_err());
    }
    for invalid in [json!(10), json!(-1), Value::Null, json!("137")] {
        manifest["databases"][0]["tables"][0]["rows"] = invalid;
        assert!(source::limits(&manifest, 455).is_err());
    }
    let row = json!({"table":"sys_user","rows":130});
    manifest["databases"][0]["tables"] = json!([row, row]);
    assert!(source::limits(&manifest, 455).is_err());
    manifest["databases"][0]["tables"] = json!([]);
    assert!(source::limits(&manifest, 455).is_err());
    Ok(())
}

#[test]
fn placement_requires_all_and_only_the_original_tenants_in_slot_order() -> Result<()> {
    let mut actors = vec![json!({"tenant_id":"system"})];
    actors.extend((1..=10).map(|i| json!({"tenant_id":format!("tenant-{i}")})));
    let mut targets = vec![json!("shared"); 10];
    targets[9] = json!("dedicated-a");
    let mut manifest = json!({"databases":[
        {"key":"shared-control","shared":true,"placements":[actors[0]]},
        {"key":"shared","shared":true,"placements":actors[1..10]},
        {"key":"dedicated-a","shared":false,"placements":[actors[10]]},
        {"key":"dedicated-b","shared":false,"placements":[]}
    ]});
    let modes = source::placements(&manifest, &actors, &targets)?;
    assert_eq!(modes.len(), 2);
    assert!(modes["shared"]);
    assert!(!modes["dedicated-a"]);
    targets.swap(0, 9);
    assert!(source::placements(&manifest, &actors, &targets).is_err());
    targets.swap(0, 9);
    for invalid in [actors[10].clone(), json!({"tenant_id":"foreign"})] {
        manifest["databases"][3]["placements"] = json!([invalid]);
        assert!(source::placements(&manifest, &actors, &targets).is_err());
    }
    manifest["databases"][3]["placements"] = json!([]);
    manifest["databases"][0]["placements"] = json!([]);
    assert!(source::placements(&manifest, &actors, &targets).is_err());
    Ok(())
}

#[test]
fn request_excludes_inline_credentials_and_self_declared_capacity() -> Result<()> {
    let binding = json!({"path":std::env::temp_dir().join("fixture.json"),"bytes":10,"sha256":"a".repeat(64)});
    let mut request = json!({"format_version":1,"plan_id":"fixture","restore_receipt":binding,"dataset":binding,
        "reserve_plan":binding,"original_root":std::env::temp_dir(),"output":std::env::temp_dir(),
        "environment_document":{"path":binding["path"],"sha256":binding["sha256"]},
        "pacing":{"request_interval_ms":10,"operation_intervals_ms":{},"sample_prepare_wait_ms":100}});
    decode(&request)?;
    for key in [
        "system_admin",
        "passwords",
        "database",
        "quota",
        "scope_id",
        "apply",
    ] {
        let mut tampered = request.clone();
        tampered[key] = json!({});
        assert!(decode(&tampered).is_err());
    }
    let mut v2 = request.clone();
    v2["format_version"] = json!(2);
    assert!(decode(&v2).is_err());
    let root = std::env::temp_dir();
    v2["import_workload"] = json!({"root":root,"template":{
        "path":root.join(".local-tests/template.json"),"bytes":100,"sha256":"b".repeat(64)}});
    decode(&v2)?;
    for key in ["cycles", "runs", "warmups", "registered_floor", "headroom"] {
        let mut forged = v2.clone();
        forged["import_workload"][key] = json!(1);
        assert!(decode(&forged).is_err());
    }
    let mut wrong_root = v2.clone();
    wrong_root["import_workload"]["root"] = json!(root.join("other"));
    assert!(decode(&wrong_root).is_err());
    v2["format_version"] = json!(1);
    assert!(decode(&v2).is_err());
    request["dataset"]["bytes"] = json!(0);
    assert!(decode(&request).is_err());
    Ok(())
}
