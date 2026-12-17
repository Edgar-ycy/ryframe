use super::*;

#[cfg(windows)]
#[test]
fn continuation_scope_checks_locks_and_keeps_window_and_terminal_failures_separate() -> Result<()> {
    use crate::recovery::{
        clone::native::source::git,
        runtime::{dataset_authority::reads::Window, restore_guard::TerminalFailure},
    };
    use std::{
        fs,
        io::{Error, ErrorKind},
    };

    let local = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local-tests");
    fs::create_dir_all(&local)?;
    let dir = tempfile::tempdir_in(local)?;
    let repository = |name: &str| -> Result<std::path::PathBuf> {
        let root = dir.path().join(name);
        fs::create_dir(&root)?;
        git(&root, &["init", "--quiet", "--template="])?;
        fs::write(root.join("lib.rs"), b"pub fn original() {}\n")?;
        git(&root, &["add", "--", "lib.rs"])?;
        git(
            &root,
            &[
                "-c",
                "user.name=RyFrame",
                "-c",
                "user.email=test@ryframe.invalid",
                "commit",
                "--quiet",
                "--no-gpg-sign",
                "-m",
                "fixture",
            ],
        )?;
        git(&root, &["checkout", "--quiet", "--detach", "HEAD"])?;
        Ok(root)
    };
    let coordinator = repository("coordinator")?;
    let execution = repository("execution")?;
    let mut scope = Scope::load(&coordinator, &[], &[])?;
    assert!(hold_scope(&mut scope, &execution, || Err("原锁失效".into())).is_err());
    {
        let window = Window::direct()?;
        assert!(hold_scope(&mut scope, &execution, || Ok(())).is_err());
        window.finish(Ok(()))?;
    }

    let boundaries = Cell::new(0);
    hold_scope(&mut scope, &execution, || {
        boundaries.set(boundaries.get() + 1);
        Ok(())
    })?;
    assert_eq!(boundaries.get(), 2);
    for root in [&coordinator, &execution] {
        assert!(fs::write(root.join("lib.rs"), b"changed").is_err());
    }
    {
        let window = Window::direct()?;
        assert!(scope.assert_unchanged().is_err());
        window.finish(Ok(()))?;
    }
    scope.assert_unchanged()?;
    assert_eq!(finish_scope(Ok(42), &scope)?, 42);

    fs::write(execution.join("extra.rs"), b"new")?;
    let result = Err::<(), _>(Error::from(ErrorKind::TimedOut).into());
    let error = finish_scope(result, &scope).unwrap_err();
    let failure = error.downcast_ref::<TerminalFailure>().unwrap();
    let original = failure
        .first
        .as_ref()
        .unwrap()
        .downcast_ref::<Error>()
        .unwrap();
    assert_eq!(original.kind(), ErrorKind::TimedOut);
    assert!(super::super::redacted_reason(error.as_ref()).contains("续传维护源码完整终检失败"));
    Ok(())
}

fn projection() -> (Value, Value, Value, Value, Vec<Value>) {
    let entries = (1..=256)
        .map(|i| {
            json!({
                "key":format!("seed/key-{i}"),"file":format!("objects/uploads/{i}.bin"),
                "bytes":i,"sha256":format!("{i:064x}"),"content_type":"text/plain"
            })
        })
        .collect::<Vec<_>>();
    let tasks = (40..=256)
        .map(|i| {
            json!({"kind":"object","bucket":"uploads",
        "key":format!("measure/key-{i}"),"relative":format!("objects/uploads/{i}.bin"),
        "metadata":{"ContentType":"text/plain"}})
        })
        .collect::<Vec<_>>();
    let pending = (40..=256)
        .map(|i| {
            json!({"ordinal":i,"bucket":"uploads",
        "target_key":format!("measure/key-{i}"),"source_key":format!("seed/key-{i}"),
        "backup_file":format!("objects/uploads/{i}.bin"),"bytes":i,
        "sha256":format!("{i:064x}"),"content_type":"text/plain"})
        })
        .collect::<Vec<_>>();
    let registration = json!({"scope_id":"measure","report":{"sha256":"observation"},
        "bindings":{"runtime_registration":{"sha256":"runtime"}},
        "manifest":{"sha256":"manifest"},"failed":{"sha256":"failed"}});
    let state = json!({"generation_sha256":"g","image_sha256":"image"});
    let review = json!({"kind":"p16-r2-object-reconciliation-review","format_version":1,
        "ready_for_execution":false,"remote_writes":0,"scope":"measure",
        "operation":"conditional_create_missing_objects_only","if_none_match":"*",
        "preserved_objects":39,"old_failed":registration["failed"],"observation_request":{},
        "observation":registration["report"],"manifest":registration["manifest"],"upload_index":{},
        "original_bindings":registration["bindings"],"generation_sha256":"g","image_sha256":"image",
        "four_sql_evidence":[],"pending":pending});
    (
        review,
        registration,
        state,
        json!({"entries":entries}),
        tasks,
    )
}

