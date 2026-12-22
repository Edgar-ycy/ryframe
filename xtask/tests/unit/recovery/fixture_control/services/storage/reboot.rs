use super::*;

#[test]
fn only_the_scoped_non_authorizing_closure_is_accepted() {
    let scope = "services-fixture-seed-v1p14r4";
    let terminal = json!({
        "format_version":1, "kind":"measurement-interruption-lock-closure", "status":"locks_released",
        "remote_writes_reconciled":false,"restart_authorized":false,
        "evidence":{"prefix":{"status":"observed"},"restore":{
            "scope_id":scope,"remote_writes":0,"restart_authorized":false
        }}
    });
    assert_eq!(
        terminal_side(&terminal, scope).unwrap(),
        &terminal["evidence"]["restore"]
    );
    assert!(terminal_side(&terminal, "services-fixture-candidate-v1p16r4").is_err());
    assert!(terminal_side(&terminal, "unrelated").is_err());
    for (field, value) in [
        ("/kind", json!("normal-stop")),
        ("/status", json!("running")),
        ("/restart_authorized", json!(true)),
        ("/remote_writes_reconciled", json!(true)),
        ("/evidence/prefix", Value::Null),
        ("/evidence/restore/restart_authorized", json!(true)),
        (
            "/evidence/restore/scope_id",
            json!("services-fixture-candidate-v1p16r4"),
        ),
        ("/evidence/restore/remote_writes", json!(1)),
    ] {
        let mut changed = terminal.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(terminal_side(&changed, scope).is_err(), "{field}");
    }
}

#[test]
fn old_directories_repeated_attempts_and_rebound_requests_are_rejected() {
    let root = Path::new(r"D:\mock\service-run");
    assert_eq!(parent(&root.join(CHILD)).unwrap(), root);
    for other in [
        "lifecycle-0005",
        "candidate-source-export/dual-successor",
        "reboot-successor-0002",
    ] {
        assert!(parent(&root.join(other)).is_err());
    }
    let sources = json!({"request":"a","redis_request":"b"});
    let entry = json!({"stage":"storage-target","mode":"reboot-successor",
        "number":1,"sources":sources,"status":"running"});
    assert!(check_attempt(&entry, &sources).is_ok());
    for (path, value) in [
        ("/number", json!(2)),
        ("/mode", json!("initial")),
        ("/stage", json!("cache-target")),
        ("/status", json!("unknown")),
        ("/sources/request", json!("b")),
        ("/sources/redis_request", json!("a")),
    ] {
        let mut changed = entry.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(check_attempt(&changed, &sources).is_err(), "{path}");
    }
}

#[test]
fn snapshots_omit_only_signed_empty_logs_and_guard() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let empty = dir.path().join("stderr.log");
    let log = dir.path().join("stdout.log");
    let lock = dir.path().join("run-control.guard");
    let request = dir.path().join("request.json");
    std::fs::write(&empty, b"")?;
    std::fs::write(&log, b"logged")?;
    std::fs::write(&lock, b"")?;
    std::fs::write(&request, b"{}")?;
    let files = vec![empty, log.clone(), lock, request.clone()];
    assert_eq!(actor_files(files.clone())?, [log, request.clone()]);
    std::fs::write(&request, b"")?;
    assert!(actor_files(files.clone()).is_err());
    std::fs::remove_file(request)?;
    assert!(actor_files(files).is_err());
    Ok(())
}
