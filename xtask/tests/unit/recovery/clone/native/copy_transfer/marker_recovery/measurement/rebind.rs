use super::evidence::equivalent;
use super::*;

#[test]
fn read_only_review_requires_confirmed_pair_on_the_same_ledger() {
    let close = json!({"status":"confirmed","operation":{"status":"confirmed","remote_writes":1,
        "intent":{"sha256":"before"},"result":{"sha256":"after"}}});
    let observed = json!({"status":"observed_only","original_status":"confirmed","remote_writes":0,
        "redis_state":"registered_markers","intent":close["operation"]["intent"],"result":close["operation"]["result"]});
    assert!(verified_close(&observed, &close));
    for key in [
        "status",
        "original_status",
        "remote_writes",
        "redis_state",
        "intent",
        "result",
    ] {
        let mut changed = observed.clone();
        changed[key] = Value::Null;
        assert!(!verified_close(&changed, &close));
    }
    let mut unknown = close.clone();
    unknown["operation"]["status"] = json!("unknown");
    assert!(!verified_close(&observed, &unknown));
}

fn request() -> Value {
    json!({"target":{"scope_id":"b1-measure"},"reset":{"sentinel_key":"ryframe:devex-fresh:b1-measure:sentinel","sentinel_value":"devex-fresh:original"}})
}

fn complete() -> Value {
    json!({"keys":["ryframe:{b1-measure}:.ryframe-owner"],"owner":"ryframe-owner:v1:b1-measure:redis","sentinel":"devex-fresh:original"})
}

#[test]
fn exact_scope_uses_one_registered_script_and_same_connection_readback() {
    let mut sent = false;
    let mut reads = 0;
    let mut calls = 0;
    let mut client = |args: &[&str]| {
        if args == ["READ"] {
            reads += 1;
            return Ok(if reads == 1 {
                empty_image()
            } else {
                complete()
            });
        }
        assert_eq!(args[0], "EVAL");
        assert_eq!(
            &args[2..],
            &[
                "2",
                "ryframe:{b1-measure}:.ryframe-owner",
                "ryframe:devex-fresh:b1-measure:sentinel",
                "ryframe:{b1-measure}:*",
                "ryframe-owner:v1:b1-measure:redis",
                "devex-fresh:original"
            ]
        );
        calls += 1;
        Ok(json!("2"))
    };
    let result = dispatch(
        &request(),
        &complete(),
        &mut sent,
        &|| Ok(()),
        &|cmd| cmd(&["READ"]),
        &mut client,
    );
    assert_eq!(
        outcome(sent, &result, Some(&complete()), &complete()),
        "confirmed"
    );
    assert_eq!((reads, calls), (2, 1));
}

#[test]
fn before_dispatch_requires_empty_image_and_current_guard() {
    for image in [
        complete(),
        json!({"keys":[],"owner":null,"sentinel":"other"}),
        empty_image(),
    ] {
        let mut sent = false;
        let mut calls = 0;
        let result = dispatch(
            &request(),
            &complete(),
            &mut sent,
            &|| Err("lock changed".into()),
            &|_| Ok(image.clone()),
            &mut |_| {
                calls += 1;
                Ok(json!("2"))
            },
        );
        assert!(result.is_err());
        assert_eq!(
            outcome(sent, &result, None, &complete()),
            "blocked_before_write"
        );
        assert_eq!(calls, 0);
    }
}

#[test]
fn lost_reply_wrong_type_or_partial_readback_never_replay() {
    for response in [None, Some(json!(2)), Some(json!("1")), Some(json!("2"))] {
        let mut started = false;
        let mut count = 0;
        for _ in 0..2 {
            let result = dispatch(
                &request(),
                &complete(),
                &mut started,
                &|| Ok(()),
                &|_| Ok(empty_image()),
                &mut |_| {
                    count += 1;
                    response.clone().ok_or_else(|| "lost response".into())
                },
            );
            assert!(result.is_err());
            assert_eq!(
                outcome(started, &result, Some(&complete()), &complete()),
                "unknown"
            );
        }
        assert_eq!(count, 1);
    }
    for post in [None, Some(empty_image()), Some(json!({"owner":"partial"}))] {
        assert_eq!(
            outcome(true, &Ok(()), post.as_ref(), &complete()),
            "unknown"
        );
    }
}

