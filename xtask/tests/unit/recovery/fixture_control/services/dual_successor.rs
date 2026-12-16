use super::*;

fn fixture() -> (Value, Value, Value) {
    let parent =
        json!({"scope_id":SCOPE,"review":{"path":"review"},"bootstrap":{"path":"bootstrap"}});
    let child = json!({"format_version":1,"kind":KIND,"scope_id":SCOPE,
        "review":parent["review"],"bootstrap":parent["bootstrap"],"service_manifest":{"path":"m"},
        "terminal":{"path":"t"},"registration":{"sha256":REGISTRATION},
        "successor_request":{"sha256":REQUEST,"bytes":7571}});
    let attempt = json!({"number":1,"stage":"storage-target","mode":"dual-successor",
        "sources":{"request":{"path":"r"},"review":parent["review"],"bootstrap":parent["bootstrap"],
        "service_manifest":child["service_manifest"],"terminal":child["terminal"],
        "registration":child["registration"],"successor_request":child["successor_request"]}});
    (parent, child, attempt)
}

#[test]
fn dual_successor_rejects_foreign_stages_and_extra_sources() -> Result<()> {
    let (parent, child, attempt) = fixture();
    contract(&child, &parent, &attempt)?;
    for (field, v) in [
        ("number", json!(2)),
        ("mode", json!("export-successor")),
        ("mode", json!("initial")),
        ("stage", json!("cache-target")),
    ] {
        let mut changed = attempt.clone();
        changed[field] = v;
        assert!(contract(&child, &parent, &changed).is_err(), "{field}");
    }
    for field in [
        "review",
        "bootstrap",
        "service_manifest",
        "terminal",
        "registration",
        "successor_request",
        "redis_request",
    ] {
        let mut changed = attempt.clone();
        changed["sources"][field] = json!({"path":"foreign"});
        assert!(contract(&child, &parent, &changed).is_err(), "{field}");
    }
    Ok(())
}

#[test]
fn dual_successor_does_not_accept_self_consistent_foreign_inputs() -> Result<()> {
    let (parent, child, attempt) = fixture();
    for (field, v) in [
        ("registration", json!({"sha256":"0".repeat(64)})),
        ("successor_request", json!({"sha256":REQUEST,"bytes":7570})),
        (
            "successor_request",
            json!({"sha256":"0".repeat(64),"bytes":7571}),
        ),
        ("review", Value::Null),
        ("bootstrap", Value::Null),
    ] {
        let mut other = child.clone();
        let mut stage = attempt.clone();
        other[field] = v.clone();
        stage["sources"][field] = v;
        assert!(contract(&other, &parent, &stage).is_err(), "{field}");
    }
    let mut foreign = child.clone();
    let mut base = parent.clone();
    foreign["scope_id"] = json!("foreign");
    base["scope_id"] = json!("foreign");
    assert!(contract(&foreign, &base, &attempt).is_err());
    foreign = child.clone();
    foreign["permission"] = json!(true);
    assert!(contract(&foreign, &parent, &attempt).is_err());
    Ok(())
}

#[test]
fn dual_successor_requires_both_closed_receipts_and_the_same_export() -> Result<()> {
    let proof = json!({"format_version":1,"kind":"candidate-dual-service-terminal",
        "original_request":{},"service_manifest":{},"source_export":{"sha256":EXPORT},
        "lineage":{},"rustfs":{"stopped":{"sha256":STOPPED}},
        "redis":{"terminal":{"kind":"windows-redis-accepted-failure",
            "windows_closed":{"exit":{"sha256":EXIT},"failure":{"sha256":FAILED}}}},
        "files":[],"remote_writes":0,"restart_authorized":false,"normal_shutdown_proof":null});
    terminal_identity(&proof)?;
    for key in [
        "/source_export/sha256",
        "/rustfs/stopped/sha256",
        "/redis/terminal/windows_closed/exit/sha256",
        "/redis/terminal/windows_closed/failure/sha256",
        "/redis/terminal/kind",
        "/remote_writes",
        "/restart_authorized",
        "/normal_shutdown_proof",
    ] {
        let mut other = proof.clone();
        *other.pointer_mut(key).unwrap() = json!("changed");
        assert!(terminal_identity(&other).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn dual_successor_requires_matching_service_and_child_lock_owners() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let parent = fixture.path().join("service-run");
    let child = parent.join("candidate-source-export/dual-successor");
    fs::create_dir_all(&child)?;
    for directory in [&parent, &child] {
        document::write_new(&directory.join("manifest.json"), &json!({"path":directory}))?;
    }
    for wrong in [
        "rustfs-successor",
        "redis-successor",
        "dual-successor/extra",
    ] {
        assert!(seed(&parent.join("candidate-source-export").join(wrong)).is_err());
    }
    let service_lock = lock::RunLock::claim(&parent)?;
    let child_lock = lock::RunLock::claim(&child)?;
    let (_, owner) = lock::owner_observation(&child)?.unwrap();
    let expected = parent.join("run.lock/owner.json");
    assert_eq!(locked(&child, &owner)?, expected);
    let original = common::binding(&expected)?;
    for (field, value) in [
        (
            "identity",
            json!({"pid":42,"started":"100","executable":fixture.path().join("other.exe")}),
        ),
        ("manifest_sha256", json!("0".repeat(64))),
        ("directory", json!(parent)),
    ] {
        let mut invalid = owner.clone();
        invalid[field] = value;
        assert!(locked(&child, &invalid).is_err(), "{field}");
    }
    child_lock.release()?;
    service_lock.release()?;
    assert!(locked(&child, &owner).is_err());
    assert_eq!(owner_binding(&child, &owner)?, original);
    Ok(())
}
