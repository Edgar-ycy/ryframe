use super::*;
use std::cell::Cell;

fn fixture() -> Result<(tempfile::TempDir, Document, Vec<Value>)> {
    let temporary = tempfile::tempdir()?;
    let root = crate::recovery::fixture_control::portable_path(&temporary.path().canonicalize()?);
    let path = root.join("registration.json");
    let tasks = (40..=256)
        .map(|i| {
            json!({"kind":"object","bucket":"uploads",
        "key":format!("measure/{i}"),"relative":format!("objects/uploads/{i}.bin"),
        "metadata":{"ContentType":"application/octet-stream"}})
        })
        .collect::<Vec<_>>();
    let value = json!({"directory":root,"scope_id":"measure","first_object":40,"last_object":256,
        "operation":"put-if-absent","automatic_retry_permitted":false,
        "remaining_sha256":document::hash(&json!(tasks))?});
    let raw = document::canonical_bytes(&value)?;
    fs::write(&path, &raw)?;
    Ok((temporary, Document { path, raw, value }, tasks))
}

fn created(root: &Path, task: &Value, ordinal: usize) -> Result<Value> {
    let request = root.join(format!("object-create-{ordinal:032x}.json"));
    let diagnostic = request.with_extension("diagnostic.json");
    native::json::write_new(
        &request,
        &json!({
            "kind":"ryframe-native-s3-put-if-absent-intent","scope_id":"measure",
            "bucket":task["bucket"],"key":task["key"],"metadata":task["metadata"]
        }),
    )?;
    native::json::write_new(
        &diagnostic,
        &json!({
            "format_version":1,"request_file":request,"outcome":"created_unverified","returncode":null,
            "error_type":null,"remote_write_may_have_occurred":true,"automatic_retry_permitted":false
        }),
    )?;
    Ok(
        json!({"status":"created_unverified","response":{"ETag":"fixture"},
        "request_file":request,"diagnostic_file":diagnostic}),
    )
}

#[test]
fn continuation_objects_claim_each_ordinal_once_and_never_qualify_a_copy() -> Result<()> {
    let (_temporary, registration, tasks) = fixture()?;
    let root = registration.path.parent().unwrap();
    let count = Cell::new(0);
    let send = |task: &Value, guard: &dyn Fn() -> Result<()>| {
        guard()?;
        let ordinal = 40 + count.get();
        assert_eq!(task["key"], format!("measure/{ordinal}"));
        let claim = native::json::read(&root.join(format!("claim-{ordinal:03}.json")))?;
        assert_eq!(claim["task_sha256"], document::hash(task)?);
        assert_eq!(claim["registration"], document::binding(&registration));
        count.set(count.get() + 1);
        let output = created(root, task, ordinal)?;
        guard()?;
        Ok(output)
    };
    let result = submit(&registration, &tasks, &|| Ok(()), send)?;
    assert_eq!(count.get(), 217);
    assert_eq!(result["objects"].as_array().unwrap().len(), 217);
    for field in [
        "copy_complete",
        "measurement_qualified",
        "restore_qualified",
        "automatic_retry_permitted",
    ] {
        assert_eq!(result[field], false);
    }
    assert!(!root.join("claim-039.json").exists());
    assert!(root.join("provisional-256.json").is_file());
    assert!(submit(&registration, &tasks, &|| Ok(()), send).is_err());
    assert_eq!(count.get(), 217);
    Ok(())
}

#[test]
fn continuation_objects_stop_on_unknown_response_and_guard_failure_without_replay() -> Result<()> {
    for failure in ["unknown", "guard", "already_exists", "changed_intent"] {
        let (_temporary, registration, tasks) = fixture()?;
        let root = registration.path.parent().unwrap();
        let calls = Cell::new(0);
        let guard = || {
            if calls.get() > 0 && failure == "guard" {
                return Err("模拟后验变化".into());
            }
            Ok(())
        };
        let send = |task: &Value, check: &dyn Fn() -> Result<()>| {
            check()?;
            calls.set(calls.get() + 1);
            check()?;
            match failure {
                "already_exists" => Ok(json!({"status":"already_exists"})),
                "changed_intent" => created(root, &tasks[1], 40),
                _ => Err(format!("{} 未确认", task["key"]).into()),
            }
        };
        assert!(submit(&registration, &tasks, &guard, send).is_err());
        assert_eq!(calls.get(), 1);
        assert!(root.join("claim-040.json").is_file());
        assert!(!root.join("provisional-040.json").exists());
        assert!(!root.join("claim-041.json").exists());
        assert!(submit(&registration, &tasks, &|| Ok(()), send).is_err());
        assert_eq!(calls.get(), 1);
    }
    Ok(())
}

#[test]
fn continuation_objects_reject_drift_and_any_existing_intent_before_sending() -> Result<()> {
    let (_temporary, registration, tasks) = fixture()?;
    let root = registration.path.parent().unwrap();
    let never = |_: &Value, _: &dyn Fn() -> Result<()>| -> Result<Value> {
        panic!("不得执行对象请求")
    };
    assert!(submit(&registration, &tasks[..216], &|| Ok(()), never).is_err());
    for (field, value) in [
        ("kind", "database"),
        ("bucket", "other"),
        ("key", "seed/40"),
        ("key", "measure/41"),
    ] {
        let mut changed = tasks.clone();
        changed[0][field] = json!(value);
        let mut rebound = registration.value.clone();
        rebound["remaining_sha256"] = json!(document::hash(&json!(changed))?);
        assert!(validate_tasks(&rebound, &changed).is_err());
    }
    let mut swapped = tasks.clone();
    swapped.swap(0, 1);
    assert!(submit(&registration, &swapped, &|| Ok(()), never).is_err());
    assert!(submit(&registration, &tasks, &|| Err("锁失效".into()), never).is_err());
    let existing = root.join("claim-256.json");
    fs::write(&existing, b"original")?;
    assert!(submit(&registration, &tasks, &|| Ok(()), never).is_err());
    assert_eq!(fs::read(&existing)?, b"original");
    assert!(!root.join("claim-040.json").exists());
    Ok(())
}
