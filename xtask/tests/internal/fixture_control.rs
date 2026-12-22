use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

#[path = "../unit/recovery/fixture_control/secret_files.rs"]
mod secret_files;
#[path = "fixture_control_successor.rs"]
mod successor;

use super::{
    cli::{
        CheckCommand, Command, FIXTURE_CONTROL_USAGE, FixtureArtifactCommand,
        FixtureControlCommand, FixtureEnvironmentCommand, FixtureRequestCommand,
        FixtureRetentionCommand, FixtureReviewCommand, FixtureSecretCredential,
        FixtureServicesCommand, FixtureSourcePairCommand, RecoveryCommand, parse,
    },
    workspace::root_dir,
};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    directory: PathBuf,
    input: PathBuf,
    input_two: PathBuf,
    controlled_dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = root_dir().join(".local-tests").join(format!(
            "xtask-fixture-control-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory).unwrap();
        let input = directory.join("input one.json");
        let input_two = directory.join("input two.json");
        fs::write(&input, b"{}\n").unwrap();
        fs::write(&input_two, b"{}\n").unwrap();
        let controlled_dir = directory.join("controlled directory");
        fs::create_dir(&controlled_dir).unwrap();
        Self {
            directory,
            input,
            input_two,
            controlled_dir,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn input_options(&self) -> Vec<String> {
        vec![
            "--review".to_owned(),
            text(&self.input),
            "--execution-source".to_owned(),
            text(&self.input_two),
            "--maintenance-build".to_owned(),
            text(&self.input),
        ]
    }

    fn retention_options(&self) -> Vec<String> {
        vec![
            "--runtime-dir".to_owned(),
            text(&self.controlled_dir),
            "--tenant".to_owned(),
            "tenant-0123abcd".to_owned(),
            "--migration".to_owned(),
            "9223372036854775807".to_owned(),
        ]
    }

    fn generation_options(&self) -> Vec<String> {
        vec![
            "--successor".to_owned(),
            text(&self.input),
            "--source-backend".to_owned(),
            text(&root_dir()),
            "--expected-head".to_owned(),
            "a".repeat(40),
            "--backend-build".to_owned(),
            text(&self.input),
            "--maintenance-build".to_owned(),
            text(&self.input_two),
            "--source-environment".to_owned(),
            text(&self.input),
            "--id".to_owned(),
            "source-r24".to_owned(),
            "--config-dir".to_owned(),
            text(&root_dir().join("config")),
        ]
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.directory.exists() {
            fs::remove_dir_all(&self.directory).unwrap();
        }
    }
}

fn text(value: &Path) -> String {
    value.to_str().unwrap().to_owned()
}

fn words(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

fn parse_control(arguments: Vec<String>) -> Result<FixtureControlCommand, super::cli::CliError> {
    parse(arguments).map(|cli| match cli.command {
        Command::Check(CheckCommand::Recovery(RecoveryCommand::FixtureControl(command))) => {
            *command
        }
        _ => panic!("公开请求没有解析为 fixture control 类型"),
    })
}

fn command(domain: &str, operation: Option<&str>, values: Vec<String>) -> Vec<String> {
    let mut arguments = words(&["check", "recovery", "fixture", domain]);
    if let Some(operation) = operation {
        arguments.push(operation.to_owned());
    }
    arguments.extend(values);
    arguments
}

#[test]
fn parses_artifact_operations_and_serializes_job_id_as_text() {
    let fixture = Fixture::new();
    let receipt = fixture.path("artifact receipt.json");
    let snapshot = parse_control(command(
        "artifact",
        Some("snapshot"),
        vec![
            "--runtime-dir".to_owned(),
            text(&fixture.controlled_dir),
            "--job-id".to_owned(),
            "9223372036854775807".to_owned(),
            "--receipt".to_owned(),
            text(&receipt),
        ],
    ))
    .unwrap();
    assert!(matches!(
        snapshot,
        FixtureControlCommand::Artifact(FixtureArtifactCommand::Snapshot(_))
    ));
    let FixtureControlCommand::Artifact(FixtureArtifactCommand::Snapshot(options)) = &snapshot
    else {
        panic!("应为原生快照");
    };
    assert_eq!(options.job_id, i64::MAX);
    assert_eq!(options.runtime_dir, fixture.controlled_dir);
    assert_eq!(options.receipt, receipt);
    assert!(options.restore.is_none());

    fs::write(&receipt, b"{}\n").unwrap();
    let verify = parse_control(command(
        "artifact",
        Some("verify-deleted"),
        vec![
            "--runtime-dir".to_owned(),
            text(&fixture.controlled_dir),
            "--job-id".to_owned(),
            "1".to_owned(),
            "--receipt".to_owned(),
            text(&receipt),
        ],
    ))
    .unwrap();
    assert!(matches!(
        verify,
        FixtureControlCommand::Artifact(FixtureArtifactCommand::VerifyDeleted(options)) if options.restore.is_none()
    ));
}

#[test]
fn artifact_restore_requires_two_distinct_existing_inputs_for_both_operations() {
    let fixture = Fixture::new();
    let alias = fixture.path("same-file.json");
    fs::hard_link(&fixture.input, &alias).unwrap();
    let receipt = fixture.path("receipt.json");
    for operation in ["snapshot", "verify-deleted"] {
        if operation == "verify-deleted" {
            fs::write(&receipt, b"{}").unwrap();
        }
        let parse_pair = |extra: &[String]| {
            let mut values = vec![
                "--runtime-dir".into(),
                text(&fixture.controlled_dir),
                "--job-id".into(),
                "123".into(),
                "--receipt".into(),
                text(&receipt),
            ];
            values.extend_from_slice(extra);
            parse_control(command("artifact", Some(operation), values))
        };
        let pair = vec![
            "--restore-runtime".into(),
            text(&fixture.input),
            "--target-plan".into(),
            text(&fixture.input_two),
        ];
        let options = match parse_pair(&pair).unwrap() {
            FixtureControlCommand::Artifact(FixtureArtifactCommand::Snapshot(options))
                if operation == "snapshot" =>
            {
                options
            }
            FixtureControlCommand::Artifact(FixtureArtifactCommand::VerifyDeleted(options))
                if operation == "verify-deleted" =>
            {
                options
            }
            _ => panic!("未按指定操作解析恢复产物"),
        };
        assert_eq!(
            options.restore,
            Some((fixture.input.clone(), fixture.input_two.clone()))
        );
        for one in pair.as_chunks::<2>().0 {
            assert!(parse_pair(one).is_err());
            assert!(parse_pair(&[pair.as_slice(), one].concat()).is_err());
        }
        for (index, path) in [
            (1, fixture.path("missing")),
            (3, fixture.controlled_dir.clone()),
            (3, fixture.input.clone()),
            (3, alias.clone()),
        ] {
            let mut invalid = pair.clone();
            invalid[index] = text(&path);
            assert!(parse_pair(&invalid).is_err());
        }
    }
}

#[test]
fn rejects_invalid_artifact_identifiers_writes_and_path_contracts() {
    let fixture = Fixture::new();
    let base = vec![
        "--runtime-dir".to_owned(),
        text(&fixture.controlled_dir),
        "--job-id".to_owned(),
        "123".to_owned(),
        "--receipt".to_owned(),
        text(&fixture.path("new receipt.json")),
    ];
    for job_id in ["0", "01", "-1", "9223372036854775808", "not-an-id"] {
        let mut values = base.clone();
        values[3] = job_id.to_owned();
        assert!(
            parse_control(command("artifact", Some("snapshot"), values)).is_err(),
            "{job_id}"
        );
    }
    for suffix in [
        vec!["--write".to_owned()],
        vec!["--job-id".to_owned(), "124".to_owned()],
        vec!["--unknown".to_owned(), "value".to_owned()],
    ] {
        let mut values = base.clone();
        values.extend(suffix);
        assert!(parse_control(command("artifact", Some("snapshot"), values)).is_err());
    }
    let mut relative = base.clone();
    relative[1] = "relative runtime".to_owned();
    assert!(parse_control(command("artifact", Some("snapshot"), relative)).is_err());
    let mut missing_receipt = base.clone();
    missing_receipt[5] = text(&fixture.path("missing receipt.json"));
    assert!(parse_control(command("artifact", Some("verify-deleted"), missing_receipt,)).is_err());
    let mut existing_snapshot_receipt = base;
    existing_snapshot_receipt[5] = text(&fixture.input);
    assert!(
        parse_control(command(
            "artifact",
            Some("snapshot"),
            existing_snapshot_receipt,
        ))
        .is_err()
    );
    assert!(parse_control(command("artifact", Some("snapshot"), Vec::new())).is_err());
}

#[test]
fn parses_retention_operations_and_write_authorization() {
    let fixture = Fixture::new();
    for (operation, expected_write) in [
        ("inspect", false),
        ("hold-copy", false),
        ("plan-history", false),
        ("verify-cleaned", false),
        ("export-backup", true),
    ] {
        let mut values = fixture.retention_options();
        if expected_write {
            values.push("--write".to_owned());
        }
        let command = parse_control(command("retention", Some(operation), values)).unwrap();
        assert!(matches!(
            command,
            FixtureControlCommand::Retention(FixtureRetentionCommand::Inspect(_))
                | FixtureControlCommand::Retention(FixtureRetentionCommand::HoldCopy(_))
                | FixtureControlCommand::Retention(FixtureRetentionCommand::PlanHistory(_))
                | FixtureControlCommand::Retention(FixtureRetentionCommand::VerifyCleaned(_))
                | FixtureControlCommand::Retention(FixtureRetentionCommand::ExportBackup(_))
        ));
        assert_eq!(command.operation(), operation);
        assert_eq!(command.writes(), expected_write);
    }

    let mut historical = fixture.retention_options();
    historical.extend([
        "--plan-sha256".to_owned(),
        "a".repeat(64),
        "--write".to_owned(),
    ]);
    let command =
        parse_control(command("retention", Some("historical-expired"), historical)).unwrap();
    assert!(matches!(
        command,
        FixtureControlCommand::Retention(FixtureRetentionCommand::HistoricalExpired { .. })
    ));
    let FixtureControlCommand::Retention(FixtureRetentionCommand::HistoricalExpired {
        options,
        plan_sha256,
    }) = command
    else {
        panic!("应为原生保留期操作");
    };
    assert_eq!(options.migration, i64::MAX);
    assert_eq!(plan_sha256, "a".repeat(64));
}

#[test]
fn retention_rejects_ambiguous_unsafe_or_incomplete_arguments() {
    let fixture = Fixture::new();
    let common = fixture.retention_options();
    let mut cases = Vec::new();
    cases.push(command(
        "retention",
        Some("historical-expired"),
        common.clone(),
    ));
    cases.push(command("retention", Some("export-backup"), common.clone()));
    let mut readonly_write = common.clone();
    readonly_write.push("--write".to_owned());
    cases.push(command("retention", Some("inspect"), readonly_write));
    let mut unrelated_sha = common.clone();
    unrelated_sha.extend(["--plan-sha256".to_owned(), "a".repeat(64)]);
    cases.push(command("retention", Some("plan-history"), unrelated_sha));
    for tenant in ["tenant-0123ABCd", "tenant-0123abc", "other-0123abcd"] {
        let mut values = common.clone();
        values[3] = tenant.to_owned();
        cases.push(command("retention", Some("inspect"), values));
    }
    for migration in ["0", "01", "-1", "9223372036854775808", "invalid"] {
        let mut values = common.clone();
        values[5] = migration.to_owned();
        cases.push(command("retention", Some("inspect"), values));
    }
    for digest in ["a".repeat(63), "A".repeat(64), "g".repeat(64)] {
        let mut values = common.clone();
        values.extend(["--plan-sha256".to_owned(), digest, "--write".to_owned()]);
        cases.push(command("retention", Some("historical-expired"), values));
    }
    let mut duplicate = common.clone();
    duplicate.extend(["--migration".to_owned(), "2".to_owned()]);
    cases.push(command("retention", Some("inspect"), duplicate));
    let mut unknown = common.clone();
    unknown.extend(["--unknown".to_owned(), "value".to_owned()]);
    cases.push(command("retention", Some("inspect"), unknown));
    let mut relative = common;
    relative[1] = "relative-runtime".to_owned();
    cases.push(command("retention", Some("inspect"), relative));
    cases.push(command(
        "retention",
        Some("destroy"),
        vec!["--help".to_owned()],
    ));
    cases.push(command("retention", Some("inspect"), Vec::new()));
    for arguments in cases {
        assert!(parse_control(arguments.clone()).is_err(), "{arguments:?}");
    }

    assert!(matches!(
        parse_control(command("retention", Some("--help"), Vec::new())).unwrap(),
        FixtureControlCommand::Retention(FixtureRetentionCommand::Help)
    ));
    assert!(matches!(
        parse_control(command(
            "retention",
            Some("historical-expired"),
            vec!["--help".to_owned()],
        ))
        .unwrap(),
        FixtureControlCommand::Retention(FixtureRetentionCommand::Help)
    ));
}

#[test]
fn parses_every_environment_operation_into_typed_requests() {
    let fixture = Fixture::new();
    let plan = parse_control(command(
        "environment",
        Some("plan"),
        fixture.input_options(),
    ))
    .unwrap();
    assert!(matches!(
        plan,
        FixtureControlCommand::Environment(FixtureEnvironmentCommand::Plan(_))
    ));
    assert!(!plan.writes());
    let mut retired = fixture.input_options();
    retired[2] = "--fixture".to_owned();
    assert!(parse_control(command("environment", Some("plan"), retired)).is_err());

    let mut prepare = fixture.input_options();
    prepare.extend([
        "--output".to_owned(),
        text(&fixture.path("new environment")),
        "--secrets-dir".to_owned(),
        text(&fixture.controlled_dir),
        "--write".to_owned(),
    ]);
    let prepare = parse_control(command("environment", Some("prepare"), prepare)).unwrap();
    assert!(matches!(
        prepare,
        FixtureControlCommand::Environment(FixtureEnvironmentCommand::Prepare { .. })
    ));

    let cases = [
        (
            "review",
            vec![
                "--review".to_owned(),
                text(&fixture.input),
                "--output".to_owned(),
                text(&fixture.path("review.json")),
                "--write".to_owned(),
            ],
        ),
        (
            "bootstrap-secrets",
            vec![
                "--source-fixture".to_owned(),
                text(&fixture.input),
                "--source-secrets".to_owned(),
                text(&fixture.controlled_dir),
                "--fixture".to_owned(),
                text(&fixture.input_two),
                "--write".to_owned(),
            ],
        ),
    ];
    for (operation, values) in cases {
        let parsed = parse_control(command("environment", Some(operation), values)).unwrap();
        assert!(matches!(parsed, FixtureControlCommand::Environment(_)));
    }

    let output = fixture.path("new secrets");
    let mut fields = vec![
        "--execution-source".into(),
        text(&fixture.input),
        "--mysql-client".into(),
        text(&fixture.input),
        "--output".into(),
        text(&output),
    ];
    assert!(
        parse_control(command(
            "environment",
            Some("measurement-secrets"),
            fields.clone()
        ))
        .is_err()
    );
    fields.push("--write".into());
    assert!(matches!(
        parse_control(command("environment", Some("measurement-secrets"), fields)).unwrap(),
        FixtureControlCommand::Environment(FixtureEnvironmentCommand::MeasurementSecrets { .. })
    ));
    for (choice, credential, secrets_dir) in [
        (None, FixtureSecretCredential::Administrator, None),
        (
            Some("administrator"),
            FixtureSecretCredential::Administrator,
            None,
        ),
        (
            Some("jwt"),
            FixtureSecretCredential::Jwt,
            Some(fixture.controlled_dir.clone()),
        ),
    ] {
        let mut values = vec![
            "--fixture".to_owned(),
            text(&fixture.input),
            "--output".to_owned(),
            text(&output),
            "--write".to_owned(),
        ];
        if let Some(choice) = choice {
            values.extend(["--credential".to_owned(), choice.to_owned()]);
        }
        if let Some(directory) = &secrets_dir {
            values.extend(["--secrets-dir".to_owned(), text(directory)]);
        }
        let parsed = parse_control(command("environment", Some("rotate-secrets"), values)).unwrap();
        assert!(matches!(
            parsed,
            FixtureControlCommand::Environment(FixtureEnvironmentCommand::RotateSecrets {
                fixture: actual_fixture, output: actual_output,
                credential: actual_credential, secrets_dir: actual_secrets_dir
            }) if actual_fixture == fixture.input && actual_output == output
                && actual_credential == credential && actual_secrets_dir == secrets_dir
        ));
    }
}

#[test]
fn parses_review_operations() {
    let fixture = Fixture::new();
    let review = vec![
        "--template".to_owned(),
        text(&fixture.input),
        "--execution-source".to_owned(),
        text(&fixture.input_two),
        "--future-root".to_owned(),
        text(&fixture.path("future root")),
        "--id".to_owned(),
        "r24-current".to_owned(),
        "--api-port".to_owned(),
        "18230".to_owned(),
        "--worker-port".to_owned(),
        "19230".to_owned(),
        "--frontend-port".to_owned(),
        "4200".to_owned(),
        "--rustfs-api-port".to_owned(),
        "29210".to_owned(),
        "--rustfs-console-port".to_owned(),
        "29211".to_owned(),
        "--redis-port".to_owned(),
        "16391".to_owned(),
        "--output".to_owned(),
        text(&fixture.path("renewed review.json")),
        "--write".to_owned(),
    ];
    assert!(matches!(
        parse_control(command("review", None, review.clone())).unwrap(),
        FixtureControlCommand::Review(FixtureReviewCommand::Renew(_))
    ));
    assert!(matches!(
        parse_control(command("review", Some("candidate"), review.clone())).unwrap(),
        FixtureControlCommand::Review(FixtureReviewCommand::Candidate(_))
    ));
    let mut measurement = review.clone();
    measurement.extend(
        [
            "--mysql-port",
            "54521",
            "--mysql-server-uuid",
            "c958462e-fd82-450b-9579-75d354082541",
            "--secrets-dir",
        ]
        .map(str::to_owned),
    );
    measurement.push(text(&fixture.controlled_dir));
    let parse_measurement = |values| parse_control(command("review", Some("measurement"), values));
    assert!(matches!(parse_measurement(measurement.clone()).unwrap(),
        FixtureControlCommand::Review(FixtureReviewCommand::Measurement(_, db)) if db.port==54521 && db.secrets_dir==fixture.controlled_dir && db.registered_databases.is_none()));
    let flag = "--registered-databases".to_owned();
    let mut registered = measurement.clone();
    registered.extend([flag.clone(), text(&fixture.input)]);
    assert!(matches!(parse_measurement(registered.clone()).unwrap(),
        FixtureControlCommand::Review(FixtureReviewCommand::Measurement(_, db)) if db.registered_databases.as_ref()==Some(&fixture.input)));
    registered.extend([flag.clone(), text(&fixture.input_two)]);
    assert!(parse_measurement(registered).is_err());
    let mut invalid = measurement.clone();
    invalid.extend([flag.clone(), text(&fixture.controlled_dir)]);
    assert!(parse_measurement(invalid).is_err());
    let mut other = review.clone();
    other.extend([flag, text(&fixture.input)]);
    assert!(parse_control(command("review", Some("candidate"), other.clone())).is_err());
    assert!(parse_control(command("review", None, other)).is_err());
    assert!(parse_control(command("review", Some("candidate"), measurement.clone())).is_err());
    for flag in [
        "--mysql-port",
        "--mysql-server-uuid",
        "--secrets-dir",
        "--write",
    ] {
        let mut missing = measurement.clone();
        let index = missing.iter().position(|item| item == flag).unwrap();
        missing.drain(index..index + if flag == "--write" { 1 } else { 2 });
        assert!(parse_measurement(missing).is_err());
    }
    for (flag, value) in [
        ("--mysql-port", "18230"),
        ("--mysql-port", "0"),
        (
            "--mysql-server-uuid",
            "00000000-0000-0000-0000-000000000000",
        ),
        ("--mysql-server-uuid", "c958462efd82450b957975d354082541"),
    ] {
        let mut invalid = measurement.clone();
        let index = invalid.iter().position(|item| item == flag).unwrap();
        invalid[index + 1] = value.into();
        assert!(parse_measurement(invalid).is_err());
    }
    let mut contiguous = review;
    let worker_port = contiguous
        .iter()
        .position(|arg| arg == "--worker-port")
        .unwrap()
        + 1;
    contiguous[worker_port] = "18232".into();
    assert!(parse_control(command("review", None, contiguous.clone())).is_err());
    assert!(parse_control(command("review", Some("candidate"), contiguous.clone())).is_ok());
    contiguous[worker_port] = "18231".into();
    assert!(parse_control(command("review", Some("candidate"), contiguous)).is_err());

    let reconciled = vec![
        "--workspace".to_owned(),
        text(&fixture.controlled_dir),
        "--execution-source".to_owned(),
        text(&fixture.input_two),
        "--future-root".to_owned(),
        text(&fixture.path("successor runtime")),
        "--output".to_owned(),
        text(&fixture.path("successor review.json")),
    ];
    let preview = command("review", Some("after-reconcile"), reconciled.clone());
    assert!(parse_control(preview).is_err());
    let mut write = reconciled;
    write.push("--write".to_owned());
    assert!(matches!(
        parse_control(command("review", Some("after-reconcile"), write)).unwrap(),
        FixtureControlCommand::Review(FixtureReviewCommand::AfterReconcile(_))
    ));
}

#[test]
fn parses_fixture_request_operations() {
    let fixture = Fixture::new();
    let request = vec![
        "--environment".to_owned(),
        text(&fixture.input),
        "--service-run".to_owned(),
        text(&fixture.controlled_dir),
        "--id".to_owned(),
        "fresh-base".to_owned(),
        "--side".to_owned(),
        "base".to_owned(),
        "--output".to_owned(),
        text(&fixture.path("request.json")),
        "--write".to_owned(),
    ];
    let parsed = parse_control(command("request", None, request.clone())).unwrap();
    assert!(matches!(
        parsed,
        FixtureControlCommand::Request(FixtureRequestCommand::Publish(_))
    ));
    for (label, arguments) in [
        ("缺少写授权", request[..request.len() - 1].to_vec()),
        ("缺少侧", [&request[..6], &request[8..]].concat()),
        (
            "重复侧",
            [request.clone(), words(&["--side", "candidate"])].concat(),
        ),
        (
            "重复写授权",
            [request.clone(), words(&["--write"])].concat(),
        ),
        (
            "陌生参数",
            [request.clone(), words(&["--native-tool", "retired"])].concat(),
        ),
    ] {
        assert!(
            parse_control(command("request", None, arguments)).is_err(),
            "{label}"
        );
    }
    let mut relative = request;
    relative[1] = "relative.json".into();
    assert!(parse_control(command("request", None, relative)).is_err());
    assert!(!fixture.path("request.json").exists());
}

#[test]
fn parses_all_service_operations() {
    let fixture = Fixture::new();
    for operation in [
        "rustfs",
        "redis",
        "buckets",
        "status",
        "close",
        "reconcile",
        "recover",
        "restart",
    ] {
        let mut values = vec![
            "--review".to_owned(),
            text(&fixture.input),
            "--environment".to_owned(),
            text(&fixture.input_two),
        ];
        if matches!(operation, "reconcile" | "recover" | "restart") {
            values.extend(["--owner-binding".to_owned(), text(&fixture.input)]);
        }
        if operation != "status" {
            values.push("--write".to_owned());
        }
        let parsed = parse_control(command("services", Some(operation), values)).unwrap();
        assert!(matches!(
            parsed,
            FixtureControlCommand::Services(FixtureServicesCommand::Run(_))
        ));
    }
}

#[test]
fn fixture_help_documents_explicit_service_reconciliation() {
    assert!(FIXTURE_CONTROL_USAGE.contains("services <reconcile|recover|restart>"));
}

#[test]
fn source_pair_publish_is_typed_and_native() {
    let fixture = Fixture::new();
    let output = fixture.path("source-pair.json");
    let parsed = parse_control(command(
        "source-pair",
        None,
        vec!["--output".to_owned(), text(&output), "--write".to_owned()],
    ))
    .unwrap();
    assert!(matches!(
        parsed,
        FixtureControlCommand::SourcePair(FixtureSourcePairCommand::Publish(_))
    ));
    let mut args = command(
        "source-pair",
        Some("publish-execution"),
        vec![
            "--output-dir".to_owned(),
            text(&fixture.path("execution-output")),
            "--write".to_owned(),
        ],
    );
    let parsed = parse_control(args.clone()).unwrap();
    assert!(matches!(
        parsed,
        FixtureControlCommand::SourcePair(FixtureSourcePairCommand::PublishExecution { .. })
    ));
    args.pop();
    assert!(parse_control(args).is_err());
}

#[test]
fn rejects_ambiguous_write_options_and_invalid_paths_before_dispatch() {
    let fixture = Fixture::new();
    let base = command(
        "services",
        Some("status"),
        vec![
            "--review".to_owned(),
            text(&fixture.input),
            "--environment".to_owned(),
            text(&fixture.input_two),
        ],
    );
    let mut cases = Vec::new();
    let mut write = base.clone();
    write.push("--write".to_owned());
    cases.push(write);
    let mut duplicate = base.clone();
    duplicate.extend(["--review".to_owned(), text(&fixture.input)]);
    cases.push(duplicate);
    let mut unknown = base.clone();
    unknown.extend(["--unknown".to_owned(), "value".to_owned()]);
    cases.push(unknown);
    let mut relative = base;
    relative[6] = "relative.json".to_owned();
    cases.push(relative);
    for arguments in cases {
        assert!(parse_control(arguments.clone()).is_err(), "{arguments:?}");
    }

    let mut rotate = command(
        "environment",
        Some("rotate-secrets"),
        vec![
            "--fixture".to_owned(),
            text(&fixture.input),
            "--output".to_owned(),
            text(&fixture.path("secrets")),
        ],
    );
    assert!(parse_control(rotate.clone()).is_err());
    rotate.extend([
        "--write".to_owned(),
        "--credential".to_owned(),
        "redis".to_owned(),
    ]);
    assert!(parse_control(rotate).is_err());
}

#[test]
fn rejects_linked_components_before_dispatch() {
    let fixture = Fixture::new();
    let target = fixture.controlled_dir.join("linked input.json");
    fs::write(&target, b"{}\n").unwrap();
    let linked_directory = fixture.path("linked directory");
    create_directory_link(&fixture.controlled_dir, &linked_directory);
    let linked = linked_directory.join("linked input.json");
    let arguments = command(
        "services",
        Some("status"),
        vec![
            "--review".to_owned(),
            text(&linked),
            "--environment".to_owned(),
            text(&fixture.input_two),
        ],
    );
    assert!(parse_control(arguments).is_err());
    let artifact = command(
        "artifact",
        Some("snapshot"),
        vec![
            "--runtime-dir".to_owned(),
            text(&linked_directory),
            "--job-id".to_owned(),
            "1".to_owned(),
            "--receipt".to_owned(),
            text(&fixture.path("artifact receipt.json")),
        ],
    );
    assert!(parse_control(artifact).is_err());
    let retention = command(
        "retention",
        Some("inspect"),
        vec![
            "--runtime-dir".to_owned(),
            text(&linked_directory),
            "--tenant".to_owned(),
            "tenant-0123abcd".to_owned(),
            "--migration".to_owned(),
            "1".to_owned(),
        ],
    );
    assert!(parse_control(retention).is_err());
    let dataset = command(
        "dataset",
        Some("plan"),
        vec![
            "--environment".to_owned(),
            text(&fixture.input),
            "--runtime".to_owned(),
            text(&linked_directory),
            "--work-dir".to_owned(),
            text(&fixture.path("new dataset")),
            "--output".to_owned(),
            text(&fixture.path("dataset plan.json")),
            "--side".to_owned(),
            "base".to_owned(),
            "--write".to_owned(),
        ],
    );
    assert!(parse_control(dataset).is_err());
    #[cfg(unix)]
    fs::remove_file(linked_directory).unwrap();
    #[cfg(windows)]
    fs::remove_dir(linked_directory).unwrap();
}

#[cfg(unix)]
fn create_directory_link(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn create_directory_link(target: &Path, link: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn candidate_successor_requires_bound_inputs_write_and_real_origin_before_publication() {
    let fixture = Fixture::new();
    let failed = fixture.controlled_dir.join("restore-candidate.json");
    fs::write(&failed, b"{}\n").unwrap();
    let output = fixture.path("successor.json");
    let root = fixture.path("candidate-next");
    let args = words(&[
        "--original-review",
        &text(&fixture.input),
        "--failed-output",
        &text(&failed),
        "--measurement-review",
        &text(&fixture.input_two),
        "--id",
        "new",
        "--candidate-root",
        &text(&root),
        "--api-port",
        "38831",
        "--worker-port",
        "38832",
        "--frontend-port",
        "38833",
        "--output",
        &text(&output),
        "--write",
    ]);
    let parse = |args| parse_control(command("review", Some("candidate-successor"), args));
    let parsed = parse(args.clone()).unwrap();
    assert!(parsed.writes());
    assert!(
        matches!(&parsed,FixtureControlCommand::Review(FixtureReviewCommand::CandidateSuccessor(value))
        if value.ports==[38831,38832,38833] && value.candidate_root==root && value.output==output
        && value.original_review==fixture.input && value.failed_output==failed && value.measurement_review==fixture.input_two)
    );
    assert!(FIXTURE_CONTROL_USAGE.contains("review candidate-successor"));
    for index in (0..args.len()).step_by(2) {
        let mut missing = args.clone();
        missing.drain(index..(index + 2).min(args.len()));
        assert!(parse(missing).is_err(), "{}", args[index]);
    }
    for extra in [
        vec!["--write"],
        vec!["--id", "next"],
        vec!["--side", "seed"],
        vec!["--redis-port", "6379"],
    ] {
        let mut invalid = args.clone();
        invalid.extend(words(&extra));
        assert!(parse(invalid).is_err());
    }
    for (flag, value) in [
        ("--worker-port", "38831".to_owned()),
        ("--output", text(&fixture.input)),
        ("--candidate-root", text(&fixture.controlled_dir)),
    ] {
        let mut invalid = args.clone();
        let pos = invalid.iter().position(|arg| arg == flag).unwrap();
        invalid[pos + 1] = value;
        assert!(parse(invalid).is_err());
    }
    let command = RecoveryCommand::FixtureControl(Box::new(parsed));
    assert!(super::recovery::run(&command, &root_dir()).is_err());
    assert!(!output.exists() && !root.exists());
    assert_eq!(fs::read(&failed).unwrap(), b"{}\n");
}

#[test]
fn successor_configuration_requires_explicit_originals_and_refuses_unbound_input() {
    let fixture = Fixture::new();
    let output = fixture.path("successor-environment");
    let args = words(&[
        "--review",
        &text(&fixture.input),
        "--execution-source",
        &text(&fixture.input_two),
        "--maintenance-build",
        &text(&fixture.input_two),
        "--secrets-dir",
        &text(&fixture.controlled_dir),
        "--output",
        &text(&output),
        "--write",
    ]);
    let parse = |args| parse_control(command("environment", Some("prepare-successor"), args));
    let parsed = parse(args.clone()).unwrap();
    assert!(parsed.writes());
    assert!(
        matches!(&parsed,FixtureControlCommand::Environment(FixtureEnvironmentCommand::PrepareSuccessor(value))
        if value.review==fixture.input && value.execution_source==fixture.input_two && value.maintenance_build==fixture.input_two && value.secrets_dir==fixture.controlled_dir && value.output==output)
    );
    assert!(FIXTURE_CONTROL_USAGE.contains("environment prepare-successor"));
    for index in (0..args.len()).step_by(2) {
        let mut missing = args.clone();
        missing.drain(index..(index + 2).min(args.len()));
        assert!(parse(missing).is_err(), "{}", args[index]);
    }
    for extra in [
        vec!["--write"],
        vec!["--side", "seed"],
        vec!["--mysql-client", &text(&fixture.input)],
        vec!["--review", &text(&fixture.input_two)],
    ] {
        let mut invalid = args.clone();
        invalid.extend(words(&extra));
        assert!(parse(invalid).is_err());
    }
    let mut reuse = args;
    reuse[9] = text(&fixture.controlled_dir);
    assert!(parse(reuse).is_err());
    let command = RecoveryCommand::FixtureControl(Box::new(parsed));
    assert!(super::recovery::run(&command, &root_dir()).is_err());
    assert!(!output.exists());
}
