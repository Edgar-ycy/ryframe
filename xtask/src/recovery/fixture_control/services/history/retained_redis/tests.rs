use super::{binding, verify_marker_authority, verify_marker_confirmation};
use crate::recovery::clone::native::{digest, json as json_io};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn write(path: &Path, value: &Value) -> Value {
    json_io::write_new(path, value).unwrap();
    binding(path).unwrap()
}

#[test]
fn authority_requires_the_exact_original_marker_contract() {
    let mut authority = json!({
        "format_version":1,"kind":"reference-fixture-retained-redis-authority",
        "inputs":{},"admission":{},
        "markers":{"ownership_key":"owner","ownership_value":"scope",
            "sentinel_key":"sentinel","sentinel_value":"original"}
    });
    let digest = digest::plan_hash(&authority["markers"]).unwrap();
    verify_marker_authority(&authority, &digest).unwrap();
    authority["markers"]["sentinel_value"] = json!("different");
    assert!(verify_marker_authority(&authority, &digest).is_err());
    authority["markers"]["sentinel_value"] = json!("original");
    authority["unexpected"] = json!(true);
    assert!(verify_marker_authority(&authority, &digest).is_err());
}

#[cfg(windows)]
#[test]
fn admission_requires_a_valid_proof_from_the_original_reboot_window() {
    let record = |boot: u64| {
        let seconds = i64::try_from(boot / 10_000_000).unwrap() - 11_644_473_600;
        let nanos = u32::try_from((boot % 10_000_000 / 10) * 1_000).unwrap();
        let encoded =
            crate::utc_timestamp::rfc3339_seconds_or_micros_from_order_key((seconds, nanos))
                .unwrap();
        json!({"format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
            "margin_seconds":300,"observed_ticks":boot + 36_000_000_000,
            "uptime_ticks":36_000_000_000_u64,"boot_ticks":boot,"boot_time":encoded})
    };
    let boot = 130_000_000_000_000_019;
    let original = record(boot);
    let within = record(boot + 600_000_000);
    super::verify_boot(&original, &within).unwrap();
    assert!(super::verify_boot(&original, &record(boot + 600_000_001)).is_err());
    let mut invalid = within;
    invalid["source"] = json!("/proc/stat");
    assert!(super::verify_boot(&original, &invalid).is_err());
}

#[test]
fn restored_markers_require_exact_intent_and_two_writes() {
    let run = tempfile::tempdir().unwrap();
    let root = run.path().join("lifecycle-0030");
    fs::create_dir(&root).unwrap();
    let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
    let contract = "a".repeat(64);
    let authority = json!({"path": root.join("retained-redis-authority.json"),
        "bytes":90,"sha256":"b".repeat(64)});
    let intent = write(
        &root.join("marker-intent.json"),
        &json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
            "authority":authority,"process":current["process"],"run_id":current["redis"]["run_id"],
            "contract_sha256":contract,"before":"empty"
        }),
    );
    let after = write(
        &root.join("markers-after.json"),
        &json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
            "intent":intent,"process":current["process"],"run_id":current["redis"]["run_id"],
            "contract_sha256":contract,"before":"empty","after":"exact"
        }),
    );
    let successor = json!({"authority":authority,"markers_after":after});
    let validate = |current: &Value, count: u32| {
        verify_marker_confirmation(
            run.path(),
            &root,
            &successor,
            current,
            &contract,
            &json!(count),
        )
    };
    validate(&current, 2).unwrap();
    assert!(validate(&current, 0).is_err());
    let mut foreign = current.clone();
    foreign["redis"]["run_id"] = json!("foreign");
    assert!(validate(&foreign, 2).is_err());
    fs::write(root.join("marker-intent.json"), b"{}").unwrap();
    assert!(validate(&current, 2).is_err());
}

#[test]
fn retained_markers_require_zero_writes_and_no_intent_file() {
    let run = tempfile::tempdir().unwrap();
    let root = run.path().join("lifecycle-0030");
    fs::create_dir(&root).unwrap();
    let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
    let contract = "a".repeat(64);
    let after = write(
        &root.join("markers-after.json"),
        &json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
            "intent":null,"process":current["process"],"run_id":current["redis"]["run_id"],
            "contract_sha256":contract,"before":"retained","after":"exact"
        }),
    );
    let successor = json!({"markers_after":after});
    let validate = |count: u32| {
        verify_marker_confirmation(
            run.path(),
            &root,
            &successor,
            &current,
            &contract,
            &json!(count),
        )
    };
    validate(0).unwrap();
    assert!(validate(2).is_err());
    fs::write(root.join("marker-intent.json"), b"{}").unwrap();
    assert!(validate(0).is_err());
}
