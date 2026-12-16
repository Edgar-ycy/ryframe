use super::*;

#[test]
fn missing_r4next_ledger_cannot_select_the_closed_generation() {
    let backend = crate::workspace::root_dir();
    let root = backend.join(".local-tests");
    std::fs::create_dir_all(&root).unwrap();
    let temp = tempfile::Builder::new()
        .prefix("dual-projection-")
        .tempdir_in(root)
        .unwrap();
    let run = temp.path().join("service-run");
    let export = run.join("candidate-source-export");
    std::fs::create_dir_all(&export).unwrap();
    let scope = |id: &str| json!({"target":{"scope_id":id}});
    assert!(!dual_history::applies(&scope("fixture-candidate-v1p14r4")));
    assert!(!dual_history::applies(&scope(
        "fixture-candidate-v1p14r4next-other"
    )));
    let request = json!({"kind":"devex-clone-fresh-target-successor","format_version":2,
        "side":"candidate","target":{"scope_id":"fixture-candidate-v1p14r4next"},"storage":{}});
    let old = json!({"kind":"devex-clone-fresh-target","format_version":1,
        "side":"candidate","target":{"scope_id":"fixture-candidate-v1p14r4"},"storage":{}});
    assert!(dual_history::applies(&request));
    let descriptor =
        json!({"sha256":"2bd8a87671b0470bb6ac11475a16f5f3379001a096d506c886f70a1b9b3a0e98"});
    let missing = || select(&backend, &run, &descriptor, &request, &old, false);
    let child = export.join("dual-successor");
    assert!(missing().is_err());
    assert!(!child.exists());
    std::fs::create_dir(&child).unwrap();
    std::fs::write(child.join("state.json"), b"{}").unwrap();
    assert!(missing().is_err());
    assert!(!child.join("verified.json").exists());
    std::fs::write(child.join("manifest.json"), b"{}").unwrap();
    for live in [false, true] {
        let error = registered(&backend, &run, &request, live, None)
            .err()
            .expect("伪造清单被采用");
        assert!(error.to_string().contains("唯一子清单"));
    }
    assert!(!child.join("verified.json").exists());
}

#[test]
fn projection_keeps_the_actual_generation_and_only_the_registered_physical_changes() {
    let original = json!({
        "rustfs":{"identity":{"pid":30,"started":"100","executable":"rustfs.exe"},"sha256":"tool"},
        "redis":{"platform":"windows","port":6379,"configuration":{"sha256":"config"},
            "tool":{"sha256":"redis"},"pid":41,"started":"101","run_id":"previous"}
    });
    let mut redis = original["redis"].clone();
    redis["pid"] = json!(42);
    redis["started"] = json!("201");
    redis["run_id"] = json!("current");
    let started = json!({
        "rustfs":{"storage":{"identity":{"pid":31,"started":"200","executable":"rustfs.exe"},
            "sha256":"tool","process_receipt":"current-process","launch_receipt":"current-launch","tree":"current-tree"}},
        "redis":{"request":"current-request","runtime":"current-runtime","redis":redis}
    });
    let request = json!({"data_directory":{"path":"data","device":3,"inode":4},"api_url":"api","console_url":"console"});
    let build = |value: &Value| {
        project(
            &original,
            value,
            &request,
            &json!("terminal"),
            &json!("receipt"),
            &json!("verified"),
        )
    };
    let (selected, evidence) = build(&started).unwrap();
    let runtime = selected.runtime.unwrap();
    assert_eq!(runtime["storage"], selected.value["rustfs"]);
    assert_eq!(runtime["storage"]["process_receipt"], "current-process");
    assert_eq!(runtime["storage"]["launch_receipt"], "current-launch");
    assert_eq!(
        runtime["storage"]["identity"],
        started["rustfs"]["storage"]["identity"]
    );
    assert!(runtime["storage"].get("tree").is_none());
    assert_eq!(
        runtime["lineage"],
        json!({"terminal":"terminal","result":"receipt","verified":"verified"})
    );
    for field in ["data_directory", "api_url", "console_url"] {
        assert_eq!(runtime[field], request[field]);
    }
    assert_eq!(selected.value["redis"], redis);
    assert_eq!(
        evidence,
        json!({"redis":redis,"request":"current-request",
        "runtime":"current-runtime","restart_result":"receipt"})
    );
    for (path, changed) in [
        ("/redis/redis/run_id", json!("previous")),
        ("/redis/redis/port", json!(6380)),
        ("/redis/redis/tool/sha256", json!("different")),
        ("/redis/redis/configuration/sha256", json!("different")),
        (
            "/rustfs/storage/identity",
            original["rustfs"]["identity"].clone(),
        ),
        ("/rustfs/storage/identity/executable", json!("another.exe")),
        ("/rustfs/storage/sha256", json!("different")),
    ] {
        let mut other = started.clone();
        *other.pointer_mut(path).unwrap() = changed;
        assert!(build(&other).is_err(), "{path}");
    }
}

#[test]
fn prepared_history_rejects_copied_request_and_substituted_parent() {
    let run = Path::new("root/service-run");
    let manifest = json!({"service_manifest":{"path":"service/manifest.json","sha256":"m"},
        "successor_request":{"path":"issued/request.json","sha256":"r","bytes":7571}});
    let state = json!({"path":"service/state.json","sha256":"s"});
    let registration = json!({"request":manifest["successor_request"],
        "storage_run":{"path":run,"manifest":manifest["service_manifest"],"state":state}});
    let verify = |value: &Value| require_registration(value, run, &manifest, &state);
    verify(&registration).unwrap();
    for path in [
        "/request/path",
        "/request/sha256",
        "/request/bytes",
        "/storage_run/path",
        "/storage_run/manifest/sha256",
        "/storage_run/state/path",
        "/storage_run/state/sha256",
    ] {
        let mut changed = registration.clone();
        *changed.pointer_mut(path).unwrap() = json!("other");
        assert!(verify(&changed).is_err(), "{path}");
    }
}
