use super::*;

#[test]
fn approved_measurement_restart_inputs_are_distinct_and_refuse_altered_bytes() {
    let root = tempfile::tempdir().unwrap();
    let local = root.path().join(".local-tests");
    std::fs::create_dir(&local).unwrap();
    let path = local.join("observed.json");
    std::fs::write(&path, b"{}").unwrap();
    let expected = document::read(&path, root.path(), "原件").unwrap().sha256();
    pinned(root.path(), &path, &expected, "原件").unwrap();
    for pin in [PLAN, REPORT, STATE] {
        document::digest(&json!(pin), "登记摘要").unwrap();
        assert!(pinned(root.path(), &path, pin, "原件").is_err());
    }
    assert_ne!(PLAN, REPORT);
    assert_ne!(REPORT, STATE);
    assert_ne!(PLAN, STATE);
    std::fs::write(&path, b"{}\n").unwrap();
    assert!(pinned(root.path(), &path, &expected, "原件").is_err());
}

#[test]
fn measurement_observation_reserves_neither_existing_nor_overlapping_outputs() {
    let root = tempfile::tempdir().unwrap();
    let local = root.path().join(".local-tests");
    std::fs::create_dir(&local).unwrap();
    assert!(
        Outputs::new(
            root.path(),
            &local.join("result.json"),
            &local.join("prior.json")
        )
        .is_err()
    );
    let local = local.join("measurement");
    std::fs::create_dir(&local).unwrap();
    let report = local.join("prior.json");
    let output = local.join("result.json");
    std::fs::write(&report, b"{}").unwrap();
    let paths = Outputs::new(root.path(), &output, &report).unwrap();
    assert!(paths.objects.ends_with("result.json.observations"));
    assert!(paths.mysql.ends_with("result.json.observations.mysql"));
    for directory in [&paths.mysql, &paths.objects] {
        std::fs::create_dir(directory).unwrap();
        assert!(paths.require_new(root.path()).is_err());
        assert!(Outputs::new(root.path(), &directory.join("other.json"), &report).is_err());
        assert!(!output.exists());
        std::fs::remove_dir(directory).unwrap();
    }
    std::fs::write(&output, b"retained").unwrap();
    assert!(paths.require_new(root.path()).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"retained");
}

#[test]
fn measurement_receipt_binds_originals_inventory_and_image_without_authorizing_writes() {
    let observed =
        json!({"target_plan":{"sha256":PLAN},"report":{"sha256":REPORT},"state":{"sha256":STATE}});
    let original =
        json!({"registration":{"sha256":"a".repeat(64)},"target_plan":observed["target_plan"]});
    let image = json!({"binding":observed,"redis":{"owner":null,"sentinel":null,"keys":[]},"remote_writes":0,"files_sha256":"b".repeat(64),
        "inventory":{"remote_writes":0,"files_sha256":"c".repeat(64),"target_plan":observed["target_plan"],"report":observed["report"]}});
    let summary = json!({"binding_sha256":hash(&observed).unwrap(),"image_sha256":hash(&image).unwrap(),
        "inventory_sha256":hash(&image["inventory"]).unwrap(),"files_sha256":image["files_sha256"],
        "inventory_files_sha256":image["inventory"]["files_sha256"],
        "redis_sha256":hash(&image["redis"]).unwrap(),"redis_state":"empty","marker_write_authorized":false,
        "databases":4,"buckets":5,"present":39,"absent":217,"remote_writes":0,
        "restore_qualified":false,"measurement_qualified":false});
    let sealed = receipt(&original, &observed, &summary, &image).unwrap();
    for flag in [
        "successor_authorized",
        "marker_write_authorized",
        "automatic_retry_permitted",
        "copy_complete",
        "restore_qualified",
        "measurement_qualified",
    ] {
        assert_eq!(sealed[flag], false);
    }
    assert_eq!(sealed["remote_writes"], 0);
    for field in [
        "databases",
        "buckets",
        "present",
        "absent",
        "image_sha256",
        "inventory_sha256",
        "redis_sha256",
        "redis_state",
        "marker_write_authorized",
        "remote_writes",
        "restore_qualified",
    ] {
        let mut mismatch = summary.clone();
        mismatch[field] = Value::Null;
        assert!(receipt(&original, &observed, &mismatch, &image).is_err());
    }
    let mut wrong = image.clone();
    wrong["inventory"]["remote_writes"] = json!(1);
    let mut altered = summary.clone();
    altered["image_sha256"] = json!(hash(&wrong).unwrap());
    altered["inventory_sha256"] = json!(hash(&wrong["inventory"]).unwrap());
    assert!(receipt(&original, &observed, &altered, &wrong).is_err());
}
