use super::*;

#[test]
fn first_export_requires_positive_closure_and_exact_identity() -> Result<()> {
    let binding = |path| json!({"path":path,"bytes":71,"sha256":"a".repeat(64)});
    let intent = binding("launch");
    let snapshot = json!({"stop":binding("stop")});
    let entry = json!({"status":"passed","result":binding("results/0001.json")});
    let stored = json!({
        "kind":IDENTIFICATION,"intent":intent,"source_generation":snapshot["stop"],
        "source_request":binding("request"), "export":binding("export"),
        "summary":{"export_sha256":"a".repeat(64),"logical_inventory_sha256":"b".repeat(64),"generation_sha256":"c".repeat(64)},
        "remote_writes":0,"restore_qualified":false
    });
    let source = published_identity(&entry["result"], &stored)?;
    let accept =
        |value: &Value, attempt: &Value| accepted(&source, value, &intent, &snapshot, attempt);
    accept(&stored, &entry)?;
    for status in ["running", "failed", "cancelled"] {
        let mut drift = entry.clone();
        drift["status"] = json!(status);
        assert!(accept(&stored, &drift).is_err());
    }
    let mut drift = entry.clone();
    drift["result"] = binding("other/result");
    assert!(accept(&stored, &drift).is_err());
    for (key, value) in [
        ("intent", binding("other/launch")),
        ("source_generation", binding("other/stop")),
        ("source_request", binding("other/request")),
        ("export", binding("other/export")),
        ("remote_writes", json!(1)),
        ("restore_qualified", json!(true)),
        ("seal", Value::Null),
        ("continuation", Value::Null),
    ] {
        let mut drift = stored.clone();
        drift[key] = value;
        assert!(accept(&drift, &entry).is_err(), "{key}");
    }
    let mut forged = source;
    forged["identity_sha256"] = json!("f".repeat(64));
    assert!(accepted(&forged, &stored, &intent, &snapshot, &entry).is_err());
    Ok(())
}

#[test]
fn first_export_requires_the_actual_seed_lock_only_for_a_separate_target() -> Result<()> {
    let seed = Path::new("source/service-run");
    let other = Path::new("another/service-run");
    require_locks(true, seed, Some(seed))?;
    require_locks(false, seed, None)?;
    assert!(require_locks(true, seed, Some(other)).is_err());
    assert!(require_locks(true, seed, None).is_err());
    assert!(require_locks(false, seed, Some(seed)).is_err());
    Ok(())
}

#[test]
fn first_export_rejects_a_new_owner_and_keeps_the_initial_error() -> Result<()> {
    use std::fs;

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let file = root.join("receipt.json");
    fs::write(&file, b"{}")?;
    let window = RestoreWindow(Window::Original(FirstWindow {
        root: root.to_owned(),
        files: Inputs::open([file.clone()])?,
        locks: Vec::new(),
    }));
    window.checkpoint(|| {
        assert!(fs::write(&file, b"changed").is_err());
        assert!(fs::rename(&file, root.join("replacement.json")).is_err());
        Ok(())
    })?;
    let result: Result<()> = window.checkpoint(|| {
        fs::create_dir(root.join("run.lock"))?;
        Err("first failure".into())
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("first failure") && error.contains("后验"));
    assert!(
        window
            .checkpoint::<()>(|| panic!("持有失效后不能操作"))
            .is_err()
    );
    assert!(window.finish().is_err());
    drop(window);
    fs::write(&file, b"after release")?;
    Ok(())
}
