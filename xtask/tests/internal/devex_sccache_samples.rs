use serde_json::{Value, json};

use super::*;
use crate::devex::memory::MemoryEvidence;

fn sample(sequence: usize, peak: Option<u64>) -> SampleRecord {
    let mut memory = MemoryEvidence::windows_sccache_job();
    memory.steps.push(peak.map_or_else(
        || MemoryReading::unavailable("测试未取得峰值"),
        |peak_bytes| MemoryReading::Measured { peak_bytes },
    ));
    SampleRecord {
        memory,
        runtime: None,
        schema_version: 1,
        run_id: "paired-run".to_owned(),
        sequence,
        kind: if sequence == 0 {
            SampleKind::Warmup
        } else {
            SampleKind::Measurement
        },
        cache_state: CacheState::Warm,
        started_at: "2026-11-29T00:00:00Z".to_owned(),
        duration_ms: 1.0,
        cargo_invocations: None,
        ready_kind: None,
        status: SampleStatus::Passed,
        exit_code: Some(0),
        target_directory: "target".to_owned(),
        arm: None,
        pair: None,
        order: None,
        source_fingerprints: None,
        resource_gate_decision: None,
    }
}

fn raw_stats(hits: u64, misses: u64, probes: u64, compile_requests: u64) -> Value {
    json!({"stats": {
        "compile_requests": compile_requests,
        "cache_hits": {"counts": {"Rust": hits}},
        "cache_misses": {"counts": {"Rust": misses}},
        "requests_not_cacheable": probes + 1,
        "not_cached": {"missing input": probes, "crate type": 1},
        "cache_errors": {"counts": {}},
        "cache_timeouts": 0,
        "cache_read_errors": 0,
        "cache_write_errors": 0,
        "dist_errors": 0
    }, "cache_location": "本地"})
}

fn receipt(sample: &str, created: &str, peak: Option<u64>, stats: Value) -> Value {
    json!({
        "format_version": 1,
        "run_id": "paired-run",
        "sample": sample,
        "server_pid": 7,
        "server_created_100ns": created,
        "peak_bytes": peak,
        "stats": stats
    })
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

#[test]
fn sample_stats_exclude_warmup_and_keep_failed_measurement_counts() {
    let directory = tempfile::tempdir().unwrap();
    let mut warmup = sample(0, Some(80));
    warmup.arm = Some(PairedArm::Candidate);
    let mut first = sample(1, Some(100));
    first.arm = warmup.arm;
    first.pair = Some(1);
    first.order = Some(2);
    let mut failed = sample(2, None);
    failed.arm = warmup.arm;
    failed.pair = Some(2);
    failed.order = Some(3);
    failed.status = SampleStatus::Failed;
    failed.exit_code = Some(1);

    for (label, created, peak, stats) in [
        ("warmup", "100", Some(80), raw_stats(50, 0, 2, 60)),
        (
            "candidate-pair-001-order-002",
            "101",
            Some(100),
            raw_stats(3, 0, 2, 6),
        ),
        (
            "candidate-pair-002-order-003",
            "102",
            None,
            raw_stats(0, 1, 1, 3),
        ),
    ] {
        write_json(
            &directory.path().join(format!("{label}.json")),
            &receipt(label, created, peak, stats),
        );
    }

    let (total, daemons) = read_sample_delta(directory.path(), &[warmup, first, failed]).unwrap();
    assert_eq!(daemons, BTreeSet::from([(7, 100), (7, 101), (7, 102)]));
    assert_eq!(total.compile_requests, 9);
    assert_eq!((total.cache_hits, total.cache_misses), (3, 1));
    assert_eq!(total.hit_rate, Some(0.75));
    assert_eq!(total.not_cacheable, 5);
    assert_eq!(total.not_cacheable_control_probes, 3);
    assert_eq!(total.not_cacheable_compilations, 2);
}

#[test]
fn sample_stats_require_exact_receipt_binding_and_membership() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let record = sample(1, Some(100));
    let records = std::slice::from_ref(&record);
    let path = root.join("sample-001.json");
    let valid = receipt("sample-001", "101", Some(100), raw_stats(1, 0, 0, 2));
    assert!(read_sample_delta(root, records).is_err());

    for (field, wrong) in [
        ("format_version", json!(2)),
        ("run_id", json!("other-run")),
        ("sample", json!("sample-002")),
        ("server_pid", json!(0)),
        ("server_created_100ns", json!("")),
        ("server_created_100ns", json!("+101")),
        ("peak_bytes", json!(101)),
        ("unexpected", json!(true)),
    ] {
        let mut wrong_document = valid.clone();
        wrong_document[field] = wrong;
        write_json(&path, &wrong_document);
        assert!(read_sample_delta(root, records).is_err(), "{field}");
    }
    let mut missing_peak = valid.clone();
    missing_peak.as_object_mut().unwrap().remove("peak_bytes");
    write_json(&path, &missing_peak);
    assert!(read_sample_delta(root, records).is_err());

    write_json(&path, &valid);
    assert!(read_sample_delta(root, records).is_ok());
    write_json(
        &root.join("sample-002.json"),
        &receipt("sample-002", "0101", Some(100), raw_stats(0, 1, 0, 2)),
    );
    assert!(read_sample_delta(root, records).is_err());
    assert!(
        read_sample_delta(root, &[record, sample(2, Some(100))])
            .unwrap_err()
            .to_string()
            .contains("重复使用 daemon")
    );
}

