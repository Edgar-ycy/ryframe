use super::*;

#[test]
fn history_is_exclusive_to_the_exact_r4next_request_and_original_storage() {
    let mut descriptor = json!({"sha256":REQUEST});
    let old = json!({"format_version":1,"kind":"devex-clone-fresh-target","side":"candidate",
        "target":{"scope_id":"fixture-candidate-v1p14r4"},"storage":{"redis":{"pid":4758}}});
    let request = json!({"format_version":2,"kind":"devex-clone-fresh-target-successor","side":"candidate",
        "target":{"scope_id":"fixture-candidate-v1p14r4next"},"storage":old["storage"]});
    require_scope(&descriptor, &request, &old).unwrap();
    assert!(require_scope(&descriptor, &old, &request).is_err());
    for (path, value) in [
        ("/side", json!("seed")),
        ("/target/scope_id", old["target"]["scope_id"].clone()),
        ("/target/scope_id", json!("fixture-candidate-other")),
        ("/storage/redis/pid", json!(4759)),
    ] {
        let mut changed = request.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(
            require_scope(&descriptor, &changed, &old).is_err(),
            "{path}"
        );
    }
    descriptor["sha256"] = json!("a".repeat(64));
    assert!(require_scope(&descriptor, &request, &old).is_err());
}

#[test]
fn a_single_passed_attempt_requires_the_separate_seal_for_that_terminal_and_result() {
    let receipt = json!({"path":"results/0001.json","bytes":26,"sha256":"1".repeat(64)});
    let entry = json!({"number":1,"stage":"storage-target","mode":"dual-successor","status":"passed",
        "finished_at":"2026-12-16T12:00:00Z","error_type":null,"result":receipt});
    let ledger = json!({"attempts":[entry]});
    assert_eq!(successful(&ledger).unwrap(), &entry);
    assert!(successful(&json!({"attempts":[entry,entry]})).is_err());
    for (key, value) in [
        ("status", json!("running")),
        ("status", json!("failed")),
        ("number", json!(2)),
        ("mode", json!("restart")),
        ("finished_at", Value::Null),
        ("error_type", json!("ControllerInterrupted")),
        ("result", Value::Null),
    ] {
        let mut changed = ledger.clone();
        changed["attempts"][0][key] = value;
        assert!(successful(&changed).is_err(), "{key}");
    }
    let terminal = json!({"kind":"candidate-dual-service-terminal","files":[1,2]});
    let seal = json!({"format_version":1,"kind":"candidate-dual-verified",
        "receipt":receipt,"terminal_sha256":digest::plan_hash(&terminal).unwrap(),"remote_writes":0});
    require_seal(&seal, &terminal, &receipt).unwrap();
    assert!(require_seal(&Value::Null, &terminal, &receipt).is_err());
    assert!(require_seal(&seal, &json!({"files":[2,1]}), &receipt).is_err());
    let mut other = receipt.clone();
    other["path"] = json!("results/0002.json");
    assert!(require_seal(&seal, &terminal, &other).is_err());
    for key in ["remote_writes", "unexpected"] {
        let mut changed = seal.clone();
        changed[key] = json!(1);
        assert!(require_seal(&changed, &terminal, &receipt).is_err());
    }
}

#[test]
fn result_rejects_cross_controller_or_cross_manifest_storage() {
    let manifest = json!({"sha256":"manifest"});
    let controller = json!({"sha256":"controller"});
    let value = json!({"format_version":1,"kind":"candidate-dual-service-started",
        "manifest":manifest,"controller":controller,
        "rustfs":{"kind":"candidate-dual-rustfs-started","manifest":manifest,
            "controller":controller,"storage":{},"ready":{}},
        "redis":{},"remote_writes":0});
    require_result(&value, &manifest, &controller, None).unwrap();
    let intent = json!({"path":"reconcile-intent.json","bytes":120,"sha256":"9".repeat(64)});
    let mut reconciled = value.clone();
    reconciled["reconciliation"] = intent.clone();
    require_result(&reconciled, &manifest, &controller, Some(&intent)).unwrap();
    assert!(require_result(&reconciled, &manifest, &controller, None).is_err());
    assert!(require_result(&value, &manifest, &controller, Some(&intent)).is_err());
    let mut changed = reconciled.clone();
    changed["reconciliation"]["path"] = json!("reconcile-intent-copy.json");
    assert!(require_result(&changed, &manifest, &controller, Some(&intent)).is_err());
    changed = reconciled.clone();
    changed["controller"] = json!({"sha256":"another"});
    assert!(require_result(&changed, &manifest, &controller, Some(&intent)).is_err());
    for path in [
        "/manifest",
        "/controller",
        "/rustfs/manifest",
        "/rustfs/controller",
        "/rustfs/ready",
        "/redis",
        "/remote_writes",
    ] {
        let mut other = value.clone();
        *other.pointer_mut(path).unwrap() = Value::Null;
        assert!(
            require_result(&other, &manifest, &controller, None).is_err(),
            "{path}"
        );
    }
}

