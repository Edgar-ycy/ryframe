use super::cli::{
    CheckCommand, CliError, CloneCommand, Command, ExistingReferenceSide, FixtureControlCommand,
    FixtureDatasetCommand, FixtureExpectedSources, FixturePrepareCommand, FixturePrepareOptions,
    FixtureRetentionCommand, FreshTargetCommand, FreshTargetOperation, FreshTargetOptions,
    FullStackCommand, RecoveryCommand, RecoveryInputsCommand, RecoveryReferenceCommand,
    ReferenceInputMode, ReferencePlanAction, RestoreInputSide, parse,
};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

fn parse_command(values: &[&str]) -> std::result::Result<Command, CliError> {
    parse(strings(values)).map(|cli| cli.command)
}

fn parse_recovery_owned(values: Vec<String>) -> std::result::Result<RecoveryCommand, CliError> {
    let command = strings(&["check", "recovery"])
        .into_iter()
        .chain(values)
        .collect();
    match parse(command)?.command {
        Command::Check(CheckCommand::Recovery(command)) => Ok(command),
        _ => unreachable!("测试只构造 recovery 命令"),
    }
}

struct RecoveryArgumentFixture {
    directory: std::path::PathBuf,
}

impl RecoveryArgumentFixture {
    fn new(label: &str) -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = super::workspace::root_dir().join(format!(
            ".local-tests/recovery-args-{label}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        Self { directory }
    }

    fn file(&self, name: &str) -> String {
        let path = self.directory.join(name);
        std::fs::write(&path, "{}").unwrap();
        path.to_string_lossy().into_owned()
    }

    fn new_path(&self, name: &str) -> String {
        self.directory.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for RecoveryArgumentFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
#[test]
fn interrupted_api_verification_requires_a_distinct_request_and_output() {
    let mut args = vec![
        "check",
        "recovery",
        "fresh-target",
        "--workspace",
        ".local-tests/seed",
        "--operation",
        "verify-incident",
        "--observation-dir",
        ".local-tests/observation",
        "--write",
    ];
    assert!(parse_command(&args).is_err());
    args.extend(["--request", ".local-tests/incident.json"]);
    assert!(matches!(
        parse_command(&args).unwrap(),
        Command::Check(CheckCommand::Recovery(RecoveryCommand::FreshTarget(
            FreshTargetCommand::Run(options)))) if options.operation == FreshTargetOperation::VerifyIncident
    ));
    args[6] = "close-incident";
    assert!(parse_command(&args).is_ok());
    args[6] = "verify";
    assert!(parse_command(&args).is_err());
    args[6] = "verify-incident";
    args.remove(9);
    assert!(parse_command(&args).is_err());
}

#[test]
fn parses_recovery_check_groups() {
    for operation in [
        "build", "register", "start", "status", "stop", "recover", "bind", "verify",
    ] {
        assert!(parse_command(&["check", "recovery", "runtime", operation]).is_err());
    }
    assert!(parse_command(&["check", "recovery", "runtime", "restart"]).is_err());
    assert!(parse_command(&["check", "recovery", "source", "quiesce"]).is_err());
    let workspace = super::workspace::root_dir().join(".local-tests/隔离 target");
    assert_eq!(
        parse_command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            ".local-tests/隔离 target",
            "--operation",
            "status",
        ])
        .unwrap(),
        Command::Check(CheckCommand::Recovery(RecoveryCommand::FreshTarget(
            FreshTargetCommand::Run(Box::new(FreshTargetOptions {
                operation: FreshTargetOperation::Status,
                workspace,
                request: None,
                environment: None,
                storage_run: None,
                observation_dir: None,
                write: false,
            }))
        )))
    );
    for values in [
        ["check", "recovery", "source"].as_slice(),
        ["check", "recovery", "inputs"].as_slice(),
        ["check", "recovery", "inputs", "unknown"].as_slice(),
        ["check", "recovery", "source", "unknown"].as_slice(),
        ["check", "recovery", "runtime", "unknown"].as_slice(),
        ["check", "recovery", "missing"].as_slice(),
    ] {
        assert!(parse_command(values).is_err());
    }
}

#[test]
fn reference_plan_and_read_only_commands_are_typed() {
    let fixture = RecoveryArgumentFixture::new("reference");
    let plan = fixture.file("reference plan.json");
    let summary = parse_recovery_owned(strings(&["plan", "--plan", &plan])).unwrap();
    assert!(matches!(
        summary,
        RecoveryCommand::Reference(RecoveryReferenceCommand::Plan(options))
            if matches!(options.action, ReferencePlanAction::Summary)
    ));

    let existing = parse_recovery_owned(strings(&["check-existing", "--plan", &plan])).unwrap();
    assert!(matches!(
        existing,
        RecoveryCommand::Reference(RecoveryReferenceCommand::CheckExisting {
            side: ExistingReferenceSide::Target,
            ..
        })
    ));

    let backup = fixture.file("backup.json");
    let comparison = fixture.file("comparison.json");
    let arm = fixture.file("arm.json");
    let fresh = fixture.file("fresh.json");
    let product = fixture.file("product.json");
    let output = fixture.new_path("target plan.json");
    let published = parse_recovery_owned(strings(&[
        "plan",
        "--plan",
        &plan,
        "--backup-receipt",
        &backup,
        "--comparison-sources",
        &comparison,
        "--arm-input",
        &arm,
        "--fresh-target-verify",
        &fresh,
        "--product-plan",
        &product,
        "--output",
        &output,
        "--write",
    ]))
    .unwrap();
    assert!(matches!(
        published,
        RecoveryCommand::Reference(RecoveryReferenceCommand::Plan(options))
            if matches!(options.action, ReferencePlanAction::Publish { .. })
    ));
}

#[test]
fn reference_writing_commands_require_explicit_authorization() {
    let fixture = RecoveryArgumentFixture::new("reference-write");
    let plan = fixture.file("reference plan.json");
    for (operation, extra) in [
        ("dataset", strings(&["--write"])),
        (
            "backup",
            strings(&[
                "--inventory",
                &fixture.file("inventory.json"),
                "--source-generation",
                &fixture.file("generation.json"),
                "--source-export-result",
                &fixture.file("export.json"),
                "--write",
            ]),
        ),
        (
            "restore",
            strings(&[
                "--backup-root",
                fixture.directory.to_str().unwrap(),
                "--record",
                &fixture.file("record.json"),
                "--target-plan",
                &fixture.file("target.json"),
                "--runtime-registration",
                &fixture.file("runtime.json"),
                "--write",
            ]),
        ),
        (
            "copy",
            strings(&[
                "--backup-root",
                fixture.directory.to_str().unwrap(),
                "--copy-id",
                "damaged-copy",
                "--write",
            ]),
        ),
        (
            "damage",
            strings(&[
                "--backup-root",
                fixture.directory.to_str().unwrap(),
                "--artifact",
                "databases/control.sql",
                "--missing",
                "--write",
            ]),
        ),
    ] {
        let command = strings(&[operation, "--plan", &plan])
            .into_iter()
            .chain(extra)
            .collect();
        let parsed = parse_recovery_owned(command).unwrap();
        assert!(matches!(parsed, RecoveryCommand::Reference(command) if command.writes()));
    }
}

#[test]
fn reference_parser_rejects_ambiguous_or_unsafe_arguments_before_execution() {
    let fixture = RecoveryArgumentFixture::new("reference-invalid");
    let plan = fixture.file("plan.json");
    let invalid = [
        strings(&["dataset", "--plan", &plan]),
        strings(&["check-existing", "--plan", &plan, "--write"]),
        strings(&["plan", "--plan", &plan, "--arm-input", &plan]),
        strings(&["plan", "--plan", &plan, "--target-plan", &plan, "--write"]),
        strings(&[
            "copy",
            "--plan",
            &plan,
            "--backup-root",
            fixture.directory.to_str().unwrap(),
            "--copy-id",
            "Uppercase",
            "--write",
        ]),
        strings(&[
            "damage",
            "--plan",
            &plan,
            "--backup-root",
            fixture.directory.to_str().unwrap(),
            "--artifact",
            "../control.sql",
            "--write",
        ]),
        strings(&["plan", "--plan", &plan, "--plan", &plan]),
        strings(&["plan", "--plan", ".local-tests/../outside.json"]),
        strings(&["plan", "--plan", "outside.json"]),
        strings(&["plan", "--plan"]),
        strings(&["plan", "--unknown", "value", "--plan", &plan]),
    ];
    for arguments in invalid {
        assert!(
            parse_recovery_owned(arguments.clone()).is_err(),
            "{arguments:?}"
        );
    }
}

#[test]
fn independent_b1_reference_input_requires_candidate_and_excludes_ordinary_fresh_verify() {
    let fixture = RecoveryArgumentFixture::new("independent-b1-reference");
    let arm = fixture.file("result.json");
    let fresh = fixture.file("fresh.json");
    let work = fixture.new_path("work");
    let mut input = strings(&[
        "inputs",
        "reference",
        "--independent-b1",
        "--arm-input",
        &arm,
        "--side",
        "candidate",
        "--id",
        "independent-b1",
        "--work-dir",
        &work,
    ]);
    assert!(matches!(
        parse_recovery_owned(input.clone()),
        Ok(RecoveryCommand::Inputs(RecoveryInputsCommand::Reference(options)))
            if options.side == RestoreInputSide::Candidate
                && options.mode == ReferenceInputMode::IndependentB1 && options.publication.is_none()
    ));
    let output = fixture.new_path("independent-reference.json");
    assert!(
        parse_recovery_owned([input.clone(), strings(&["--output", &output, "--write"])].concat())
            .is_ok()
    );
    for extra in [
        strings(&["--independent-b1"]),
        strings(&["--fresh-target-verify", &fresh]),
        strings(&["--output", &output]),
    ] {
        assert!(parse_recovery_owned([input.clone(), extra].concat()).is_err());
    }
    input[6] = "base".into();
    assert!(parse_recovery_owned(input).is_err());
}

#[test]
fn candidate_backup_reference_uses_only_published_source_and_catalog_inputs() {
    let fixture = RecoveryArgumentFixture::new("candidate-backup-reference");
    let relation = fixture.file("relationship.json");
    let export = fixture.file("export.json");
    let stop = fixture.file("stop.json");
    let inventory = fixture.file("inventory.json");
    let arm = fixture.file("arm.json");
    let work = fixture.new_path("work");
    let output = fixture.new_path("backup-reference.json");
    let input = strings(&[
        "inputs",
        "reference",
        "--candidate-backup",
        "--source-export-result",
        &export,
        "--source-generation",
        &stop,
        "--inventory",
        &inventory,
        "--id",
        "formal-candidate",
        "--work-dir",
        &work,
    ]);
    let parse = |extra: &[&str]| parse_recovery_owned([input.clone(), strings(extra)].concat());
    assert!(matches!(parse(&[]), Ok(RecoveryCommand::Inputs(
        RecoveryInputsCommand::CandidateBackupReference(options)
    )) if options.publication.is_none() && options.candidate_relationship.is_none()));
    assert!(matches!(parse(&["--candidate-relationship", &relation]),
        Ok(RecoveryCommand::Inputs(RecoveryInputsCommand::CandidateBackupReference(options)))
        if options.candidate_relationship.as_deref() == Some(std::path::Path::new(&relation))));
    assert!(
        matches!(parse(&["--output", &output, "--write"]), Ok(RecoveryCommand::Inputs(
        RecoveryInputsCommand::CandidateBackupReference(options)
    )) if options.publication.is_some())
    );
    for extra in [
        strings(&["--arm-input", &arm]),
        strings(&["--fresh-target-verify", &arm]),
        strings(&["--side", "candidate"]),
        strings(&["--side", "base"]),
        strings(&["--independent-b1"]),
        strings(&["--output", &output]),
        strings(&["--source-generation", &stop]),
        strings(&["--candidate-backup"]),
        strings(&["--timings"]),
        strings(&["--candidate-relationship", &work]),
        strings(&[
            "--candidate-relationship",
            &relation,
            "--candidate-relationship",
            &relation,
        ]),
    ] {
        assert!(parse_recovery_owned([input.clone(), extra].concat()).is_err());
    }
    for flag in [
        "--source-export-result",
        "--source-generation",
        "--inventory",
    ] {
        let mut missing = input.clone();
        let index = missing
            .iter()
            .position(|argument| argument == flag)
            .unwrap();
        missing.drain(index..index + 2);
        assert!(parse_recovery_owned(missing).is_err());
    }
}

#[test]
fn restore_inputs_commands_are_typed_and_require_explicit_publication() {
    let fixture = RecoveryArgumentFixture::new("inputs");
    let arm = fixture.file("arm.json");
    let fresh = fixture.file("fresh.json");
    let work = fixture.new_path("work");
    let reference = parse_recovery_owned(strings(&[
        "inputs",
        "reference",
        "--arm-input",
        &arm,
        "--fresh-target-verify",
        &fresh,
        "--side",
        "base",
        "--id",
        "reference-r1",
        "--work-dir",
        &work,
    ]))
    .unwrap();
    assert!(matches!(
        reference,
        RecoveryCommand::Inputs(RecoveryInputsCommand::Reference(options))
            if options.side == RestoreInputSide::Base && options.publication.is_none()
    ));

    let reference_plan = fixture.file("reference.json");
    let backup = fixture.file("backup.json");
    let comparison = fixture.file("comparison.json");
    let output = fixture.new_path("product output.json");
    let product = parse_recovery_owned(strings(&[
        "inputs",
        "product",
        "--reference-plan",
        &reference_plan,
        "--backup-receipt",
        &backup,
        "--comparison-sources",
        &comparison,
        "--arm-input",
        &arm,
        "--fresh-target-verify",
        &fresh,
        "--side",
        "candidate",
        "--id",
        "restore-r1",
        "--fault-at",
        "2026-09-12T00:00:00.000Z",
        "--output",
        &output,
        "--write",
    ]))
    .unwrap();
    assert!(matches!(
        product,
        RecoveryCommand::Inputs(RecoveryInputsCommand::Product(options))
            if options.side == RestoreInputSide::Candidate && options.publication.is_some()
    ));

    let target = fixture.file("target.json");
    let record = fixture.file("record.json");
    let bindings = parse_recovery_owned(strings(&[
        "inputs",
        "bindings",
        "--reference-plan",
        &reference_plan,
        "--target-plan",
        &target,
        "--backup-receipt",
        &backup,
        "--record",
        &record,
    ]))
    .unwrap();
    assert!(matches!(
        bindings,
        RecoveryCommand::Inputs(RecoveryInputsCommand::Bindings(options))
            if options.publication.is_none()
    ));
}

#[test]
fn restore_inputs_parser_rejects_partial_cross_stage_and_unsafe_values() {
    let fixture = RecoveryArgumentFixture::new("inputs-invalid");
    let file = fixture.file("input.json");
    let invalid = [
        strings(&["inputs", "reference", "--side", "base"]),
        strings(&[
            "inputs",
            "reference",
            "--arm-input",
            &file,
            "--fresh-target-verify",
            &file,
            "--side",
            "other",
            "--id",
            "r1",
            "--work-dir",
            &fixture.new_path("work"),
        ]),
        strings(&[
            "inputs",
            "reference",
            "--arm-input",
            &file,
            "--fresh-target-verify",
            &file,
            "--side",
            "base",
            "--id",
            "r1",
            "--work-dir",
            &fixture.new_path("work"),
            "--write",
        ]),
        strings(&[
            "inputs",
            "product",
            "--reference-plan",
            &file,
            "--backup-receipt",
            &file,
            "--comparison-sources",
            &file,
            "--arm-input",
            &file,
            "--fresh-target-verify",
            &file,
            "--side",
            "base",
            "--id",
            "r1",
            "--fault-at",
            "2026-09-12T00:00:00+08:00",
        ]),
        strings(&[
            "inputs",
            "bindings",
            "--reference-plan",
            &file,
            "--target-plan",
            &file,
            "--backup-receipt",
            &file,
            "--record",
            &file,
            "--id",
            "other",
        ]),
        strings(&[
            "inputs",
            "bindings",
            "--reference-plan",
            &file,
            "--target-plan",
            &file,
            "--backup-receipt",
            &file,
            "--record",
            &file,
            "--record",
            &file,
        ]),
        strings(&[
            "inputs",
            "bindings",
            "--reference-plan",
            ".local-tests/../outside.json",
            "--target-plan",
            &file,
            "--backup-receipt",
            &file,
            "--record",
            &file,
        ]),
    ];
    assert_invalid_recovery_arguments(invalid);
}

fn assert_invalid_recovery_arguments<const N: usize>(invalid: [Vec<String>; N]) {
    for arguments in invalid {
        assert!(
            parse_recovery_owned(arguments.clone()).is_err(),
            "{arguments:?}"
        );
    }
}

#[test]
fn fresh_successor_requires_the_published_request_and_write_policy() {
    let hash = "ab".repeat(32);
    let valid = [
        "check",
        "recovery",
        "fresh-target",
        "--workspace",
        ".local-tests/next",
        "--operation",
        "prepare-successor",
        "--request",
        ".local-tests/request/request.json",
        "--environment",
        ".local-tests/runtime/environment.json",
        "--storage-run",
        ".local-tests/service",
        "--request-bytes",
        "107",
        "--request-sha256",
        hash.as_str(),
        "--write",
    ];
    let Command::Check(CheckCommand::Recovery(RecoveryCommand::FreshTarget(
        FreshTargetCommand::Run(options),
    ))) = parse_command(&valid).unwrap()
    else {
        panic!("未解析后继准备")
    };
    assert_eq!(
        options.operation,
        FreshTargetOperation::PrepareSuccessor {
            bytes: 107,
            sha256: [0xab; 32]
        }
    );
    for (index, invalid) in [
        (6, "prepare"),
        (6, "initialize"),
        (14, "0"),
        (14, "0107"),
        (16, "ABC"),
        (16, "-"),
    ] {
        let mut args = valid;
        args[index] = invalid;
        assert!(parse_command(&args).is_err());
    }
    for (start, end) in [(7, 9), (9, 11), (11, 13), (13, 15), (15, 17), (17, 18)] {
        let mut args = valid.to_vec();
        args.drain(start..end);
        assert!(parse_command(&args).is_err());
    }
    let mut repeated = valid.to_vec();
    repeated.extend(["--request-bytes", "107"]);
    assert!(parse_command(&repeated).is_err());
}

#[test]
fn fresh_target_owns_arguments_and_write_policy_in_the_rust_parser() {
    let valid = [
        "check",
        "recovery",
        "fresh-target",
        "--workspace",
        ".local-tests/fresh target",
        "--operation",
        "prepare",
        "--request",
        ".local-tests/request.json",
        "--environment",
        ".local-tests/environment.json",
        "--storage-run",
        ".local-tests/storage run",
        "--write",
    ];
    let parsed = parse_command(&valid).unwrap();
    let Command::Check(CheckCommand::Recovery(RecoveryCommand::FreshTarget(
        FreshTargetCommand::Run(options),
    ))) = parsed
    else {
        panic!("fresh-target 应解析为结构化请求");
    };
    assert_eq!(options.operation, FreshTargetOperation::Prepare);
    assert!(options.write);
    assert!(options.workspace.is_absolute());
    assert!(options.request.unwrap().is_absolute());

    for invalid in [
        vec![
            "--workspace",
            ".local-tests/a",
            "--operation",
            "status",
            "--write",
        ],
        vec![
            "--workspace",
            ".local-tests/a",
            "--operation",
            "prepare",
            "--write",
        ],
        vec![
            "--workspace",
            ".local-tests/a",
            "--operation",
            "verify",
            "--write",
        ],
        vec!["--workspace", ".local-tests/a", "--operation", "initialize"],
        vec!["--workspace", ".local-tests/a", "--operation", "unknown"],
        vec![
            "--workspace",
            ".local-tests/a",
            "--operation",
            "status",
            "--unknown",
        ],
        vec![
            "--workspace",
            ".local-tests/a",
            "--workspace",
            ".local-tests/b",
            "--operation",
            "status",
        ],
        vec!["--workspace", ".local-tests/a", "--operation"],
        vec!["--workspace", "outside", "--operation", "status"],
        vec![
            "--workspace",
            ".local-tests/../outside",
            "--operation",
            "status",
        ],
    ] {
        let mut command = strings(&["check", "recovery", "fresh-target"]);
        command.extend(invalid.into_iter().map(ToOwned::to_owned));
        assert!(parse(command).is_err());
    }
}

#[test]
fn parses_fixture_generation_and_rejects_ambiguous_sources() {
    let fixture = RecoveryArgumentFixture::new("fixture-generation");
    let output = fixture.new_path("business");
    assert_eq!(
        parse_recovery_owned(vec![
            "fixture".to_owned(),
            "--output-dir".to_owned(),
            output.clone(),
            "--expected-backend-sha".to_owned(),
            "a123456789012345678901234567890123456789".to_owned(),
            "--expected-frontend-sha".to_owned(),
            "b123456789012345678901234567890123456789".to_owned(),
            "--write".to_owned(),
        ])
        .unwrap(),
        RecoveryCommand::FixturePrepare(FixturePrepareCommand::Run(FixturePrepareOptions {
            output_dir: output.into(),
            expected_sources: Some(FixtureExpectedSources {
                backend_sha: "a123456789012345678901234567890123456789".to_owned(),
                frontend_sha: "b123456789012345678901234567890123456789".to_owned(),
            }),
        }))
    );
    for invalid in [
        vec!["--output-dir", "fixture"],
        vec!["--output-dir", "fixture", "--write", "--write"],
        vec!["--output-dir", "fixture", "--unknown", "value", "--write"],
        vec![
            "--output-dir",
            "fixture",
            "--expected-backend-sha",
            "a123456789012345678901234567890123456789",
            "--write",
        ],
        vec![
            "--output-dir",
            "fixture",
            "--expected-backend-sha",
            "main",
            "--expected-frontend-sha",
            "b123456789012345678901234567890123456789",
            "--write",
        ],
    ] {
        let mut command = vec!["check", "recovery", "fixture"];
        command.extend(invalid);
        assert!(parse_command(&command).is_err(), "{command:?}");
    }
    let runtime = fixture.directory.to_string_lossy().into_owned();
    let parsed = parse_recovery_owned(strings(&[
        "fixture",
        "retention",
        "inspect",
        "--runtime-dir",
        &runtime,
        "--tenant",
        "tenant-0123abcd",
        "--migration",
        "1",
    ]))
    .unwrap();
    assert!(matches!(
        parsed,
        RecoveryCommand::FixtureControl(command)
            if matches!(
                *command,
                FixtureControlCommand::Retention(FixtureRetentionCommand::Inspect(_))
            )
    ));

    let environment = fixture.file("bootstrap.json");
    let work_dir = fixture.new_path("dataset work");
    let plan = fixture.new_path("dataset plan.json");
    let parsed = parse_recovery_owned(vec![
        "fixture".to_owned(),
        "dataset".to_owned(),
        "plan".to_owned(),
        "--environment".to_owned(),
        environment,
        "--runtime".to_owned(),
        runtime,
        "--work-dir".to_owned(),
        work_dir,
        "--output".to_owned(),
        plan,
        "--side".to_owned(),
        "base".to_owned(),
        "--write".to_owned(),
    ])
    .unwrap();
    assert!(matches!(
        parsed,
        RecoveryCommand::FixtureControl(command)
            if matches!(*command, FixtureControlCommand::Dataset(FixtureDatasetCommand::Plan { .. }))
    ));
}

#[test]
fn parses_typed_full_stack_operations_and_rejects_ambiguous_arguments() {
    for (operation, expected) in [
        ("prepare", FullStackCommand::Prepare),
        ("start", FullStackCommand::Start),
        ("frontend", FullStackCommand::Frontend),
        ("collect", FullStackCommand::Collect),
    ] {
        assert_eq!(
            parse_command(&["check", "recovery", "full-stack", operation]).unwrap(),
            Command::Check(CheckCommand::Recovery(RecoveryCommand::FullStack(expected)))
        );
    }
    #[cfg(windows)]
    let tool_config_file = "D:/运行 目录/browser-tool.json";
    #[cfg(not(windows))]
    let tool_config_file = "/tmp/运行 目录/browser-tool.json";
    assert_eq!(
        parse_command(&[
            "check",
            "recovery",
            "full-stack",
            "rate-limit",
            "--tool-config-file",
            tool_config_file,
        ])
        .unwrap(),
        Command::Check(CheckCommand::Recovery(RecoveryCommand::FullStack(
            FullStackCommand::RateLimit {
                tool_config_file: tool_config_file.into(),
            }
        )))
    );
    for values in [
        [
            "check",
            "recovery",
            "full-stack",
            "rate-limit",
            "--environment-file",
            tool_config_file,
        ]
        .as_slice(),
        ["check", "recovery", "full-stack"].as_slice(),
        ["check", "recovery", "full-stack", "unknown"].as_slice(),
        ["check", "recovery", "full-stack", "prepare", "extra"].as_slice(),
        ["check", "recovery", "full-stack", "rate-limit"].as_slice(),
        [
            "check",
            "recovery",
            "full-stack",
            "rate-limit",
            "--tool-config-file",
            "relative.json",
        ]
        .as_slice(),
        [
            "check",
            "recovery",
            "full-stack",
            "rate-limit",
            "--tool-config-file",
            tool_config_file,
            "--tool-config-file",
            tool_config_file,
        ]
        .as_slice(),
    ] {
        assert!(parse_command(values).is_err(), "{values:?}");
    }
}

#[test]
fn parses_recovery_dataset_and_clone_groups() {
    assert!(
        parse_command(&[
            "check",
            "recovery",
            "dataset-prepare",
            "--plan",
            "reference.json",
        ])
        .is_err()
    );
    let fixture = RecoveryArgumentFixture::new("clone");
    let run_dir = fixture.directory.clone();
    assert_eq!(
        parse_recovery_owned(vec![
            "clone".to_owned(),
            "status".to_owned(),
            "--run-dir".to_owned(),
            run_dir.to_string_lossy().into_owned(),
        ])
        .unwrap(),
        RecoveryCommand::Clone(CloneCommand::Status {
            run_dir: run_dir.clone(),
        })
    );
    assert!(
        parse_command(&[
            "check",
            "recovery",
            "clone",
            "maintenance",
            "--operation",
            "verify",
            "--output",
            "build.json",
        ])
        .is_err()
    );
}

#[test]
fn continuation_requires_exact_approval_and_explicit_write() {
    let fixture = RecoveryArgumentFixture::new("inputs-continuation");
    let approval = fixture.file("approval.json");
    let output = fixture.new_path("continuation-result.json");
    let digest = "b".repeat(64);
    let command = |key: &str, sha: &str, flag: &str| {
        strings(&[
            "inputs",
            "continue-interrupted-copy",
            key,
            &approval,
            "--approval-sha256",
            sha,
            "--output",
            &output,
            flag,
        ])
    };
    let arguments = command("--approval", &digest, "--write");
    assert!(matches!(
        parse_recovery_owned(arguments.clone()).unwrap(),
        RecoveryCommand::Inputs(RecoveryInputsCommand::ContinueInterruptedCopy { approval, output: actual, approval_sha256 })
            if approval.file_name().and_then(std::ffi::OsStr::to_str) == Some("approval.json")
                && actual.file_name().and_then(std::ffi::OsStr::to_str) == Some("continuation-result.json")
                && approval_sha256 == digest
    ));
    assert!(parse_recovery_owned(arguments[..arguments.len() - 1].to_vec()).is_err());
    for invalid in [
        command("--request", &digest, "--write"),
        command("--approval", &digest.to_ascii_uppercase(), "--write"),
        command("--approval", "unchecked", "--write"),
        command("--approval", &digest, "--plan"),
    ] {
        assert!(parse_recovery_owned(invalid).is_err());
    }
}

#[test]
fn interrupted_locks_require_exclusive_mode_original_input_and_fresh_output() {
    let fixture = RecoveryArgumentFixture::new("inputs-interrupted-locks");
    let source = fixture.file("registration.json");
    let output = fixture.new_path("interruption-close-0001.json");
    let base = [
        "inputs",
        "reconcile-interrupted-locks",
        "--registration",
        &source,
    ];
    for mode in [&["--inspect"][..], &["--output", &output, "--write"][..]] {
        let args = strings(&[base.as_slice(), mode].concat());
        assert!(matches!(
            parse_recovery_owned(args.clone()).unwrap(),
            RecoveryCommand::Inputs(RecoveryInputsCommand::ReconcileInterruptedLocks {
                registration, output: target
            }) if registration == std::path::Path::new(&source)
                && target.as_deref() == (mode.len()==3).then_some(std::path::Path::new(&output))
        ));
        for index in 2..args.len() {
            let mut incomplete = args.clone();
            incomplete.remove(index);
            assert!(parse_recovery_owned(incomplete).is_err());
        }
        for extra in ["--write", "--inspect", "--force", "--verify-projection"] {
            let mut invalid = args.clone();
            invalid.push(extra.to_owned());
            assert!(parse_recovery_owned(invalid).is_err());
        }
    }
    assert!(
        parse_recovery_owned(strings(
            &[base.as_slice(), &["--output", &source, "--write"]].concat()
        ))
        .is_err()
    );
    assert!(!std::path::Path::new(&output).exists());
}

#[test]
fn verify_interrupted_projection_requires_exact_inputs_and_excludes_write() {
    let fixture = RecoveryArgumentFixture::new("inputs-projection");
    let approval = fixture.file("approval.json");
    let output = fixture.new_path("unused-result.json");
    let digest = "b".repeat(64);
    let args = strings(&[
        "inputs",
        "continue-interrupted-copy",
        "--approval",
        &approval,
        "--approval-sha256",
        &digest,
        "--output",
        &output,
        "--verify-projection",
    ]);
    assert!(matches!(
        parse_recovery_owned(args.clone()).unwrap(),
        RecoveryCommand::Inputs(RecoveryInputsCommand::VerifyInterruptedProjection {
            approval: source, approval_sha256, output: target
        }) if source == std::path::Path::new(&approval)
            && approval_sha256 == digest && target == std::path::Path::new(&output)
    ));
    for index in 2..args.len() {
        let mut incomplete = args.clone();
        incomplete.remove(index);
        assert!(parse_recovery_owned(incomplete).is_err());
    }
    let uppercase = digest.to_ascii_uppercase();
    for (index, value) in [
        (1, "observe-interrupted-copy"),
        (1, "review-interrupted-copy"),
        (2, "--request"),
        (3, output.as_str()),
        (5, "unchecked"),
        (5, uppercase.as_str()),
        (7, approval.as_str()),
        (8, "--verify-projections"),
    ] {
        let mut changed = args.clone();
        changed[index] = value.to_owned();
        assert!(parse_recovery_owned(changed).is_err());
    }
    let mut reordered = args.clone();
    reordered[2..6].rotate_left(2);
    assert!(parse_recovery_owned(reordered).is_err());
    for (index, extra) in [(8, "--write"), (9, "--write"), (9, "--verify-projection")] {
        let mut mixed = args.clone();
        mixed.insert(index, extra.to_owned());
        assert!(parse_recovery_owned(mixed).is_err());
    }
    assert!(!std::path::Path::new(&output).exists());
}

#[test]
fn plan_timings_preserve_the_exact_private_request_and_write_policy() {
    let fixture = RecoveryArgumentFixture::new("plan-timings");
    let plan = fixture.file("plan.json");
    let target = fixture.file("target.json");
    let output = fixture.new_path("output.json");
    let root = super::workspace::root_dir();
    let inputs = strings(&[
        "--backup-receipt",
        &target,
        "--candidate-sources",
        &target,
        "--arm-input",
        &target,
        "--fresh-target-verify",
        &target,
        "--product-plan",
        &target,
    ]);
    for (extra, writes) in [
        (vec![], false),
        (strings(&["--target-plan", &target]), false),
        (inputs.clone(), false),
        (
            [inputs, strings(&["--output", &output, "--write"])].concat(),
            true,
        ),
    ] {
        let mut args = [strings(&["plan", "--plan", &plan]), extra].concat();
        let protocol = |args, enabled| {
            let RecoveryCommand::Reference(command) = parse_recovery_owned(args).unwrap() else {
                panic!("未解析出参考计划")
            };
            assert!(
                matches!(&command, RecoveryReferenceCommand::Plan(options) if options.timings == enabled)
            );
            assert_eq!(command.writes(), writes);
            super::recovery::reference::protocol_at(&command, &root).unwrap()
        };
        let plain = protocol(args.clone(), false);
        args.push("--timings".into());
        assert_eq!(protocol(args.clone(), true), plain);
        args.push("--timings".into());
        assert!(parse_recovery_owned(args).is_err());
    }
    for args in [
        strings(&["plan", "--plan", &plan, "--timings", "--write"]),
        strings(&["plan", "--plan", &plan, "--timings", "1"]),
        strings(&["check-dataset", "--plan", &plan, "--timings"]),
    ] {
        assert!(parse_recovery_owned(args).is_err());
    }
    assert!(!std::path::Path::new(&output).exists());
}

#[test]
fn recovery_input_timings_only_accept_independent_candidate_plans() {
    let fixture = RecoveryArgumentFixture::new("input-timings");
    let file = fixture.file("evidence.json");
    let work = fixture.new_path("work");
    let output = fixture.new_path("output.json");
    let candidate = strings(&[
        "--arm-input",
        &file,
        "--side",
        "candidate",
        "--id",
        "candidate-r1",
    ]);
    let reference = [
        strings(&["inputs", "reference", "--work-dir", &work]),
        candidate.clone(),
    ]
    .concat();
    let product = [
        strings(&[
            "inputs",
            "product",
            "--reference-plan",
            &file,
            "--backup-receipt",
            &file,
            "--fresh-target-verify",
            &file,
            "--fault-at",
            "2026-09-12T00:00:00.000Z",
        ]),
        candidate,
    ]
    .concat();
    for (prefix, source, other) in [
        (
            reference,
            strings(&["--independent-b1"]),
            strings(&["--fresh-target-verify", &file]),
        ),
        (
            product,
            strings(&["--candidate-sources", &file]),
            strings(&["--comparison-sources", &file]),
        ),
    ] {
        let legacy = [prefix.clone(), other].concat();
        assert!(parse_recovery_owned(legacy.clone()).is_ok());
        assert!(parse_recovery_owned([legacy, strings(&["--timings"])].concat()).is_err());
        let mut args = [prefix, source].concat();
        let read = |args| match parse_recovery_owned(args).unwrap() {
            RecoveryCommand::Inputs(RecoveryInputsCommand::Reference(options)) => {
                (options.timings, options.publication.is_some())
            }
            RecoveryCommand::Inputs(RecoveryInputsCommand::Product(options)) => {
                (options.timings, options.publication.is_some())
            }
            _ => panic!("不是恢复输入"),
        };
        assert_eq!(read(args.clone()), (false, false));
        args.push("--timings".into());
        assert_eq!(read(args.clone()), (true, false));
        for extra in [
            strings(&["--timings"]),
            strings(&["1"]),
            strings(&["--write"]),
            strings(&["--output", &output]),
        ] {
            assert!(parse_recovery_owned([args.clone(), extra].concat()).is_err());
        }
        args.extend(strings(&["--output", &output, "--write"]));
        assert_eq!(read(args), (true, true));
    }
    assert!(!std::path::Path::new(&work).exists());
    assert!(!std::path::Path::new(&output).exists());
}

#[test]
fn runtime_register_timings_never_substitute_for_write() {
    use super::cli::RuntimeCommand;
    let fixture = RecoveryArgumentFixture::new("register-timings");
    let plan = fixture.file("reference.json");
    let target = fixture.file("target.json");
    let output = fixture.new_path("registration.json");
    let args = strings(&[
        "runtime",
        "register",
        "--plan",
        &plan,
        "--target-plan",
        &target,
        "--output",
        &output,
    ]);
    let parse = |extra: &[&str]| parse_recovery_owned([args.clone(), strings(extra)].concat());
    for (extra, enabled) in [
        (&["--write"][..], false),
        (&["--timings", "--write"][..], true),
    ] {
        assert!(
            matches!(parse(extra), Ok(RecoveryCommand::Runtime(RuntimeCommand::Register(options)))
            if options.timings == enabled)
        );
    }
    assert!(parse(&["--timings"]).is_err());
    assert!(parse(&["--timings", "--write", "--timings"]).is_err());
    assert!(parse(&["--timings", "1", "--write"]).is_err());
    assert!(!std::path::Path::new(&output).exists());
}
