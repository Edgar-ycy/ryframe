use super::*;

#[test]
fn measurement_inventory_requires_full_physical_images_for_all_four_databases() -> Result<()> {
    let mut expected = json!({});
    for name in ["control", "shared", "tenant_a", "tenant_b"] {
        expected[name] = json!({
            "resource":{"database":name,"server_uuid":"db1","scope_id":"measurement"},
            "schema_sha256":"schema","tables":{"post":{"rows":16,"sha256":"rows"}},
            "retained":{"ledger":"original"}
        });
    }
    require_databases(&expected, &expected)?;
    for name in ["control", "shared", "tenant_a", "tenant_b"] {
        for field in [
            "/resource/server_uuid",
            "/resource/database",
            "/resource/scope_id",
            "/schema_sha256",
            "/tables/post/rows",
            "/tables/post/sha256",
            "/retained/ledger",
        ] {
            let mut changed = expected.clone();
            *changed[name].pointer_mut(field).unwrap() = json!("drift");
            assert!(require_databases(&changed, &expected).is_err());
        }
        let mut missing = expected.clone();
        missing.as_object_mut().unwrap().remove(name);
        assert!(require_databases(&missing, &expected).is_err());
        assert!(require_databases(&missing, &missing).is_err());
    }
    let mut extra = expected.clone();
    extra["foreign"] = json!({});
    assert!(require_databases(&extra, &expected).is_err());
    assert!(require_databases(&extra, &extra).is_err());
    Ok(())
}

#[test]
fn measurement_inventory_rejects_report_authority_drift_and_other_copy_prefixes() -> Result<()> {
    let plan = json!({"target_side":"candidate"});
    let bindings = json!({"target_plan":"target","runtime_registration":"registration",
        "begin_receipt":"begin","record":"record","backup_receipt":"backup","target_side":"candidate"});
    let mut failed = bindings.clone();
    failed["resource_images"] = json!({"before":"before"});
    failed["plan_sha256"] = json!(document::hash(&plan)?);
    failed["command"] = json!("restore");
    failed["status"] = json!("failed");
    let request = json!({"kind":"observe-interrupted-copy","format_version":1,
        "target_plan":"target","runtime_registration":"registration","failed":"failure",
        "controller":"retired"});
    let report = json!({"kind":"interrupted-copy-observation","format_version":1,
        "controller":"retired","original_pid_absent":true,"remote_writes":0,
        "automatic_retry_permitted":false,"authoritative_exit":false,"structured_exit_receipt":false,
        "successor_authorized":false,"copy_complete":false,"measurement_qualified":false,"restore_qualified":false,
        "observation":{"bindings":bindings,"failed":"failure","before":"before",
            "writes":{"databases":4,"objects":39,"created_unverified":38,"needs_reconciliation":1,"without_intent":217},
            "observed":{"state":{"present":39,"object_39":"present_verified","missing":217,
                "without_intent":217,"original_unresolved":1}}}});
    check_report(&report, &request, &failed, &plan)?;
    for field in [
        "/original_pid_absent",
        "/controller",
        "/remote_writes",
        "/automatic_retry_permitted",
        "/measurement_qualified",
        "/restore_qualified",
        "/successor_authorized",
        "/copy_complete",
        "/observation/failed",
        "/observation/before",
        "/observation/bindings/backup_receipt",
        "/observation/bindings/target_plan",
        "/observation/bindings/runtime_registration",
        "/observation/writes/databases",
        "/observation/writes/objects",
        "/observation/writes/needs_reconciliation",
        "/observation/observed/state/object_39",
        "/observation/observed/state/present",
    ] {
        let mut changed = report.clone();
        *changed.pointer_mut(field).unwrap() = Value::Null;
        assert!(
            check_report(&changed, &request, &failed, &plan).is_err(),
            "{field}"
        );
    }
    assert!(check_report(&report, &request, &failed, &json!({})).is_err());
    Ok(())
}

#[test]
fn measurement_inventory_fails_before_output_when_caller_lost_lock() -> Result<()> {
    let root = tempfile::tempdir()?;
    let output = root.path().join("new-inventory");
    let report = Document {
        path: root.path().join("missing.json"),
        raw: vec![],
        value: Value::Null,
    };
    let error =
        verify_measurement_inventory(root.path(), &report, &output, &|| Err("lost lock".into()))
            .unwrap_err();
    assert_eq!(error.to_string(), "lost lock");
    assert!(!output.try_exists()?);
    Ok(())
}
