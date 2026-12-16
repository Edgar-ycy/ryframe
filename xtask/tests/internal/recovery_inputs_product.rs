use std::{fs, path::PathBuf};

use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use super::cli::{RestoreInputSide, RestoreSources};
use super::recovery_inputs_fixture::Fixture;
use super::recovery_inputs_support::{binding, capture_target_plan, read_value, utc_z};
use crate::{recovery::inputs::product, utc_timestamp::rfc3339};

#[test]
fn measurement_bindings_need_exclusive_output_and_registration() {
    let fixture = Fixture::new();
    let out = fixture.root.join("measurement-bindings.json");
    let reference = fixture.reference_plan.to_str().unwrap();
    let args = [
        "check",
        "recovery",
        "inputs",
        "measurement-bindings",
        "--reference-plan",
        reference,
        "--target-plan",
        fixture.arm_input.to_str().unwrap(),
        "--backup-receipt",
        fixture.backup_receipt.to_str().unwrap(),
        "--runtime-registration",
        fixture.fresh_verify.to_str().unwrap(),
        "--output",
        out.to_str().unwrap(),
        "--write",
    ];
    let parse =
        |args: &[&str]| crate::cli::parse(args.iter().map(|arg| (*arg).to_owned()).collect());
    let continuation = |values: &[&str]| {
        let crate::cli::Command::Check(crate::cli::CheckCommand::Recovery(
            crate::cli::RecoveryCommand::Inputs(
                crate::cli::RecoveryInputsCommand::MeasurementBindings(selected),
            ),
        )) = parse(values).unwrap().command
        else {
            panic!("expected measurement-bindings")
        };
        selected
    };
    assert_eq!(continuation(&args).continuation, None);
    let sha = super::recovery_inputs_support::file_sha(&fixture.reference_plan);
    let pair = [
        "--continuation-result",
        reference,
        "--continuation-sha256",
        sha.as_str(),
    ];
    let resumed = [args.as_slice(), &pair].concat();
    assert_eq!(
        continuation(&resumed).continuation,
        Some((fixture.reference_plan.clone(), sha.clone()))
    );
    let review = ["--review-expired-registration"];
    assert!(!continuation(&resumed).review_expired_registration);
    assert!(continuation(&[resumed.as_slice(), &review].concat()).review_expired_registration);
    for invalid in [
        [args.as_slice(), &review].concat(),
        [resumed.as_slice(), &review, &review].concat(),
        [&args[..args.len() - 1], &pair].concat(),
        [&args[..12], &pair].concat(),
        [resumed.as_slice(), &["--approval", reference]].concat(),
        [args.as_slice(), &pair[..2]].concat(),
        [args.as_slice(), &pair[2..]].concat(),
        [resumed.as_slice(), &pair[..2]].concat(),
        [resumed.as_slice(), &pair[2..]].concat(),
    ] {
        assert!(parse(&invalid).is_err());
    }
    let relative = fixture
        .reference_plan
        .strip_prefix(super::workspace::root_dir())
        .unwrap()
        .to_str()
        .unwrap();
    let mut bad_path = resumed;
    for invalid in [
        relative,
        out.to_str().unwrap(),
        fixture.root.to_str().unwrap(),
    ] {
        bad_path[args.len() + 1] = invalid;
        assert!(parse(&bad_path).is_err());
    }
    for invalid in [
        "a".repeat(63),
        "0".repeat(65),
        "A".repeat(64),
        "g".repeat(64),
    ] {
        assert!(parse(&[args.as_slice(), &pair[..3], &[invalid.as_str()]].concat()).is_err());
    }
    let mut bindings = args;
    bindings[3] = "bindings";
    bindings[10] = "--record";
    assert!(parse(&bindings).is_ok());
    assert!(parse(&[bindings.as_slice(), &pair].concat()).is_err());
    assert!(parse(&args[..args.len() - 1]).is_err());
    assert!(parse(&args[..12]).is_err());
    assert!(parse(&[&args[..10], &args[12..]].concat()).is_err());
    for extra in [
        ["--record", reference],
        ["--runtime-registration", reference],
    ] {
        assert!(parse(&[args.as_slice(), &extra].concat()).is_err());
    }
    let mut legacy = args;
    legacy[3] = "bindings";
    assert!(parse(&legacy).is_err());
    assert!(!out.exists());
}