#[test]
fn sample_stats_reject_count_overflow_and_legacy_mixing() {
    let directory = tempfile::tempdir().unwrap();
    let run = directory.path();
    let samples = run.join("sccache-samples");
    write_json(&run.join("sccache-before.json"), &raw_stats(0, 0, 0, 2));
    write_json(&run.join("sccache-after.json"), &raw_stats(1, 0, 0, 4));
    check_evidence_mode(run, &samples, false).unwrap();
    assert_eq!(read_legacy_delta(run, true).unwrap().unwrap().cache_hits, 1);

    fs::create_dir(&samples).unwrap();
    assert!(check_evidence_mode(run, &samples, true).is_err());
    assert!(check_evidence_mode(run, &samples, false).is_err());
    for (label, created, stats) in [
        ("sample-001", "100", raw_stats(u64::MAX, 0, 0, 1)),
        ("sample-002", "101", raw_stats(1, 0, 0, 1)),
    ] {
        write_json(
            &samples.join(format!("{label}.json")),
            &receipt(label, created, Some(100), stats),
        );
    }
    assert!(
        read_sample_delta(&samples, &[sample(1, Some(100)), sample(2, Some(100))])
            .unwrap_err()
            .to_string()
            .contains("溢出")
    );
}

#[test]
fn sample_stats_formal_pair_requires_one_passed_warmup_per_arm() {
    let mut baseline = sample(0, Some(80));
    baseline.arm = Some(PairedArm::Baseline);
    let mut candidate = sample(0, Some(80));
    candidate.arm = Some(PairedArm::Candidate);
    let mut failed = candidate.clone();
    failed.status = SampleStatus::Failed;
    failed.exit_code = Some(1);
    let baseline_daemons = BTreeSet::from([(7, 100)]);
    let candidate_daemons = BTreeSet::from([(8, 101)]);
    let compare = |candidate: &[SampleRecord]| {
        validate_pair(
            (std::slice::from_ref(&baseline), Some(&baseline_daemons)),
            (candidate, Some(&candidate_daemons)),
        )
    };

    assert!(compare(std::slice::from_ref(&candidate)).is_ok());
    assert!(compare(&[]).is_err());
    assert!(compare(&[failed]).is_err());
    assert!(compare(&[candidate.clone(), candidate]).is_err());
    assert!(validate_pair((&[], None), (&[], None)).is_ok());
}

#[test]
fn sample_stats_formal_pair_rejects_only_repeated_complete_daemon_identity() {
    let mut baseline = sample(0, Some(80));
    baseline.arm = Some(PairedArm::Baseline);
    let mut candidate = sample(0, Some(80));
    candidate.arm = Some(PairedArm::Candidate);
    let baseline_daemons = BTreeSet::from([(7, 100)]);
    let compare = |candidate_daemons: &SampleDaemons| {
        validate_pair(
            (std::slice::from_ref(&baseline), Some(&baseline_daemons)),
            (std::slice::from_ref(&candidate), Some(candidate_daemons)),
        )
    };

    assert!(compare(&BTreeSet::from([(7, 101)])).is_ok());
    assert!(compare(&BTreeSet::from([(8, 100)])).is_ok());
    assert!(
        compare(&BTreeSet::from([(7, 100), (7, 101)]))
            .unwrap_err()
            .to_string()
            .contains("两侧重复使用")
    );
}