#[test]
fn no_seal_no_consumption_and_conflicting_termination_is_never_repaired() {
    let root = tempfile::tempdir().unwrap();
    let child = root.path();
    for name in ["results", "rustfs", "redis"] {
        std::fs::create_dir(child.join(name)).unwrap();
    }
    for name in [
        "manifest.json",
        "state.json",
        "controller-0001.json",
        "terminal.json",
        "results/0001.json",
        "rustfs/rustfs-tree.json",
        "redis/runtime.json",
    ] {
        std::fs::write(child.join(name), b"{}").unwrap();
    }
    assert!(members(child, Publication::Started).is_err());
    assert!(!child.join("verified.json").exists());
    std::fs::write(child.join("verified.json"), b"{}").unwrap();
    members(child, Publication::Started).unwrap();
    for name in [
        "verified.json.pending",
        "failure-0001.json",
        "results/0002.json",
        "rustfs/rustfs-tree-ab-control.json",
        "rustfs/rustfs-members-ab-stopped.json",
        "rustfs/actor-failed.json",
        "redis/.failed.json.pending",
        "redis/exited.json",
    ] {
        let path = child.join(name);
        std::fs::write(&path, b"{}").unwrap();
        assert!(members(child, Publication::Started).is_err(), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::create_dir(child.join("run.lock")).unwrap();
    assert!(members(child, Publication::Started).is_err());
    assert!(child.join("run.lock").is_dir());
}

#[test]
fn reconciliation_keeps_only_the_pinned_failed_stage_without_a_result() {
    let entry = json!({"number":1,"stage":"storage-target","mode":"dual-successor","status":"failed",
        "finished_at":"2026-12-16T12:00:00Z","error_type":"StartupError","result":null});
    let ledger = json!({"attempts":[entry]});
    let pins = [FAILED_STATE, FAILURE, READY].map(|sha| json!({"sha256":sha}));
    let check = |value: &Value, bindings: &[Value; 3]| {
        retained_failure(value, &bindings[0], &bindings[1], &bindings[2]).is_ok()
    };
    assert!(check(&ledger, &pins));
    assert!(successful(&ledger).is_err());
    assert!(!check(&json!({"attempts":[entry,entry]}), &pins));
    for index in 0..3 {
        let mut changed = pins.clone();
        changed[index]["sha256"] = json!("f".repeat(64));
        assert!(!check(&ledger, &changed));
    }
    for (key, value) in [
        ("status", json!("passed")),
        ("status", json!("running")),
        ("result", json!({"path":"results/0001.json"})),
        ("error_type", Value::Null),
        ("finished_at", Value::Null),
        ("mode", json!("restart")),
    ] {
        let mut changed = ledger.clone();
        changed["attempts"][0][key] = value;
        assert!(!check(&changed, &pins), "{key}");
    }
}

#[test]
fn reconciled_publication_requires_both_seals_and_empty_original_results() {
    let root = tempfile::tempdir().unwrap();
    let child = root.path();
    for name in ["results", "rustfs", "redis"] {
        std::fs::create_dir(child.join(name)).unwrap();
    }
    for name in [
        "manifest.json",
        "state.json",
        "controller-0001.json",
        "terminal.json",
        "rustfs/rustfs-tree.json",
        "redis/runtime.json",
        "failure-0001.json",
        "reconcile-intent.json",
        "reconciled.json",
        "verified.json",
    ] {
        std::fs::write(child.join(name), b"{}").unwrap();
    }
    let reconciled = Publication::Reconciled;
    assert!(members(child, Publication::Started).is_err());
    members(child, reconciled).unwrap();
    let receipt = reconciled.receipt(child).unwrap();
    assert_eq!(
        receipt,
        common::binding(&child.join("reconciled.json")).unwrap()
    );
    let terminal = json!({"kind":"candidate-dual-service-terminal"});
    let mut seal = json!({"format_version":1,"kind":"candidate-dual-verified",
        "receipt":receipt,"terminal_sha256":digest::plan_hash(&terminal).unwrap(),"remote_writes":0});
    require_seal(&seal, &terminal, &receipt).unwrap();
    seal["receipt"]["path"] = json!("results/0001.json");
    assert!(require_seal(&seal, &terminal, &receipt).is_err());
    for name in [
        "failure-0001.json",
        "reconcile-intent.json",
        "reconciled.json",
        "verified.json",
    ] {
        let file = child.join(name);
        std::fs::remove_file(&file).unwrap();
        assert!(members(child, reconciled).is_err(), "{name}");
        assert!(!file.exists());
        std::fs::write(file, b"{}").unwrap();
    }
    for name in [
        "results/0001.json",
        "results/pending",
        "reconciled.json.pending",
        "controller-0002.json",
        "redis/failed.json",
    ] {
        let file = child.join(name);
        std::fs::write(&file, b"{}").unwrap();
        assert!(members(child, reconciled).is_err(), "{name}");
        std::fs::remove_file(file).unwrap();
    }
    members(child, reconciled).unwrap();
}
