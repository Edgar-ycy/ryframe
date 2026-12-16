use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn plan() -> (Value, Vec<Value>, Value, Value) {
    let mut initial = json!({});
    let mut rows = Vec::new();
    let mut tasks = Vec::new();
    for bucket in BUCKETS {
        initial[bucket] =
            json!({"keys":["target/.ryframe-owner"],"owner":{"bytes":24,"sha256":"d".repeat(64)}});
        let mut entries = Vec::new();
        let count = match bucket {
            "avatar" => 2,
            "uploads" => TOTAL - 2,
            _ => 0,
        };
        for index in 0..count {
            entries.push(json!({"key":format!("source/document-{index:03}")}));
            tasks.push(json!({"kind":"object","bucket":bucket,"key":format!("target/document-{index:03}")}));
        }
        rows.push(json!({"bucket":bucket,"prefix":"source/","entries":entries}));
    }
    let mut expected = initial.clone();
    for task in &tasks[..PRESENT] {
        expected[task["bucket"].as_str().unwrap()]["keys"]
            .as_array_mut()
            .unwrap()
            .push(task["key"].clone());
    }
    (
        json!({"scope_id":"source","objects":rows}),
        tasks,
        expected,
        initial,
    )
}

#[test]
fn live_measurement_preserves_five_buckets_and_checks_all_256_tasks() {
    let (manifest, tasks, expected, initial) = plan();
    let selected = project(&manifest, "target", &tasks, &expected, &initial).unwrap();
    let rows = selected["objects"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows.iter()
            .map(|row| row["entries"].as_array().unwrap().len())
            .sum::<usize>(),
        39
    );
    let mut reordered = tasks.clone();
    reordered.swap(0, 1);
    assert!(project(&manifest, "target", &reordered, &expected, &initial).is_err());
    let mut duplicate = tasks.clone();
    duplicate[TOTAL - 1] = tasks[TOTAL - 2].clone();
    assert!(project(&manifest, "target", &duplicate, &expected, &initial).is_err());
    assert!(
        project(
            &manifest,
            "target",
            &tasks[..TOTAL - 1],
            &expected,
            &initial
        )
        .is_err()
    );
    for extra in [tasks[PRESENT]["key"].clone(), json!("target/foreign")] {
        let mut image = expected.clone();
        let bucket = tasks[PRESENT]["bucket"].as_str().unwrap();
        image[bucket]["keys"].as_array_mut().unwrap().push(extra);
        assert!(project(&manifest, "target", &tasks, &image, &initial).is_err());
    }
    let mut image = expected.clone();
    image["exports"]["owner"]["sha256"] = json!("e".repeat(64));
    assert!(project(&manifest, "target", &tasks, &image, &initial).is_err());
    let mut image = expected;
    image.as_object_mut().unwrap().remove("imports");
    assert!(project(&manifest, "target", &tasks, &image, &initial).is_err());
}

#[test]
fn live_measurement_rejects_header_payload_and_metadata_drift() {
    let item = json!({"bytes":42,"sha256":"f".repeat(64)});
    let task = json!({"bucket":"uploads","key":"target/key","metadata":{"ContentType":"text/plain","CacheControl":null,
        "ContentDisposition":null,"ContentEncoding":null,"ContentLanguage":null,"Expires":null,
        "WebsiteRedirectLocation":null,"Metadata":{}}});
    let captured = json!({"kind":"devex-clone-object-capture","side":"target","status":"captured",
        "bucket":"uploads","key":"target/key","metadata":task["metadata"],"expected":item,
        "artifact":{"file":"object.bin","bytes":42,"sha256":item["sha256"]},"bytes_verified":true,
        "identity":{"ContentLength":42},"get_header_consistent":true,"get_header_differences":[],
        "stored_metadata_verified":true});
    check_capture(&item, &task, &captured, &item).unwrap();
    for pointer in [
        "/identity/ContentLength",
        "/artifact/sha256",
        "/metadata/ContentType",
        "/metadata/Metadata",
        "/key",
        "/get_header_consistent",
        "/stored_metadata_verified",
        "/bytes_verified",
    ] {
        let mut changed = captured.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(
            check_capture(&item, &task, &changed, &item).is_err(),
            "{pointer}"
        );
    }
    for field in ["bytes", "sha256"] {
        let mut body = item.clone();
        body[field] = json!("mismatch");
        assert!(check_capture(&item, &task, &captured, &body).is_err());
    }
}

#[test]
fn live_measurement_redis_checks_full_scope_and_guards_every_read() {
    let request = json!({"target":{"scope_id":"target"},"reset":{"sentinel_key":"sentinel"}});
    let environment = BTreeMap::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let inputs = StorageInputs {
        backend: root,
        request: &request,
        observation_dir: root,
        environment: &environment,
    };
    let selected = json!({"platform":"windows","run_id":"original"});
    let key = "ryframe:{target}:.ryframe-owner";
    let expected = json!({"keys":[key],"owner":"owner","sentinel":"sentinel"});
    for mode in ["empty", "markers", "foreign", "stale", "partial", "error"] {
        let checks = AtomicUsize::new(0);
        let guard = || {
            checks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let mut calls = 0;
        let mut read = |args: &[&str]| -> Result<Value> {
            assert_eq!(checks.load(Ordering::SeqCst), 2 * calls + 1);
            calls += 1;
            let populated = mode != "empty";
            match args {
                ["SCAN", "0", "MATCH", "ryframe:{target}:*", "COUNT", "1000"] => match mode {
                    "foreign" => Ok(json!(["0", [key, "ryframe:{target}:session"]])),
                    "error" => Err("模拟连接中断".into()),
                    "empty" => Ok(json!(["0", []])),
                    _ => Ok(json!(["0", [key]])),
                },
                ["GET", name] if *name == key => Ok(if populated {
                    json!("owner")
                } else {
                    Value::Null
                }),
                ["GET", "sentinel"] => Ok(if populated && mode != "partial" {
                    json!("sentinel")
                } else {
                    Value::Null
                }),
                ["INFO", "server"] => Ok(json!(format!(
                    "process_id:23\r\nrun_id:{}\r\n",
                    if mode == "stale" { "other" } else { "original" }
                ))),
                _ => panic!("非预期命令"),
            }
        };
        let result = read_markers(&inputs, &selected, &expected, &guard, &mut read);
        assert_eq!(checks.load(Ordering::SeqCst), calls * 2);
        match mode {
            "empty" => assert_eq!(result.unwrap(), empty_image()),
            "markers" => assert_eq!(result.unwrap(), expected),
            _ => assert!(result.is_err()),
        }
    }
}

#[test]
fn live_measurement_guard_loss_blocks_use_or_discards_success() {
    let refused = || -> Result<()> { Err("模拟锁失效".into()) };
    assert!(
        guarded(&refused, || -> Result<()> {
            panic!("失锁后不得操作")
        })
        .is_err()
    );
    let calls = AtomicUsize::new(0);
    let lost = || {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(())
        } else {
            refused()
        }
    };
    assert!(guarded(&lost, || Ok(1)).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
