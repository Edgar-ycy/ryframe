use super::*;

#[test]
fn reboot_service_path_matches_native_receipt_bytes_for_both_ledger_roots() {
    let base = Path::new(r"D:\project\rf31");
    for case in ["b1dx16", "r4b"] {
        let expected = base
            .join(".local-tests")
            .join("g4b")
            .join("backend")
            .join(".local-tests")
            .join("p4")
            .join("backend")
            .join(".local-tests")
            .join("reference-fixture")
            .join(case)
            .join("service-run");
        assert_eq!(json!(service_path(base, case)), json!(expected));
    }
}

#[test]
fn copy_controller_identity_includes_start_time_image_and_pid() -> Result<()> {
    let controller =
        json!({"pid":36504,"started":"134419816979108253","executable":"original.exe"});
    same_owner(&controller, &controller)?;
    for (name, value) in [
        ("pid", json!(36505)),
        ("started", json!("134419816979108254")),
        ("executable", json!("other.exe")),
        ("executable", Value::Null),
    ] {
        let mut other = controller.clone();
        other[name] = value;
        assert!(same_owner(&controller, &other).is_err());
    }
    Ok(())
}

#[test]
fn work_lock_observation_rejects_newer_or_nonempty_directory_and_preserves_it() -> Result<()> {
    let private = tempfile::tempdir()?;
    let lock = private.path().join(".reference-lock");
    fs::create_dir(&lock)?;
    let created = fs::symlink_metadata(&lock)?.creation_time();
    let earlier = reference_id(&lock, created)?;
    assert_eq!(reference_id(&lock, created)?, earlier);
    assert!(reference_id(&lock, created + 1).is_err());
    fs::write(lock.join("unknown"), b"keep")?;
    assert!(reference_id(&lock, created).is_err());
    assert!(absent(&lock).is_err());
    assert_eq!(fs::read(lock.join("unknown"))?, b"keep");
    Ok(())
}

#[test]
fn interruption_is_not_a_general_lock_removal_command() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("registration.json");
    fs::write(&input, b"{}")?;
    let output = temp.path().join(RESULT);
    assert!(run(temp.path(), &input, None).is_err());
    assert!(run(temp.path(), &input, Some(&output)).is_err());
    let expected = temp
        .path()
        .join(".local-tests/p16r4/restore-work-r2-a.continuation/registration.json");
    assert!(run(temp.path(), &expected, Some(&output)).is_err());
    assert_eq!(fs::read_dir(temp.path())?.count(), 1);
    assert!(!output.try_exists()?);
    Ok(())
}
