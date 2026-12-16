use super::*;

#[test]
fn archive_checkpoints_match_originals_and_reject_member_or_link_drift() -> Result<()> {
    use crate::recovery::clone::native::target_verify::guard::BackupInputs;
    use std::time::Instant;

    let temporary = tempfile::tempdir()?;
    let backend = temporary.path();
    let root = backend.join(".local-tests").join("continuation");
    let child = root.join("nested");
    fs::create_dir_all(&child)?;
    // 对照实际 217 组四文件及一份登记，另以子目录覆盖证据树形状。
    for index in 0..869 {
        fs::write(child.join(format!("{index}.json")), b"{}")?;
    }
    let file = child.join("0.json");
    let archive = Tree::open(backend, root.clone())?;
    let original = BackupInputs::open(
        &root,
        [child.clone()],
        tree::files(&root, &archive.inventory)?,
    )?;
    let full = || {
        original.checkpoint()?;
        tree::check_members(&root, &archive.inventory)
    };
    let start = Instant::now();
    for _ in 0..3 {
        full()?;
    }
    let before = start.elapsed();
    let start = Instant::now();
    for _ in 0..3 {
        archive.checkpoint()?;
    }
    let after = start.elapsed();
    eprintln!("续传归档 869 文件三个检查点，原路径 {before:?}，持有原件 {after:?}");
    assert_eq!(tree::snapshot(backend, &root, false)?, archive.inventory);
    archive.finish(backend)?;
    drop(original);
    assert!(fs::write(&file, b"[]").is_err());
    assert!(fs::rename(&child, root.join("other")).is_err());
    let extra = child.join("extra");
    fs::write(&extra, b"new")?;
    assert!(tree::check_members(&root, &archive.inventory).is_err());
    assert!(archive.checkpoint().is_err());
    assert!(archive.finish(backend).is_err());
    fs::remove_file(extra)?;
    let link = backend.join("alias");
    if fs::hard_link(&file, &link).is_ok() {
        assert!(archive.checkpoint().is_err());
        assert!(archive.finish(backend).is_err());
    }
    let archive_snapshot = archive.inventory.clone();
    drop(archive);
    if !link.exists() {
        fs::hard_link(&file, &link)?;
    }
    assert!(Tree::open(backend, root.clone()).is_err());
    fs::remove_file(link)?;
    fs::write(file, b"[]")?;
    let next = Tree::open(backend, root)?;
    assert_ne!(next.inventory, archive_snapshot);
    next.finish(backend)
}

