use super::*;

fn doc(name: &str, value: Value) -> Result<Document> {
    Ok(Document {
        path: PathBuf::from(r"C:\isolated").join(name),
        raw: document::canonical_bytes(&value)?,
        value,
    })
}

#[test]
fn claim_only_retains_ordinal_registration_task_and_exact_bytes() -> Result<()> {
    let ledger = doc("registration.json", json!({"scope_id":"candidate"}))?;
    let task = json!({"kind":"object","key":"candidate/example"});
    let value = json!({"format_version":1,"kind":"continuation-object-claim","ordinal":78,
        "registration":binding(&ledger),"task_sha256":document::hash(&task)?,
        "operation":"put-if-absent","automatic_retry_permitted":false});
    let original = doc("claim-078.json", value.clone())?;
    let pin = original.sha256();
    check_claim(&original, &ledger, &task, &pin)?;
    for (key, change) in [
        ("ordinal", json!(77)),
        ("registration", Value::Null),
        ("task_sha256", json!("0".repeat(64))),
        ("operation", json!("put")),
        ("automatic_retry_permitted", json!(true)),
        ("intent", json!({"status":"pending"})),
    ] {
        let mut altered = value.clone();
        altered[key] = change;
        let other = doc("claim-078.json", altered)?;
        assert!(check_claim(&other, &ledger, &task, &other.sha256()).is_err());
    }
    let mut modified = original;
    modified.raw.push(b' ');
    assert!(check_claim(&modified, &ledger, &task, &pin).is_err());
    Ok(())
}

#[test]
fn interrupted_tree_rejects_an_unknown_request_or_replaced_bytes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let backend = temp.path();
    let root = backend.join(".local-tests").join("interrupted");
    fs::create_dir_all(&root)?;
    let claim = root.join("claim-078.json");
    fs::write(&claim, b"{}")?;
    let pin = document::hash(&tree::snapshot(backend, &root, false)?)?;
    with_tree(backend, &root, &pin, 1, || Ok(()))?;
    let unknown = root.join("object-create-unknown.json");
    let result = with_tree(backend, &root, &pin, 1, || {
        fs::write(&unknown, b"{}")?;
        Err("原核对失败".into())
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("原核对失败") && error.contains("终检"));
    assert!(with_tree(backend, &root, &pin, 1, || panic!("额外请求未拦截")).is_err());
    fs::remove_file(unknown)?;
    fs::write(&claim, b"[]")?;
    assert!(with_tree(backend, &root, &pin, 1, || panic!("同长度变化未拦截")).is_err());
    fs::hard_link(&claim, backend.join("alias"))?;
    assert!(tree::snapshot(backend, &root, false).is_err());
    Ok(())
}

#[test]
fn request_sequence_rejects_reuse_outside_files_and_time_reversal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let claim = root.join("claim-040.json");
    let request = root.join("request.json");
    let diagnostic = root.join("diagnostic.json");
    let start = SystemTime::now();
    for (path, offset) in [(&claim, 0), (&request, 2), (&diagnostic, 1)] {
        fs::File::create(path)?.set_modified(start + std::time::Duration::from_secs(offset))?;
    }
    let mut sequence = Sequence::default();
    sequence.note(root, &claim)?;
    sequence.note(root, &request)?;
    assert!(sequence.note(root, &diagnostic).is_err());
    assert!(sequence.note(root, &request).is_err());
    assert!(sequence.note(&root.join("sub"), &claim).is_err());
    Ok(())
}

#[test]
fn existing_results_temporary_or_published_preclude_claim_only_observation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(
        root.join(OUTPUT)
            .with_added_extension("continuation-evidence"),
    )?;
    unpublished(root)?;
    for name in [
        OUTPUT.to_owned(),
        format!("{OUTPUT}.published.json"),
        format!(".{OUTPUT}.pending"),
    ] {
        let path = root.join(name);
        fs::write(&path, b"{}")?;
        assert!(unpublished(root).is_err());
        fs::remove_file(path)?;
    }
    Ok(())
}

#[test]
fn observed_prefix_cannot_authorize_resume_restore_or_sampling() {
    let summary = observed();
    assert_eq!(summary["status"], "observed");
    assert_eq!(summary["first_object"], 40);
    assert_eq!(summary["last_provisional"], 77);
    assert_eq!(summary["created_unverified"], 38);
    assert_eq!(summary["claim_only_object"], 78);
    assert_eq!(summary["reconciliation_required"], true);
    assert_eq!(summary["remote_writes"], 0);
    for field in [
        "known_request_for_claim",
        "copy_complete",
        "automatic_retry_permitted",
        "successor_authorized",
        "restore_qualified",
        "measurement_qualified",
    ] {
        assert_eq!(summary[field], false);
    }
    for field in [
        "request",
        "endpoint",
        "path",
        "credentials",
        "response",
        "approval",
        "pending",
    ] {
        assert!(summary.get(field).is_none());
    }
}