#[test]
fn continuation_review_fifth_is_a_separate_strict_range() -> Result<()> {
    let (mut review, registration, state, index, tasks) = projection();
    assert!(reviewed_range(&review).is_err());
    review["format_version"] = json!(2);
    for name in [
        "automatic_retry_permitted",
        "measurement_qualified",
        "restore_qualified",
        "successor_authorized",
    ] {
        review[name] = json!(false);
    }
    for name in [
        "current",
        "current_generation_sha256",
        "current_image_sha256",
        "current_state",
        "directory",
        "marker_close",
        "pending_count",
        "pending_sha256",
        "reference_plan",
        "registration",
        "source_export_sha256",
        "source_scope",
    ] {
        review[name] = json!("present");
    }
    let check =
        |v: &Value| validate_review(v, &registration, &state, &json!("seed"), &index, &tasks);
    assert!(check(&review).is_err());
    check(&reviewed_range(&review)?)?;
    for (key, value) in [
        ("current_state", Value::Null),
        ("successor_authorized", json!(true)),
        ("automatic_retry_permitted", json!(true)),
        ("format_version", json!(1)),
    ] {
        let mut bad = review.clone();
        bad[key] = value;
        assert!(reviewed_range(&bad).is_err());
    }
    review["unknown"] = json!(true);
    assert!(check(&reviewed_range(&review)?).is_err());
    review.as_object_mut().unwrap().remove("unknown");
    review["pending"][0]["ordinal"] = json!(39);
    assert!(check(&reviewed_range(&review)?).is_err());
    Ok(())
}

#[test]
fn continuation_review_requires_same_report_generation_and_explicit_non_execution() -> Result<()> {
    let (review, registration, state, index, tasks) = projection();
    let check = |value: &Value| {
        validate_review(value, &registration, &state, &json!("seed"), &index, &tasks)
    };
    check(&review)?;
    for (path, value) in [
        ("/ready_for_execution", json!(true)),
        ("/remote_writes", json!(1)),
        ("/operation", json!("replace")),
        ("/if_none_match", json!("")),
        ("/scope", json!("seed")),
        ("/preserved_objects", json!(38)),
        ("/old_failed/sha256", json!("different")),
        ("/manifest/sha256", json!("different")),
        (
            "/original_bindings/runtime_registration/sha256",
            json!("different"),
        ),
        ("/observation/sha256", json!("different")),
        ("/generation_sha256", json!("next")),
        ("/image_sha256", json!("other")),
    ] {
        let mut changed = review.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(check(&changed).is_err(), "{path}");
    }
    Ok(())
}

#[test]
fn continuation_review_checks_every_item_against_original_index_and_ordered_tasks() {
    let (mut review, registration, state, index, tasks) = projection();
    let check = |value: &Value| {
        validate_review(value, &registration, &state, &json!("seed"), &index, &tasks)
    };
    for (position, field) in [
        (0, "ordinal"),
        (1, "bucket"),
        (2, "target_key"),
        (3, "source_key"),
        (20, "backup_file"),
        (80, "bytes"),
        (150, "sha256"),
        (216, "content_type"),
        (216, "extra"),
    ] {
        let mut changed = review.clone();
        changed["pending"][position][field] = Value::Null;
        assert!(check(&changed).is_err(), "{position}/{field}");
    }
    let mut changed = index.clone();
    changed["entries"][255]["bytes"] = json!(3);
    assert!(
        validate_review(
            &review,
            &registration,
            &state,
            &json!("seed"),
            &changed,
            &tasks
        )
        .is_err()
    );
    let mut swapped = tasks.clone();
    swapped.swap(0, 216);
    assert!(
        validate_review(
            &review,
            &registration,
            &state,
            &json!("seed"),
            &index,
            &swapped
        )
        .is_err()
    );
    review["pending"].as_array_mut().unwrap().pop();
    assert!(check(&review).is_err());
}
