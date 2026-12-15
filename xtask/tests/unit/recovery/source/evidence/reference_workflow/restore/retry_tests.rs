use super::super::super::super::local::OwnedWork;
use super::*;

#[test]
fn preimage_retry_requires_exact_uninvoked_failure_and_one_successor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let backend = crate::recovery::fixture_control::portable_path(&temp.path().canonicalize()?);
    let local = backend.join(".local-tests");
    fs::create_dir(&local)?;
    let work = local.join("reference");
    let plan = json!({"id":"trial","target_side":"candidate","work_dir":work});
    let claim = OwnedWork::claim(&backend, &plan)?;
    let owner = document::read(&work.join(OWNER), &backend, "归属")?;
    let original = work.join(OLD);
    fs::create_dir(&original)?;
    let failure = receipt::publish(
        &backend,
        &original.join(FAILURE),
        &json!({
            "format_version":1,"kind":"reference-restore-begin-result","status":"preimage_rejected","maintenance_invoked":false
        }),
    )?;
    let log = local.join("p15-restore-begin-r260.log");
    let stdout = local.join("p15-restore-begin-r260.stdout.json");
    fs::write(&log, REJECTION)?;
    fs::write(&stdout, b"")?;
    let mut input = json!({"format_version":1,"kind":"independent-preimage-retry",
        "owner":document::binding(&owner),"failure":document::binding(&failure),
        "log":stream(&log,REJECTION.as_bytes())?,"stdout":stream(&stdout,b"")?});
    for name in SOURCES {
        input[name] = document::binding(&receipt::publish(
            &backend,
            &local.join(format!("{name}.json")),
            &json!({"name":name}),
        )?);
    }
    let ticket = local.join("ticket.json");
    receipt::publish(&backend, &ticket, &input)?;
    let admit = || Admission::before(&backend, &ticket, &original);
    assert!(admit().is_err());
    drop(claim);
    for file in [
        work.join("running.json"),
        original.join("intent.json"),
        original.join("command.json"),
        original.join("result.json"),
        original.join("preimage.json"),
    ] {
        fs::write(&file, b"unknown")?;
        assert!(admit().is_err());
        fs::remove_file(file)?;
    }
    fs::write(&stdout, b"unknown")?;
    assert!(admit().is_err());
    fs::write(&stdout, b"")?;
    fs::write(&log, b"other")?;
    assert!(admit().is_err());
    fs::write(&log, REJECTION)?;
    let mut changed = failure.value.clone();
    changed["maintenance_invoked"] = json!(true);
    fs::write(&failure.path, document::canonical_bytes(&changed)?)?;
    let mut altered = input.clone();
    altered["failure"] = document::binding(&document::read(&failure.path, &backend, "替换件")?);
    fs::write(&ticket, document::canonical_bytes(&altered)?)?;
    assert!(admit().is_err());
    fs::write(&ticket, document::canonical_bytes(&input)?)?;
    fs::write(&failure.path, &failure.raw)?;
    let prior = admit()?;
    for field in SOURCES {
        let mut other = input.clone();
        other[field] = Value::Null;
        assert!(prior.matches(&other).is_err());
    }
    prior.matches(&input)?;
    let lock = OwnedWork::reenter(&backend, &plan, &prior.work)?;
    prior.locked(&work.join("running.json"))?;
    let child = prior.child();
    fs::create_dir(&child)?;
    prior.seal(&backend, &child)?;
    assert_eq!(select(original.clone())?, child);
    let mut intent = json!({"reference_work":prior.work,"bindings":input});
    intent["bindings"]["preimage_retry"] = document::binding(prior.sealed()?);
    drop(lock);
    drop(prior);
    assert!(admit().is_err());
    let restored = Admission::restore(&backend, &child, &intent)?.ok_or("血缘未绑定")?;
    restored.check()?;
    drop(restored);
    intent["bindings"]["backup_receipt"] = Value::Null;
    assert!(Admission::restore(&backend, &child, &intent).is_err());
    failure.assert_unchanged()
}
