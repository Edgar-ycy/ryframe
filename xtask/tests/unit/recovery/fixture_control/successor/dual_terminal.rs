use super::*;

#[test]
fn dual_terminal_rejects_conflicting_shutdown_records() {
    for conflict in [
        "actor-cancel.json",
        "cancel.json",
        "rustfs-tree-op-control.json",
        "rustfs-tree-op-result.json",
    ] {
        assert!(conflicts_with_terminal(conflict));
    }
    for recorded in [
        "rustfs-tree.json",
        "rustfs-members-op-stopped.json",
        "exited.json",
        "failed.json",
    ] {
        assert!(!conflicts_with_terminal(recorded));
    }
}

#[test]
fn dual_terminal_limits_the_request_to_the_original_direct_candidate() -> Result<()> {
    let request = json!({"format_version":1,"kind":"devex-clone-fresh-target",
        "side":"candidate","target":{"scope_id":"fixture-candidate-v1p14r4"},
        "candidate_relationship":{"path":"original"}});
    require_original(&request)?;
    for (field, replacement) in [
        ("format_version", json!(2)),
        ("kind", json!("devex-clone-fresh-target-successor")),
        (
            "target",
            json!({"scope_id":"fixture-candidate-v1p14r4next"}),
        ),
        ("side", json!("base")),
        ("candidate_relationship", Value::Null),
        ("successor_runtime", Value::Null),
    ] {
        let mut altered = request.clone();
        altered[field] = replacement;
        assert!(require_original(&altered).is_err(), "{field}");
    }
    Ok(())
}