#[test]
fn comparisons_bind_resources_not_new_receipt_paths() {
    let image = json!({"format_version":1,"kind":"observation","binding":{"target":1},"generation_sha256":"a","tasks_sha256":"b","objects":{"bucket":1},"contents":[{"sha256":"c"}],"remote_writes":0,
        "inventory":{"report":1,"target_plan":1,"remote_writes":0,"observations":[1,2,3,4],"receipt":"old"}});
    let mut next = image.clone();
    next["inventory"]["receipt"] = json!("new");
    assert!(equivalent(&image, &next).is_ok());
    for pointer in [
        "/binding",
        "/generation_sha256",
        "/tasks_sha256",
        "/contents/0/sha256",
        "/objects/bucket",
        "/inventory/observations/3",
        "/inventory/report",
        "/inventory/target_plan",
        "/inventory/remote_writes",
    ] {
        let mut altered = next.clone();
        *altered.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(equivalent(&image, &altered).is_err());
    }
}

#[test]
fn only_one_local_intent_and_at_most_its_single_result_can_be_reconciled() {
    let mut entries = std::collections::BTreeSet::new();
    assert!(ledger::layout(&entries).is_err());
    entries.insert("result.json".into());
    assert!(ledger::layout(&entries).is_err());
    entries.insert("intent.json".into());
    assert!(ledger::layout(&entries).unwrap());
    entries.remove("result.json");
    assert!(!ledger::layout(&entries).unwrap());
    for name in [
        "other",
        "intent.json.pending",
        "result.json.2",
        ".intent.json.pending",
        "INTENT.JSON",
    ] {
        let mut changed = entries.clone();
        changed.insert(name.to_owned());
        assert!(ledger::layout(&changed).is_err());
    }
}

#[test]
fn only_registered_empty_image_at_the_original_location_can_be_supplied() {
    let report = Path::new("local/r2.json");
    let approved = Path::new("local/r2-postrestart-observation-r1.json");
    let signed = signed_observation(report, approved).unwrap();
    assert_eq!(signed["bytes"], 77_870);
    assert_eq!(
        signed["sha256"],
        "93ed32b4daf1af819e348b160bcecbe52ed23d73f0a6e8ff85d3fa4e3dba229e"
    );
    for path in [
        report,
        Path::new("elsewhere/r2-postrestart-observation-r1.json"),
        Path::new("local/r2-postrestart-observation-r2.json"),
    ] {
        assert!(signed_observation(report, path).is_err());
    }
    assert!(signed_observation(approved, approved).is_err());
}

#[test]
fn retained_intent_cannot_be_overwritten_or_turned_into_a_second_attempt() {
    let temporary = tempfile::tempdir().unwrap();
    let run = temporary.path().join("services");
    let work = temporary.path().join("reference");
    let stage = run.join("lifecycle-0005");
    for directory in [&run, &work, &stage] {
        std::fs::create_dir(directory).unwrap();
    }
    let fixed = run.join("target-cache-markers");
    check_marker_layout(&run, &work, None).unwrap();
    assert!(check_marker_layout(&run, &work, Some(&fixed)).is_err());
    std::fs::create_dir(&fixed).unwrap();
    let intent = fixed.join("intent.json");
    let original = json!({"kind":"measurement-marker-intent","automatic_retry_permitted":false});
    journal::write_new(&intent, &original).unwrap();
    assert!(journal::write_new(&intent, &json!({"replay":true})).is_err());
    assert_eq!(
        std::fs::read(&intent).unwrap(),
        document::canonical_bytes(&original).unwrap()
    );
    assert!(check_marker_layout(&run, &work, None).is_err());
    assert!(super::super::check_marker_intents(&run, &work).is_err());
    check_marker_layout(&run, &work, Some(&fixed)).unwrap();
    for path in [
        run.join("target-cache-markers-copy"),
        work.join("target-cache-markers"),
        stage.join(".marker-intent.json.pending"),
        run.join("lifecycle-0006"),
    ] {
        std::fs::create_dir(&path).unwrap();
        assert!(check_marker_layout(&run, &work, Some(&fixed)).is_err());
        assert!(check_marker_layout(&run, &work, Some(&path)).is_err());
        std::fs::remove_dir(path).unwrap();
    }
    check_marker_layout(&run, &work, Some(&fixed)).unwrap();
    assert!(!fixed.join("result.json").exists());
}
