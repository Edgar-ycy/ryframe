use super::*;
use serde_json::json;
use std::fs;

#[test]
fn dual_restore_needs_the_exact_reconciled_receipt_verified_seal_and_owner() {
    let child = Path::new("service-run/candidate-source-export/dual-successor");
    let evidence = json!({
        "manifest":{"kind":"candidate-dual-service-successor","scope_id":"services-fixture-seed-v1p14r4","service_manifest":{"sha256":"original"}},
        "service":{"sha256":"original"},
        "verified":{"path":child.join("verified.json"),"sha256":VERIFIED},
        "receipt":{"path":child.join("reconciled.json"),"sha256":RECONCILED},
        "result":{"manifest":{"path":child.join("manifest.json"),"sha256":MANIFEST},
            "reconciliation":{"path":child.join("reconcile-intent.json")}}
    });
    let verify = |v: &Value| {
        require_seals(
            child,
            &v["manifest"],
            &v["service"],
            &v["verified"],
            &v["receipt"],
            &v["result"],
        )
    };
    verify(&evidence).unwrap();
    for field in [
        "/manifest/scope_id",
        "/manifest/service_manifest/sha256",
        "/result/manifest/sha256",
        "/result/manifest/path",
        "/receipt/path",
        "/verified/path",
        "/result/reconciliation/path",
        "/receipt/sha256",
        "/verified/sha256",
    ] {
        let mut changed = evidence.clone();
        *changed.pointer_mut(field).unwrap() = json!("other");
        assert!(verify(&changed).is_err(), "{field}");
    }
    assert!(check_locks(Path::new("service-run"), &None, &evidence["service"]).is_err());
}

#[test]
fn dual_restore_rejects_fallback_or_config_drift_without_using_empty_images() {
    let original = json!({"redis":{"platform":"windows","run_id":"original","port":1234,"configuration":"registered","pid":10,"started":"11"},
        "rustfs":{"identity":{"executable":"server","pid":30,"started":"31"},"sha256":"original"}});
    let current = json!({"redis":{"platform":"windows","run_id":"live","port":1234,"configuration":"registered","pid":20,"started":"21"},
        "rustfs":{"identity":{"executable":"server","pid":40,"started":"41"},"sha256":"original"}});
    let verify = |v: &Value| require_generation(&original, &v["rustfs"], &v["redis"]);
    verify(&current).unwrap();
    for role in ["rustfs", "redis"] {
        let mut changed = current.clone();
        changed[role] = original[role].clone();
        assert!(verify(&changed).is_err());
    }
    for field in [
        "/redis/configuration",
        "/redis/port",
        "/redis/platform",
        "/rustfs/identity/executable",
        "/rustfs/sha256",
    ] {
        let mut changed = current.clone();
        *changed.pointer_mut(field).unwrap() = json!("drift");
        assert!(verify(&changed).is_err(), "{field}");
    }
}

#[test]
fn dual_restore_boundaries_detect_same_length_replacement_and_late_terminal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let receipt = dir.path().join("reconciled.json");
    let log = dir.path().join("redis.stdout.log");
    fs::write(&receipt, "ab")?;
    fs::write(&log, "log")?;
    let mut paths = BTreeSet::new();
    let boundary = Boundary::open(dir.path().to_owned(), &mut paths)?;
    let held = Inputs::open(paths)?;
    fs::write(&log, "append")?;
    held.check_identities()?;
    boundary.check()?;
    assert!(fs::write(&receipt, "cd").is_err());
    fs::write(dir.path().join("exited.json"), "{}")?;
    assert!(boundary.check().is_err());
    let error = combine::<()>(Err("command".into()), Err("recheck".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("command") && error.contains("recheck"));
    Ok(())
}