#[test]
fn dual_terminal_requires_both_redis_receipts_for_the_same_failed_job() -> Result<()> {
    let runtime =
        json!({"process_receipt":{"sha256":"a"},"launch":{"sha256":"b"},"supervisor":{"pid":52}});
    let exit = json!({"process":runtime["process_receipt"],"returncode":1,"job_empty":true});
    let failure = json!({"launch":runtime["launch"],"supervisor":runtime["supervisor"],"spawn_attempted":true,"cleanup_completed":true});
    require_cache_exit(&runtime, &exit, &failure)?;
    assert!(require_cache_exit(&runtime, &Value::Null, &failure).is_err());
    assert!(require_cache_exit(&runtime, &exit, &Value::Null).is_err());
    for (field, replacement) in [
        ("process", json!({"sha256":"c"})),
        ("job_empty", json!(false)),
        ("returncode", json!(0)),
    ] {
        let mut altered = exit.clone();
        altered[field] = replacement;
        assert!(
            require_cache_exit(&runtime, &altered, &failure).is_err(),
            "{field}"
        );
    }
    for (field, replacement) in [
        ("launch", json!({"sha256":"c"})),
        ("supervisor", json!({"pid":22})),
        ("cleanup_completed", json!(false)),
        ("spawn_attempted", json!(false)),
    ] {
        let mut altered = failure.clone();
        altered[field] = replacement;
        assert!(
            require_cache_exit(&runtime, &exit, &altered).is_err(),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn dual_terminal_requires_original_closed_monitor_and_distinct_members() -> Result<()> {
    let identity = |pid| json!({"pid":pid, "started":"12345","executable":crate::workspace::root_dir().join("sample.exe")});
    let tree = json!({"operation_id":"a".repeat(32),"supervisor":identity(20),"process":identity(21),"monitor":identity(22)});
    let stopped = json!({"operation_id":tree["operation_id"],"status":"stopped","error_type":null,
        "members":[identity(20),identity(21),identity(23)]});
    let failure = json!({"operation_id":tree["operation_id"],"stage":"supervision","outcome":"closed","error_type":"SupervisionFailed"});
    let diagnostic = json!({"operation_id":tree["operation_id"],"format_version":1,"observation":{"category":"unknown"},"cleanup":null});
    require_storage_exit(&tree, &stopped, &failure, &diagnostic)?;
    for (field, replacement) in [
        ("status", json!("failed")),
        ("error_type", json!("MemberCleanupFailed")),
        ("operation_id", json!("b".repeat(32))),
        ("members", json!([identity(20)])),
        ("members", json!([identity(21)])),
        ("members", json!([identity(20), identity(21), identity(22)])),
        ("members", json!([identity(20), identity(21), identity(21)])),
    ] {
        let mut changed = stopped.clone();
        changed[field] = replacement;
        assert!(
            require_storage_exit(&tree, &changed, &failure, &diagnostic).is_err(),
            "{field}"
        );
    }
    for (field, replacement) in [
        ("outcome", json!("unknown")),
        ("stage", json!("spawn")),
        ("error_type", json!("MemberCleanupFailed")),
        ("operation_id", json!("b".repeat(32))),
    ] {
        let mut changed = failure.clone();
        changed[field] = replacement;
        assert!(
            require_storage_exit(&tree, &stopped, &changed, &diagnostic).is_err(),
            "{field}"
        );
    }
    let mut altered = diagnostic.clone();
    altered["cleanup"] = json!({"category":"unknown"});
    assert!(require_storage_exit(&tree, &stopped, &failure, &altered).is_err());
    Ok(())
}

#[test]
fn dual_terminal_pid_reuse_requires_the_exact_closed_export_receipt() -> Result<()> {
    let root = crate::workspace::root_dir();
    let id = |pid| json!({"pid":pid,"started":"921","executable":root.join("test.exe")});
    let tree = json!({"operation_id":"1".repeat(32),"scope_id":"services-fixture-seed-v1p14r4",
        "role":"rustfs","runtime_directory":root,"supervisor":id(7),"process":id(8),"monitor":id(9)});
    let stopped = json!({"format_version":1,"role":"rustfs","directory":root,
        "operation_id":tree["operation_id"],"scope_id":tree["scope_id"],"status":"stopped",
        "error_type":null,"supervisor":id(7),"monitor":id(9),"members":[id(7),id(8),id(10)]});
    let closed = json!({"operation_id":tree["operation_id"],"stage":"supervision",
        "outcome":"closed","error_type":"SupervisionFailed"});
    let binding =
        json!({"sha256":"f9d6bc9d528dbb02160e38afed7bbc27f80dc0ab752d37aebe8754da029e9f07"});
    let verify = readonly::RetiredMembers::require_closed;
    verify(&tree, &binding, &stopped, &closed)?;
    assert!(verify(&tree, &json!({"sha256":"a".repeat(64)}), &stopped, &closed).is_err());
    for (key, value) in [
        ("scope_id", "services-fixture-seed-v1p14r4next"),
        ("role", "worker"),
    ] {
        let mut other = tree.clone();
        let mut receipt = stopped.clone();
        other[key] = json!(value);
        receipt[key] = json!(value);
        assert!(
            verify(&other, &binding, &receipt, &closed).is_err(),
            "{key}"
        );
    }
    for (key, value) in [
        ("outcome", json!("unknown")),
        ("stage", json!("spawn")),
        ("operation_id", json!("2".repeat(32))),
        ("extra", Value::Null),
    ] {
        let mut changed = closed.clone();
        changed[key] = value;
        assert!(
            verify(&tree, &binding, &stopped, &changed).is_err(),
            "{key}"
        );
    }
    for (key, value) in [
        ("status", json!("failed")),
        ("members", json!([id(7), id(10)])),
        ("monitor", id(12)),
        ("error_type", json!("MemberCleanupFailed")),
        ("extra", Value::Null),
    ] {
        let mut receipt = stopped.clone();
        receipt[key] = value;
        assert!(verify(&tree, &binding, &receipt, &closed).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn dual_terminal_rejects_changed_run_workspace_and_storage_descriptors() -> Result<()> {
    let root = crate::workspace::root_dir();
    let file = root.join("original/registration.json");
    let run = root.join("services/service-run");
    let registration = json!({"target_directory":root.join("original/target"),"storage_run":{
        "path":run, "manifest":{"path":run.join("manifest.json")},"state":{"path":run.join("state.json")}}});
    require_paths(&file, &run, &registration)?;
    assert!(require_paths(&root.join("copy/registration.json"), &run, &registration).is_err());
    assert!(require_paths(&file, &root.join("copy/service-run"), &registration).is_err());
    for key in ["manifest", "state"] {
        let mut altered = registration.clone();
        altered["storage_run"][key]["path"] = json!(run.join("copy.json"));
        assert!(require_paths(&file, &run, &altered).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn dual_terminal_summary_excludes_local_paths_processes_and_private_values() -> Result<()> {
    let registration = json!({"path":"private","sha256":"a".repeat(64)});
    let mut proof = json!({"source_export":{"sha256":"b".repeat(64),"path":"private"},
        "rustfs":{"members":3,"process":{"pid":789}}, "files":["private","shielded"]});
    let value = summary(&registration, &proof)?;
    assert_eq!(
        value,
        json!({"status":"candidate_dual_terminal_verified",
        "registration_sha256":"a".repeat(64),"source_export_sha256":"b".repeat(64),
        "evidence_sha256":digest::plan_hash(&proof)?,"rustfs_members":3,"files":2,
        "remote_writes":0,"restart_authorized":false})
    );
    proof["files"][0] = json!("different");
    assert_ne!(
        summary(&registration, &proof)?["evidence_sha256"],
        value["evidence_sha256"]
    );
    proof["rustfs"]["members"] = Value::Null;
    assert!(summary(&registration, &proof).is_err());
    Ok(())
}