fn doc(name: &str, value: Value) -> Document {
    let path = PathBuf::from(if cfg!(windows) {
        r"C:\offline"
    } else {
        "/offline"
    })
    .join(name);
    Document {
        path,
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

fn task(ordinal: usize) -> Value {
    json!({"kind":"object","key":format!("scope/key-{ordinal}"),"bucket":"uploads",
        "relative":format!("objects/uploads/key-{ordinal}.bin"),"metadata":{"ContentType":"text/plain"}})
}

fn registration() -> (Document, Value) {
    let mut tasks = vec![json!({"kind":"database"}); 4];
    tasks.extend((1..=256).map(task));
    let tasks = Value::Array(tasks);
    let rest = &tasks.as_array().unwrap()[43..];
    let ledger = doc(
        "registration.json",
        json!({
            "kind":"interrupted-copy-object-continuation","format_version":1,"scope_id":"scope",
            "ordered_tasks_sha256":document::hash(&tasks).unwrap(),"remaining_sha256":document::hash(&json!(rest)).unwrap(),
            "first_object":40,"last_object":256,"reconciled_object":39,"operation":"put-if-absent","automatic_retry_permitted":false
        }),
    );
    (ledger, tasks)
}

fn write(ordinal: usize, ledger: &Document) -> (Write, Value) {
    let task = task(ordinal);
    let claim = doc(
        "claim.json",
        json!({"format_version":1,"kind":"continuation-object-claim",
        "registration":binding(ledger),"ordinal":ordinal,"task_sha256":document::hash(&task).unwrap(),
        "operation":"put-if-absent","automatic_retry_permitted":false}),
    );
    let expected = json!({"format_version":1,"kind":"ryframe-native-s3-put-if-absent-intent",
        "scope_id":"scope","key":task["key"],"bucket":"uploads","metadata":task["metadata"],
        "source":task["relative"],"expected":{"bytes":123,"sha256":"1".repeat(64)}});
    let intent = doc(
        "object-create-d2794d391fcf45718ae09a7ab5fa5acd.json",
        expected.clone(),
    );
    let diagnostic = doc(
        "object-create-d2794d391fcf45718ae09a7ab5fa5acd.diagnostic.json",
        json!({
            "format_version":1,"request_file":intent.path,"outcome":"created_unverified","returncode":null,
            "error_type":null,"remote_write_may_have_occurred":true,"automatic_retry_permitted":false
        }),
    );
    let provisional = doc(
        "provisional.json",
        json!({"format_version":1,"kind":"continuation-object-provisional","ordinal":ordinal,
            "claim":binding(&claim),"intent":binding(&intent),"diagnostic":binding(&diagnostic),
            "response":{"ETag":"etag","VersionId":"v1"},"status":"created_unverified","automatic_retry_permitted":false
        }),
    );
    (
        Write {
            claim,
            intent,
            diagnostic,
            provisional,
        },
        expected,
    )
}

#[test]
fn only_the_exact_original_tasks_after_object_39_are_allowed() -> Result<()> {
    let (ledger, ordered) = registration();
    let remaining = tasks(&ledger.value, &ordered)?;
    assert_eq!(remaining.len(), 217);
    assert_eq!(remaining.first(), Some(&task(40)));
    assert_eq!(remaining.last(), Some(&task(256)));
    for (field, value) in [
        ("first_object", json!(39)),
        ("last_object", json!(255)),
        ("reconciled_object", json!(38)),
        ("remaining_sha256", json!("0".repeat(64))),
        ("automatic_retry_permitted", json!(true)),
    ] {
        let mut changed = ledger.value.clone();
        changed[field] = value;
        assert!(tasks(&changed, &ordered).is_err(), "{field}");
    }
    let mut changed = ordered;
    changed.as_array_mut().unwrap().swap(42, 43);
    assert!(tasks(&ledger.value, &changed).is_err());
    Ok(())
}

#[test]
fn archive_requires_all_four_receipts_for_each_conditional_create() -> Result<()> {
    let (ledger, ordered) = registration();
    let mut rows = Vec::new();
    for (index, selected) in tasks(&ledger.value, &ordered)?.iter().enumerate() {
        let ordinal = index + 40;
        let (proof, intent) = write(ordinal, &ledger);
        proof.check(ordinal, &ledger, selected, &intent)?;
        rows.push(binding(&proof.provisional));
    }
    let mut data = json!({"provisional":{"kind":"continuation-objects-provisional","format_version":1,
        "registration":binding(&ledger),"objects":rows,"copy_complete":false,
        "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}});
    let mut members = Value::Array(vec![json!({"type":"file"}); 869]);
    assert_eq!(provisionals(&data, &ledger, &members)?.len(), 217);
    members[8]["type"] = json!("directory");
    assert!(provisionals(&data, &ledger, &members).is_err());
    members[8]["type"] = json!("file");
    data["provisional"]["measurement_qualified"] = json!(true);
    assert!(provisionals(&data, &ledger, &members).is_err());
    data["provisional"]["measurement_qualified"] = json!(false);
    members.as_array_mut().unwrap().pop();
    assert!(provisionals(&data, &ledger, &members).is_err());
    Ok(())
}

#[test]
fn even_resealed_wrong_request_or_unknown_diagnostic_fails() {
    let (ledger, _) = registration();
    let (old, expected) = write(39, &ledger);
    assert!(old.check(39, &ledger, &task(39), &expected).is_err());
    for (file, field, value) in [
        ("claim", "task_sha256", json!("0".repeat(64))),
        ("intent", "key", json!("scope/key-39")),
        ("intent", "metadata", json!({})),
        ("diagnostic", "outcome", json!("needs_reconciliation")),
        ("diagnostic", "remote_write_may_have_occurred", json!(false)),
        ("diagnostic", "automatic_retry_permitted", json!(true)),
    ] {
        let (mut proof, expected) = write(40, &ledger);
        let part = match file {
            "claim" => &mut proof.claim,
            "intent" => &mut proof.intent,
            _ => &mut proof.diagnostic,
        };
        part.value[field] = value;
        part.raw = document::canonical_bytes(&part.value).unwrap();
        proof.provisional.value[file] = binding(part);
        assert!(
            proof.check(40, &ledger, &task(40), &expected).is_err(),
            "{file}/{field}"
        );
    }
    for response in [
        json!({}),
        json!({"ETag":""}),
        json!({"ETag":"a","unknown":true}),
        json!({"ETag":"ok","VersionId":"\n"}),
    ] {
        let (mut proof, expected) = write(256, &ledger);
        proof.provisional.value["response"] = response;
        assert!(proof.check(256, &ledger, &task(256), &expected).is_err());
    }
}

#[test]
fn publication_keeps_the_original_failure_and_cannot_grant_measurement() -> Result<()> {
    let log = doc("terminal.log", json!({}));
    let request = doc(
        "request.json",
        json!({"kind":"observe-interrupted-copy","format_version":1,"controller":{"log":binding(&log)}}),
    );
    let original = json!({"failed":{"sha256":"a".repeat(64)},"observed":{"state":{"present":39}}});
    let report = doc(
        "report.json",
        json!({"request":binding(&request),"controller":request.value["controller"],"observation":original}),
    );
    let pending = json!((40..=256).map(task).collect::<Vec<_>>());
    let review = doc(
        "review.json",
        json!({"observation_request":binding(&request),"if_none_match":"*","pending_count":217,
        "pending":pending,"pending_sha256":document::hash(&pending)?}),
    );
    let approval = doc(
        "approval.json",
        json!({"review":binding(&review),"observation":binding(&report)}),
    );
    let mut copy = original;
    copy["observed"] = json!({"before":{},"after":{},"provisional":{},"ledger_sha256":"a".repeat(64),"evidence_sha256":"b".repeat(64),"preserved_objects":39,"conditional_creates":217});
    let result = doc(
        "result.json",
        json!({"kind":"interrupted-copy-object-continuation-result","format_version":1,
        "authority":binding(&approval),"observation":binding(&report),"review":binding(&review),
        "copy":{"kind":"interrupted-measurement-object-continuation","format_version":1,
            "observation":binding(&report),"review":binding(&review),"copy":copy,"product_updated":false,
            "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false},
        "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}),
    );
    let seal = |file: &Document| {
        doc(
            "result.json.published.json",
            json!({"format_version":1,
        "kind":"interrupted-copy-object-continuation-published","authority":binding(&approval),"result":binding(file)}),
        )
    };
    let check = |file: &Document, stamp: &Document| {
        check_publication(file, stamp, &approval, &report, &review, &request)
    };
    check(&result, &seal(&result))?;
    assert!(check(&result, &approval).is_err());
    for (pointer, wrong) in [
        ("/copy/copy/failed/sha256", json!("c".repeat(64))),
        ("/copy/copy/observed/preserved_objects", json!(38)),
        ("/copy/copy/observed/conditional_creates", json!(218)),
        ("/copy/product_updated", json!(true)),
        ("/restore_qualified", json!(true)),
        ("/measurement_qualified", json!(true)),
        ("/automatic_retry_permitted", json!(true)),
    ] {
        let mut altered = result.value.clone();
        *altered.pointer_mut(pointer).unwrap() = wrong;
        let changed = doc("result.json", altered);
        assert!(check(&changed, &seal(&changed)).is_err(), "{pointer}");
    }
    Ok(())
}