#[test]
fn independent_b1_product_rejects_wrong_side_or_envelope_before_reading_arm() {
    let fixture = Fixture::new();
    let mut options = fixture.product_options(None);
    options.reference_plan = fixture.root.join("independent-reference.json");
    options.arm_input = fixture.root.join("must-not-read-arm.json");
    let mut envelope = json!({
        "format_version":1, "kind":"restore-reference-independent-b1-plan",
        "reference_plan":fixture.reference_value, "arm_input":null, "source_export":null,
    });

    for (side, target_side, extra, version, diagnostic) in [
        (
            RestoreInputSide::Base,
            "candidate",
            false,
            1,
            "只允许 candidate",
        ),
        (
            RestoreInputSide::Candidate,
            "base",
            false,
            1,
            "只允许 candidate",
        ),
        (
            RestoreInputSide::Candidate,
            "candidate",
            true,
            1,
            "独立 B1 参考计划封装",
        ),
        (
            RestoreInputSide::Candidate,
            "candidate",
            false,
            2,
            "封装类型或版本无效",
        ),
    ] {
        options.side = side;
        envelope["reference_plan"]["target_side"] = json!(target_side);
        envelope["format_version"] = json!(version);
        if extra {
            envelope["unregistered"] = json!(true);
        } else {
            envelope.as_object_mut().unwrap().remove("unregistered");
        }
        fs::write(
            &options.reference_plan,
            serde_json::to_vec(&envelope).unwrap(),
        )
        .unwrap();
        let error = product::build(&fixture.backend, &options)
            .unwrap_err()
            .to_string();
        assert!(error.contains(diagnostic), "{error}");
    }
}

#[test]
fn candidate_sources_require_independent_reference_and_exclusive_cli_selection() {
    let fixture = Fixture::new();
    let mut options = fixture.product_options(None);
    options.sources = RestoreSources::Candidate(fixture.comparison_sources.clone());
    assert!(
        product::build(&fixture.backend, &options)
            .unwrap_err()
            .to_string()
            .contains("必须使用独立参考计划")
    );

    let strings = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
    let plan = fixture.reference_plan.to_str().unwrap();
    let source = fixture.comparison_sources.to_str().unwrap();
    let backup = fixture.backup_receipt.to_str().unwrap();
    let fresh = fixture.fresh_verify.to_str().unwrap();
    let arm = fixture.arm_input.to_str().unwrap();
    let inputs = [
        "check",
        "recovery",
        "inputs",
        "product",
        "--reference-plan",
        plan,
        "--backup-receipt",
        backup,
        "--arm-input",
        arm,
        "--fresh-target-verify",
        fresh,
        "--side",
        "candidate",
        "--id",
        &options.id,
        "--fault-at",
        &options.fault_at,
    ];
    assert!(crate::cli::parse(strings(&inputs)).is_err());
    let candidate = [inputs.as_slice(), &["--candidate-sources", source]].concat();
    let parsed = crate::cli::parse(strings(&candidate)).unwrap();
    let crate::cli::Command::Check(crate::cli::CheckCommand::Recovery(
        crate::cli::RecoveryCommand::Inputs(crate::cli::RecoveryInputsCommand::Product(parsed)),
    )) = parsed.command
    else {
        panic!("独立候选没有解析为产品计划");
    };
    assert_eq!(parsed.sources, options.sources);
    let mixed = [candidate.as_slice(), &["--comparison-sources", source]].concat();
    assert!(
        crate::cli::parse(strings(&mixed))
            .unwrap_err()
            .to_string()
            .contains("不能同时指定")
    );
}

#[test]
fn saved_product_plan_rejects_substituted_fields_and_database_order() {
    let fixture = Fixture::new();
    assert_eq!(
        capture(&fixture, &fixture.product_value).unwrap()["product_plan"],
        fixture.product_value
    );
    let mut reversed = fixture.product_value["databases"]
        .as_array()
        .unwrap()
        .clone();
    reversed.reverse();
    for (pointer, value, diagnostic) in [
        ("/frontend_sha", json!("e".repeat(40)), "frontend_sha"),
        ("/backup_id", json!("other"), "backup_id"),
        ("/scope_id", json!("other"), "scope_id"),
        ("/object_prefix", json!("source-a/"), "object_prefix"),
        (
            "/object_endpoint",
            json!("http://127.0.0.1:19001"),
            "object_endpoint",
        ),
        (
            "/worker_ready_url",
            fixture.product_value["api_ready_url"].clone(),
            "worker_ready_url",
        ),
        (
            "/api_ready_url",
            json!("http://127.0.0.1:18888/readyz"),
            "api_ready_url",
        ),
        ("/databases/0/database", json!("other"), "databases"),
        (
            "/databases/0/server_uuid",
            json!("other-server"),
            "databases",
        ),
        ("/databases/0/target_key", json!("other"), "databases"),
        ("/databases", json!(reversed), "databases"),
    ] {
        let mut plan = fixture.product_value.clone();
        *plan.pointer_mut(pointer).unwrap() = value;
        let error = capture(&fixture, &plan).unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{pointer}: {error}");
    }
    for (pointer, label) in [("", "产品恢复计划"), ("/databases/0", "产品数据库")] {
        let mut plan = fixture.product_value.clone();
        plan.pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("extra".into(), json!(true));
        let error = capture(&fixture, &plan).unwrap_err().to_string();
        assert!(
            error.contains(label) && error.contains("未知字段"),
            "{pointer}: {error}"
        );
    }
}

