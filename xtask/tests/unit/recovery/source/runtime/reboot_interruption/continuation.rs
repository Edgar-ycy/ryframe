use super::*;

fn descriptor(number: u64, sha: &str) -> Value {
    json!({"path":Path::new(RUN).join("results").join(format!("{number:04}.json")),
        "bytes":123,"sha256":sha})
}

fn records() -> Records {
    let registration = descriptor(80, REGISTRATION_SHA);
    let rebind = descriptor(83, REBIND_SHA);
    let review = json!({"path":"D:/synthetic/h97/review.json","bytes":17,"sha256":"a".repeat(64)});
    let storage = json!({"request":{"path":"D:/synthetic/h97/storage-request.json",
        "bytes":23,"sha256":"b".repeat(64)},"data_directory":"D:/synthetic/h97/data"});
    Records {
        registration: (
            registration.clone(),
            json!({"status":"seed_source_registered","remote_writes":0}),
        ),
        rebind: (
            rebind.clone(),
            json!({"status":"seed_source_rebound","source_registration":registration,
                "review_successor":review,"current_storage":storage,"remote_writes":0}),
        ),
        start: (
            descriptor(97, START_SHA),
            json!({"status":"seed_source_generation_running","generation_id":"g0097",
                "source_registration":registration,"source_rebind":rebind,
                "review_successor":review,"current_storage":storage,"remote_writes":0}),
        ),
        storage: (
            descriptor(98, STORAGE_SHA),
            json!({"status":"storage_restarted","attempt":98,"side":"target",
                "request":storage["request"],"data_directory":storage["data_directory"],
                "api_url":"http://127.0.0.1:24360","console_url":"http://127.0.0.1:24361"}),
        ),
    }
}

fn attempts(records: &Records) -> Vec<Value> {
    let mut attempts: Vec<_> = (1..=98)
        .map(|number| {
            json!({"number":number,"stage":"seed-runtime","mode":"original",
                "status":"passed","error_type":null,"result":null})
        })
        .collect();
    for (number, stage, mode, descriptor) in [
        (
            80,
            "seed-runtime",
            "source-register",
            &records.registration.0,
        ),
        (83, "seed-runtime", "source-rebind", &records.rebind.0),
        (
            97,
            "seed-runtime",
            "source-generation-start",
            &records.start.0,
        ),
        (98, "storage-target", "restart", &records.storage.0),
    ] {
        attempts[number - 1] = json!({"number":number,"stage":stage,"mode":mode,
            "status":"passed","error_type":null,"result":descriptor});
    }
    attempts
}

#[test]
fn h97_continuation_ignores_an_external_missing_run_without_creating_files() {
    let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
    let directory =
        crate::recovery::fixture_control::portable_path(&root.path().canonicalize().unwrap());
    let run = directory.join("uncreated-run");
    assert_ne!(run, Path::new(RUN));
    let before = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert!(!run.try_exists().unwrap());
    let records = records();
    assert!(
        authorize(
            &crate::workspace::root_dir(),
            &run,
            &attempts(&records),
            None
        )
        .unwrap()
        .is_none()
    );
    assert!(!run.try_exists().unwrap());
    assert_eq!(
        before,
        fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    );
}

#[test]
fn h97_continuation_requires_the_exact_four_passed_records_in_the_98_item_prefix() {
    let records = records();
    let original = attempts(&records);
    assert!(validate_attempts(&original, &records).is_ok());
    for number in [80, 83, 97, 98] {
        for (field, value) in [
            ("number", json!(number + 1)),
            ("stage", json!("other-stage")),
            ("mode", json!("other-mode")),
            ("status", json!("failed")),
            ("error_type", json!("RustError")),
        ] {
            let mut changed = original.clone();
            changed[number - 1][field] = value;
            assert!(
                validate_attempts(&changed, &records).is_err(),
                "{number}.{field}"
            );
        }
        for (field, value) in [
            ("sha256", json!("0".repeat(64))),
            ("path", json!(Path::new(RUN).join("results/other.json"))),
            ("bytes", json!(124)),
        ] {
            let mut changed = original.clone();
            changed[number - 1]["result"][field] = value;
            assert!(
                validate_attempts(&changed, &records).is_err(),
                "{number}.result.{field}"
            );
        }
    }
    let mut swapped = original.clone();
    swapped.swap(79, 82);
    assert!(validate_attempts(&swapped, &records).is_err());
    assert!(validate_attempts(&original[..97], &records).is_err());
    let mut longer = original.clone();
    longer.push(json!({"number":99}));
    assert!(validate_attempts(&longer, &records).is_err());
    assert_eq!(original, attempts(&records));
}

#[test]
fn h97_continuation_preserves_registration_rebind_start_and_storage_inheritance() {
    let original = records();
    assert!(validate_inheritance(&original).is_ok());
    for (record, field, value) in [
        ("registration", "status", json!("other")),
        ("registration", "remote_writes", json!(1)),
        ("rebind", "status", json!("other")),
        ("rebind", "remote_writes", json!(1)),
        (
            "rebind",
            "source_registration",
            descriptor(79, REGISTRATION_SHA),
        ),
        ("rebind", "review_successor", json!({"different":true})),
        ("rebind", "current_storage", json!({"different":true})),
        ("start", "status", json!("other")),
        ("start", "generation_id", json!("g0098")),
        ("start", "remote_writes", json!(1)),
        (
            "start",
            "source_registration",
            descriptor(80, &"0".repeat(64)),
        ),
        ("start", "source_rebind", descriptor(82, REBIND_SHA)),
        ("start", "review_successor", json!({"different":true})),
        ("start", "current_storage", json!({"different":true})),
        ("storage", "status", json!("other")),
        ("storage", "attempt", json!(99)),
        ("storage", "side", json!("source")),
        ("storage", "request", json!({"different":true})),
        (
            "storage",
            "data_directory",
            json!("D:/synthetic/h97/other-data"),
        ),
        ("storage", "api_url", json!("http://127.0.0.1:24362")),
        ("storage", "console_url", json!("http://127.0.0.1:24363")),
    ] {
        let mut changed = records();
        let body = match record {
            "registration" => &mut changed.registration.1,
            "rebind" => &mut changed.rebind.1,
            "start" => &mut changed.start.1,
            "storage" => &mut changed.storage.1,
            _ => unreachable!(),
        };
        body[field] = value;
        assert!(validate_inheritance(&changed).is_err(), "{record}.{field}");
    }
    assert!(validate_inheritance(&original).is_ok());
}
