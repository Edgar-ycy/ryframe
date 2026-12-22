use super::*;
use std::cell::RefCell;

#[test]
fn accepted_roles_are_cleaned_once_in_failure_order_without_restarting() {
    for failure in ["rustfs", "redis", "finish", "ok"] {
        let trace = RefCell::new(Vec::new());
        let result = launch_pair(
            || {
                trace.borrow_mut().push("rustfs");
                if failure == "rustfs" {
                    Err("storage failure".into())
                } else {
                    Ok(json!("storage"))
                }
            },
            |storage| {
                assert_eq!(storage, "storage");
                trace.borrow_mut().push("redis");
                if failure == "redis" {
                    Err("cache failure".into())
                } else {
                    Ok(json!("cache"))
                }
            },
            |storage, redis| {
                assert_eq!(storage, "storage");
                assert_eq!(redis, "cache");
                trace.borrow_mut().push("finish");
                if failure == "finish" {
                    Err("seal failure".into())
                } else {
                    Ok(json!("receipt"))
                }
            },
            |storage, redis| {
                assert_eq!(storage, "storage");
                if let Some(redis) = redis {
                    assert_eq!(redis, "cache");
                    trace.borrow_mut().push("stop-redis");
                }
                trace.borrow_mut().push("stop-rustfs");
                Ok(())
            },
        );
        let expected: &[&str] = match failure {
            "rustfs" => &["rustfs"],
            "redis" => &["rustfs", "redis", "stop-rustfs"],
            "finish" => &["rustfs", "redis", "finish", "stop-redis", "stop-rustfs"],
            _ => &["rustfs", "redis", "finish"],
        };
        assert_eq!(trace.into_inner(), expected);
        assert_eq!(result.is_ok(), failure == "ok");
    }
}

#[test]
fn ambiguous_cleanup_remains_unconfirmed_and_does_not_expose_private_errors() {
    let error = launch_pair(
        || Ok(json!("storage")),
        |_| Err("sensitive-cache-input".into()),
        |_, _| unreachable!(),
        |_, _| Err("sensitive-cleanup-input".into()),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("清理未确认") && error.contains("禁止重放"));
    assert!(!error.contains("sensitive"));
}

#[test]
fn preexisting_roles_and_non_unique_or_unbound_stages_stop_before_launch() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("rustfs");
    require_absent(&dir).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(require_absent(&dir).is_err());
    let old = dir.join("untouched");
    fs::write(&old, b"prior").unwrap();
    assert!(require_absent(&old).is_err());
    assert_eq!(fs::read(&old).unwrap(), b"prior");
    let sources = json!({"request":"storage","redis_request":"cache"});
    let row = json!({"number":1,"stage":"storage-target","mode":"reboot-successor",
        "status":"running","sources":sources});
    let first = json!({"attempts":[row]});
    assert!(attempt(&first, &sources, "running").is_ok());
    assert!(attempt(&first, &sources, "passed").is_err());
    assert!(attempt(&first, &json!({}), "running").is_err());
    for items in [json!([]), json!([row, row])] {
        assert!(attempt(&json!({"attempts":items}), &sources, "running").is_err());
    }
}

#[test]
fn new_storage_supervision_rejects_old_operation_role_and_image_drift() {
    let directory = Path::new(r"D:\mock\service-run\reboot-successor-0001\rustfs");
    let image = r"D:\test\rustfs.exe";
    let tool = r"D:\test\controller.exe";
    let identity =
        |pid: u32, exe: &str| json!({"pid":pid,"started":pid.to_string(),"executable":exe});
    let original = json!({"operation_id":"a".repeat(32),"process":identity(10,image)});
    let tree = json!({"format_version":2,"kind":"full-stack-process-tree","group_id":31,
        "role":"rustfs","scope_id":"same","operation_id":"b".repeat(32),"runtime_directory":directory,
        "monitor":identity(30,tool),"supervisor":identity(31,tool),"process":identity(32,image)});
    let storage = json!({"identity":tree["process"]});
    let manifest = json!({"scope_id":"same","tool":{"path":tool}});
    check_tree(&tree, &original, &storage, &manifest, directory).unwrap();
    for (field, value) in [
        ("/operation_id", original["operation_id"].clone()),
        ("/role", json!("worker")),
        ("/scope_id", json!("other")),
        ("/supervisor/executable", json!(image)),
        ("/monitor/executable", json!(image)),
        ("/monitor/started", json!("10")),
        ("/supervisor/started", json!("32")),
        ("/process", original["process"].clone()),
        ("/runtime_directory", json!(directory.parent().unwrap())),
    ] {
        let mut changed = tree.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(
            check_tree(&changed, &original, &storage, &manifest, directory).is_err(),
            "{field}"
        );
    }
}