#[test]
fn saved_product_plan_requires_the_exact_serialized_utc_fault_time() {
    let fixture = Fixture::new();
    let mut plan = fixture.product_value.clone();
    let anchor = OffsetDateTime::parse(plan["fault_at"].as_str().unwrap(), &Rfc3339)
        .unwrap()
        .to_offset(UtcOffset::UTC)
        - Duration::seconds(1);
    let whole = anchor.replace_nanosecond(0).unwrap();
    let whole_z = whole.format(&Rfc3339).unwrap();
    let second = whole_z.strip_suffix('Z').unwrap();
    for fault in [
        whole_z.clone(),
        format!("{second}.100Z"),
        format!("{second}.123450Z"),
    ] {
        let encoded = json!(fault);
        plan["fault_at"] = encoded.clone();
        let output = capture(&fixture, &plan).unwrap();
        assert_eq!(output["product_plan"]["fault_at"], encoded);
    }

    for (fault, diagnostic) in [
        (rfc3339(whole), "UTC Z"),
        (format!("{second}.1Z"), "Rust 原生"),
        (format!("{second}.100000Z"), "Rust 原生"),
        (format!("{second}.000Z"), "Rust 原生"),
        (format!("{second}.1234567Z"), "Rust 原生"),
        ("today".into(), "UTC Z"),
        ("2026-02-30T00:00:00Z".into(), "不是有效 UTC 时间"),
    ] {
        plan["fault_at"] = json!(fault);
        let error = capture(&fixture, &plan).unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{fault}: {error}");
    }
}

#[test]
fn saved_product_plan_rechecks_the_exact_recovery_point() {
    let fixture = Fixture::new();
    let mut receipt = read_value(&fixture.backup_receipt);
    let manifest_path = PathBuf::from(receipt["result"]["manifest"]["path"].as_str().unwrap());
    let mut manifest = read_value(&manifest_path);
    let original = OffsetDateTime::parse(manifest["captured_at"].as_str().unwrap(), &Rfc3339)
        .unwrap()
        .to_offset(UtcOffset::UTC);
    // 两个端点均落在过去，单独区分备份采集与 24 小时边界。
    let captured = original - Duration::hours(25);
    manifest["captured_at"] = json!(utc_z(captured));
    manifest["quiesced_at"] = json!(utc_z(captured));
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    receipt["result"]["manifest"] = binding(&manifest_path);
    fs::write(
        &fixture.backup_receipt,
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();

    let boundary = captured + Duration::hours(24);
    let mut plan = fixture.product_value.clone();
    for valid in [captured, boundary] {
        plan["fault_at"] = json!(utc_z(valid));
        assert_eq!(capture(&fixture, &plan).unwrap()["product_plan"], plan);
    }
    for invalid in [
        captured - Duration::microseconds(1),
        boundary + Duration::microseconds(1),
    ] {
        plan["fault_at"] = json!(utc_z(invalid));
        assert!(
            capture(&fixture, &plan)
                .unwrap_err()
                .to_string()
                .contains("24 小时")
        );
    }
    manifest["captured_at"] = json!(utc_z(original));
    manifest["quiesced_at"] = json!(utc_z(original));
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    receipt["result"]["manifest"] = binding(&manifest_path);
    fs::write(
        &fixture.backup_receipt,
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    let future = (OffsetDateTime::now_utc() + Duration::minutes(1))
        .replace_nanosecond(0)
        .unwrap();
    plan["fault_at"] = json!(utc_z(future));
    assert!(
        capture(&fixture, &plan)
            .unwrap_err()
            .to_string()
            .contains("未来")
    );
}

fn capture(fixture: &Fixture, value: &Value) -> crate::Result<Value> {
    fs::write(&fixture.product_plan, serde_json::to_vec_pretty(value)?).unwrap();
    capture_target_plan(
        &fixture.backend,
        &fixture.reference_plan,
        &fixture.backup_receipt,
        &fixture.comparison_sources,
        &fixture.arm_input,
        &fixture.fresh_verify,
        &fixture.product_plan,
    )
}
