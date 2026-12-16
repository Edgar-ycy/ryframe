use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::{
    cli::{CheckCommand, Command, RecoveryCommand, RuntimeCommand, SourceCommand, parse},
    recovery::source,
    workspace::root_dir,
};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Fixture {
    directory: PathBuf,
    files: Paths,
}

struct Paths {
    plan: PathBuf,
    target: PathBuf,
    registration: PathBuf,
    build: PathBuf,
    bindings: PathBuf,
    launch: PathBuf,
    receipt: PathBuf,
    owner: PathBuf,
    generation: PathBuf,
    export: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = root_dir().join(".local-tests").join(format!(
            "xtask-runtime-source-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&directory).unwrap();
        let files = Paths {
            plan: write(&directory, "reference plan.json"),
            target: write(&directory, "target plan.json"),
            registration: write(&directory, "registration.json"),
            build: write(&directory, "build.json"),
            bindings: write(&directory, "bindings.json"),
            launch: write(&directory, "runtime-launch.json"),
            receipt: write(&directory, "runtime.json"),
            owner: write(&directory, "owner.json"),
            generation: write(&directory, "source-generation.json"),
            export: write(&directory, "source-export.json"),
        };
        Self { directory, files }
    }

    fn runtime_prefix(&self, operation: &str) -> Vec<String> {
        strings(&["check", "recovery", "runtime", operation])
    }

    fn source_arguments(&self) -> Vec<String> {
        vec![
            "--source-backend".into(),
            text(&root_dir()),
            "--source-frontend".into(),
            text(&self.directory),
        ]
    }

    fn control_arguments(&self) -> Vec<String> {
        vec![
            "--runtime-registration".into(),
            text(&self.files.registration),
            "--target-plan".into(),
            text(&self.files.target),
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

fn write(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, b"{}\n").unwrap();
    path
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn parsed_recovery(arguments: Vec<String>) -> RecoveryCommand {
    match parse(arguments).unwrap().command {
        Command::Check(CheckCommand::Recovery(command)) => command,
        _ => panic!("命令没有解析为 recovery"),
    }
}

#[test]
fn parses_runtime_build_registration_and_start_into_typed_requests() {
    let fixture = Fixture::new();
    let build_output = fixture.directory.join("new-build.json");
    let mut build = fixture.runtime_prefix("build");
    build.extend(fixture.source_arguments());
    build.extend(strings(&[
        "--expected-head",
        SHA_A,
        "--expected-frontend-head",
        SHA_B,
        "--output",
        build_output.to_str().unwrap(),
        "--write",
    ]));
    let RecoveryCommand::Runtime(RuntimeCommand::Build(_)) = parsed_recovery(build) else {
        panic!("Build没有解析为原生请求")
    };
    assert!(!build_output.exists());

    let mut register = fixture.runtime_prefix("register");
    register.extend(strings(&[
        "--plan",
        fixture.files.plan.to_str().unwrap(),
        "--target-plan",
        fixture.files.target.to_str().unwrap(),
        "--output",
        fixture
            .directory
            .join("new-registration.json")
            .to_str()
            .unwrap(),
        "--write",
    ]));
    let mut without_write = register.clone();
    without_write.pop();
    assert!(parse(without_write).is_err());
    let RecoveryCommand::Runtime(RuntimeCommand::Register(_)) = parsed_recovery(register) else {
        panic!("Register没有解析为原生请求")
    };
    assert!(!fixture.directory.join("new-registration.json").exists());

    let mut start = fixture.runtime_prefix("start");
    start.extend(fixture.control_arguments());
    start.extend(fixture.source_arguments());
    start.extend(strings(&[
        "--build-receipt",
        fixture.files.build.to_str().unwrap(),
        "--bindings",
        fixture.files.bindings.to_str().unwrap(),
        "--timeout",
        "12.5",
        "--write",
    ]));
    let mut without_write = start.clone();
    without_write.pop();
    assert!(parse(without_write).is_err());
    let RecoveryCommand::Runtime(RuntimeCommand::Start(start)) = parsed_recovery(start) else {
        panic!("start 没有解析为结构化请求")
    };
    assert_eq!(start.timeout, std::time::Duration::from_millis(12_500));
}

#[test]
fn parses_runtime_control_and_receipt_operations_into_typed_requests() {
    let fixture = Fixture::new();
    let mut status = fixture.runtime_prefix("status");
    status.extend(fixture.control_arguments());
    let mut with_write = status.clone();
    with_write.push("--write".into());
    assert!(parse(with_write).is_err());
    let RecoveryCommand::Runtime(RuntimeCommand::Status(_, false)) =
        parsed_recovery(status.clone())
    else {
        panic!("Status没有解析为原生只读请求")
    };
    status.push("--timings".into());
    assert!(matches!(
        parsed_recovery(status.clone()),
        RecoveryCommand::Runtime(RuntimeCommand::Status(_, true))
    ));
    status.push("--timings".into());
    assert!(parse(status).is_err());

    let mut stop = fixture.runtime_prefix("stop");
    stop.extend(fixture.control_arguments());
    stop.extend(strings(&["--generation", "2"]));
    assert!(parse(stop.clone()).is_err());
    stop.push("--write".into());
    let RecoveryCommand::Runtime(RuntimeCommand::Stop(_)) = parsed_recovery(stop) else {
        panic!("Stop 没有解析为原生写请求")
    };

    let mut recover = fixture.runtime_prefix("recover");
    recover.extend(fixture.control_arguments());
    recover.extend(strings(&["--generation", "2"]));
    recover.extend(vec![
        "--owner".into(),
        text(&fixture.files.owner),
        "--write".into(),
    ]);
    let RecoveryCommand::Runtime(RuntimeCommand::Recover(_)) = parsed_recovery(recover) else {
        panic!("Recover 没有解析为原生写请求")
    };

    let mut bind = fixture.runtime_prefix("bind");
    bind.extend(fixture.source_arguments());
    bind.extend(vec![
        "--build-receipt".into(),
        text(&fixture.files.build),
        "--launch-receipt".into(),
        text(&fixture.files.launch),
        "--bindings".into(),
        text(&fixture.files.bindings),
        "--output".into(),
        text(&fixture.directory.join("new-runtime.json")),
        "--write".into(),
    ]);
    assert!(matches!(
        parsed_recovery(bind),
        RecoveryCommand::Runtime(RuntimeCommand::Bind(_))
    ));

    let mut verify = fixture.runtime_prefix("verify");
    verify.extend(fixture.source_arguments());
    verify.extend(vec![
        "--bindings".into(),
        text(&fixture.files.bindings),
        "--receipt".into(),
        text(&fixture.files.receipt),
    ]);
    assert!(matches!(
        parsed_recovery(verify),
        RecoveryCommand::Runtime(RuntimeCommand::Verify(_))
    ));
}

#[test]
fn parses_source_operations_and_validates_native_paths() {
    let fixture = Fixture::new();
    let mut verify = strings(&["check", "recovery", "source", "verify"]);
    let source_output = fixture
        .directory
        .join("new-generation/verification/source-runtime.json");
    verify.extend(vec![
        "--source-generation".into(),
        text(&fixture.files.generation),
        "--output".into(),
        text(&source_output),
        "--write".into(),
    ]);
    let RecoveryCommand::Source(command @ SourceCommand::Verify(_)) = parsed_recovery(verify)
    else {
        panic!("source verify 没有解析为结构化请求")
    };
    source::validate_command(&command, &root_dir()).unwrap();

    fs::create_dir_all(source_output.parent().unwrap()).unwrap();
    let mut recover = strings(&["check", "recovery", "source", "verify-recover"]);
    recover.extend(vec![
        "--source-generation".into(),
        text(&fixture.files.generation),
        "--output".into(),
        text(&source_output),
        "--write".into(),
    ]);
    let RecoveryCommand::Source(command @ SourceCommand::VerifyRecover(_)) =
        parsed_recovery(recover)
    else {
        panic!("source verify-recover 没有解析为结构化请求")
    };
    source::validate_command(&command, &root_dir()).unwrap();

    let comparison = comparison_arguments(&fixture);
    assert!(matches!(
        parsed_recovery(comparison),
        RecoveryCommand::Source(SourceCommand::ComparisonCapture(_))
    ));
    let receipt = fixture.files.receipt.to_str().unwrap();
    assert!(matches!(
        parsed_recovery(strings(&[
            "check",
            "recovery",
            "source",
            "comparison-verify",
            "--receipt",
            receipt,
        ])),
        RecoveryCommand::Source(SourceCommand::ComparisonVerify { .. })
    ));
}

#[test]
fn candidate_export_incident_is_read_only_and_distinct_from_complete_export() {
    let fixture = Fixture::new();
    let ledger = fixture.directory.join("candidate-source-export");
    fs::create_dir(&ledger).unwrap();
    let mut args = strings(&[
        "check",
        "recovery",
        "source",
        "candidate-export-incident",
        "--ledger",
    ]);
    args.push(text(&ledger));
    let RecoveryCommand::Source(command @ SourceCommand::CandidateExportIncident { .. }) =
        parsed_recovery(args.clone())
    else {
        panic!("候选导出事故必须使用独立只读入口");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    for extra in [
        vec!["--write"],
        vec!["--plan"],
        vec!["--receipt", "other.json"],
        vec!["--ledger", "other"],
    ] {
        let mut invalid = args.clone();
        invalid.extend(strings(&extra));
        assert!(parse(invalid).is_err());
    }
    assert!(fs::read_dir(ledger).unwrap().next().is_none());
}

#[test]
fn candidate_export_restart_rustfs_requires_original_ledger_review_and_explicit_write() {
    let fixture = Fixture::new();
    let ledger = fixture.directory.join("candidate-source-export");
    fs::create_dir(&ledger).unwrap();
    let review = write(&fixture.directory, "remount review.json");
    let args = |operation: &str, paths: &[&str]| {
        let mut values = strings(&["check", "recovery", "source", operation]);
        values.extend(strings(paths));
        values
    };
    let directory = text(&ledger);
    let file = text(&review);
    let paths = ["--ledger", directory.as_str(), "--review", file.as_str()];
    let restart = "candidate-export-restart-rustfs";
    let mut valid = args(restart, &paths);
    assert!(
        parse(valid.clone())
            .unwrap_err()
            .to_string()
            .contains("--write")
    );
    valid.push("--write".into());
    let RecoveryCommand::Source(command @ SourceCommand::CandidateExportRestartRustfs { .. }) =
        parsed_recovery(valid.clone())
    else {
        panic!("候选导出 RustFS 接续必须使用独立写入入口");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateExportRestartRustfs {
        ledger: selected, review: evidence
    } if selected == ledger && evidence == review)
    );
    for extra in [
        vec!["--write"],
        vec!["--help"],
        vec!["--plan"],
        vec!["--unknown"],
        vec!["--ledger", &directory],
        vec!["--review", &file],
        vec!["--receipt", &file],
    ] {
        let mut invalid = valid.clone();
        invalid.extend(strings(&extra));
        assert!(parse(invalid).is_err());
    }
    let wrong = text(&fixture.directory);
    let absent = text(&fixture.directory.join("absent.json"));
    let outside = text(&root_dir().join("Cargo.toml"));
    for invalid in [
        vec!["--ledger", &directory, "--write"],
        vec!["--review", &file, "--write"],
        vec!["--ledger", &file, "--review", &file, "--write"],
        vec!["--ledger", &wrong, "--review", &file, "--write"],
        vec!["--ledger", &directory, "--review", &directory, "--write"],
        vec!["--ledger", &directory, "--review", &absent, "--write"],
        vec!["--ledger", &directory, "--review", &outside, "--write"],
    ] {
        assert!(parse(args(restart, &invalid)).is_err());
    }
    let mut incident = args("candidate-export-incident", &paths);
    assert!(matches!(
        parsed_recovery(incident.clone()),
        RecoveryCommand::Source(SourceCommand::CandidateExportIncident {
            review: Some(_),
            ..
        })
    ));
    incident.push("--write".into());
    assert!(parse(incident).is_err());
    fs::remove_file(&review).unwrap();
    let stale = SourceCommand::CandidateExportRestartRustfs {
        ledger: ledger.clone(),
        review,
    };
    assert!(source::validate_command(&stale, &root_dir()).is_err());
    assert!(fs::read_dir(ledger).unwrap().next().is_none());
}

#[test]
fn candidate_export_resume_requires_one_write_and_same_ledger_first_successor() {
    let fixture = Fixture::new();
    let create = |name: &str| {
        let ledger = fixture.directory.join(name);
        let results = ledger.join("rustfs-successor/results");
        fs::create_dir_all(&results).unwrap();
        (ledger, write(&results, "0001.json"))
    };
    let (ledger, successor) = create("candidate-source-export");
    let (_, other) = create("other/candidate-source-export");
    let (wrong, wrong_receipt) = create("wrong");
    let results = successor.parent().unwrap();
    let second = write(results, "0002.json");
    let args = |root: &Path, receipt: &Path| {
        let mut values = strings(&["check", "recovery", "source", "candidate-export-resume"]);
        values.extend([
            "--ledger".into(),
            text(root),
            "--successor".into(),
            text(receipt),
            "--write".into(),
        ]);
        values
    };
    let valid = args(&ledger, &successor);
    let RecoveryCommand::Source(command @ SourceCommand::CandidateExportResume { .. }) =
        parsed_recovery(valid.clone())
    else {
        panic!("候选导出接续未解析为独立写入请求");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateExportResume { ledger: root, successor: receipt }
        if root == ledger && receipt == successor)
    );
    let mut sealed = valid.clone();
    sealed[3] = "candidate-export-seal".into();
    let RecoveryCommand::Source(command @ SourceCommand::CandidateExportSeal { .. }) =
        parsed_recovery(sealed.clone())
    else {
        panic!("接续导出封口不得重新采集");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateExportSeal { ledger: root, successor: receipt }
        if root == ledger && receipt == successor)
    );
    for valid in [&valid, &sealed] {
        for missing in [4..6, 6..8, 8..9] {
            let mut invalid = valid.clone();
            invalid.drain(missing);
            assert!(parse(invalid).is_err());
        }
        for extra in [
            vec!["--write"],
            vec!["--plan"],
            vec!["--help"],
            vec!["--unknown"],
            vec!["--ledger", &valid[5]],
            vec!["--successor", &valid[7]],
            vec!["--review", &valid[7]],
        ] {
            let mut invalid = valid.clone();
            invalid.extend(strings(&extra));
            assert!(parse(invalid).is_err());
        }
    }
    for (root, receipt) in [
        (&ledger, &other),
        (&ledger, &second),
        (&wrong, &wrong_receipt),
        (&ledger, &ledger),
        (&successor, &successor),
        (&ledger, &fixture.files.receipt),
    ] {
        assert!(parse(args(root, receipt)).is_err());
        let mut invalid = args(root, receipt);
        invalid[3] = "candidate-export-seal".into();
        assert!(parse(invalid).is_err());
        let forged = SourceCommand::CandidateExportResume {
            ledger: root.to_owned(),
            successor: receipt.to_owned(),
        };
        assert!(source::validate_command(&forged, &root_dir()).is_err());
    }
    for operation in [
        "candidate-export-restart-rustfs",
        "candidate-export-incident",
    ] {
        let mut invalid = valid.clone();
        invalid[3] = operation.into();
        assert!(parse(invalid).is_err());
    }
    fs::remove_file(&successor).unwrap();
    assert!(parse(valid).is_err());
    assert!(
        source::validate_command(
            &SourceCommand::CandidateExportResume { ledger, successor },
            &root_dir()
        )
        .is_err()
    );
}

#[test]
fn candidate_export_resume_inspect_is_read_only_and_requires_exact_successor() {
    let fixture = Fixture::new();
    let ledger = fixture.directory.join("candidate-source-export");
    let results = ledger.join("rustfs-successor/results");
    fs::create_dir_all(&results).unwrap();
    let successor = write(&results, "0001.json");
    let mut args = strings(&[
        "check",
        "recovery",
        "source",
        "candidate-export-resume-inspect",
    ]);
    args.extend([
        "--ledger".into(),
        text(&ledger),
        "--successor".into(),
        text(&successor),
    ]);
    let RecoveryCommand::Source(command @ SourceCommand::CandidateExportResumeInspect { .. }) =
        parsed_recovery(args.clone())
    else {
        panic!("候选导出接续核验必须使用独立只读入口");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateExportResumeInspect { ledger: root, successor: receipt }
        if root == ledger && receipt == successor)
    );
    for extra in [
        vec!["--write"],
        vec!["--plan"],
        vec!["--help", "--write"],
        vec!["--review", &args[7]],
        vec!["--successor", &args[7]],
        vec!["--ledger", &args[5]],
    ] {
        let mut invalid = args.clone();
        invalid.extend(strings(&extra));
        assert!(parse(invalid).is_err());
    }
    for missing in [4..6, 6..8] {
        let mut invalid = args.clone();
        invalid.drain(missing);
        assert!(parse(invalid).is_err());
    }
    let other = fixture
        .directory
        .join("other/candidate-source-export/rustfs-successor/results");
    fs::create_dir_all(&other).unwrap();
    let foreign = write(&other, "0001.json");
    args[7] = text(&foreign);
    assert!(parse(args).is_err());
    let forged = SourceCommand::CandidateExportResumeInspect {
        ledger,
        successor: foreign,
    };
    assert!(source::validate_command(&forged, &root_dir()).is_err());
    assert_eq!(fs::read(&successor).unwrap(), b"{}\n");
    assert_eq!(fs::read_dir(results).unwrap().count(), 1);
}

#[test]
fn candidate_stop_resume_requires_original_receipt_and_explicit_write() {
    let fixture = Fixture::new();
    let verification = fixture.directory.join("verification");
    fs::create_dir(&verification).unwrap();
    let receipt = write(&verification, "source-runtime.json");
    let mut args = strings(&["check", "recovery", "source", "candidate-stop-resume"]);
    args.extend(["--receipt".into(), text(&receipt)]);
    assert!(
        parse(args.clone())
            .unwrap_err()
            .to_string()
            .contains("--write")
    );
    args.push("--write".into());
    let RecoveryCommand::Source(command @ SourceCommand::CandidateStopResume { .. }) =
        parsed_recovery(args.clone())
    else {
        panic!("候选停止接续未解析为独立写入操作");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateStopResume {receipt: path} if path == receipt)
    );
    for extra in [
        vec!["--write"],
        vec!["--plan"],
        vec!["--output", "new.json"],
        vec!["--receipt", "other.json"],
    ] {
        let mut rejected = args.clone();
        rejected.extend(strings(&extra));
        assert!(parse(rejected).is_err());
    }
    args[5] = text(&fixture.files.receipt);
    assert!(parse(args).is_err());
    assert!(!fixture.directory.join("candidate-closeout").exists());
}

#[test]
fn successor_relationship_requires_approved_receipt_and_original_relation() {
    let f = Fixture::new();
    let output = f.directory.join("successor.json");
    let mut base = strings(&[
        "check",
        "recovery",
        "source",
        "candidate-relationship",
        "--review",
        &text(&f.files.plan),
        "--candidate-environment",
        &text(&f.files.receipt),
        "--source-export-result",
        &text(&f.files.export),
        "--id",
        "candidate-next",
        "--output",
        &text(&output),
        "--write",
    ]);
    assert!(matches!(
        parsed_recovery(base.clone()),
        RecoveryCommand::Source(SourceCommand::CandidateRelationship(_))
    ));
    let args = strings(&[
        "--original-relationship",
        &text(&f.files.registration),
        "--environment-sha256",
        &"B".repeat(64),
    ]);
    assert!(parse([base.clone(), args.clone()].concat()).is_err());
    base[3] = "candidate-successor-relationship".into();
    for extra in [
        args[..2].to_vec(),
        args[2..].to_vec(),
        [args.clone(), args.clone()].concat(),
    ] {
        assert!(parse([base.clone(), extra].concat()).is_err());
    }
    let mut full = [base, args].concat();
    let RecoveryCommand::Source(command) = parsed_recovery(full.clone()) else {
        panic!("后继关系命令解析失败")
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command, SourceCommand::CandidateSuccessorRelationship(options,old,hash)
        if old==f.files.registration && options.output==output && hash=="b".repeat(64))
    );
    let mut preview = full.clone();
    preview.retain(|arg| arg != "--write");
    assert!(parse(preview).is_err());
    *full.last_mut().unwrap() = "Z".repeat(64);
    assert!(parse(full).is_err());
    assert!(!output.exists());
}

#[test]
fn successor_relationship_verification_requires_one_explicit_read_only_binding() {
    let f = Fixture::new();
    let args = strings(&[
        "check",
        "recovery",
        "source",
        "candidate-successor-relationship-verify",
        "--receipt",
        &text(&f.files.receipt),
        "--relationship-bytes",
        "123",
        "--relationship-sha256",
        &"A".repeat(64),
    ]);
    let RecoveryCommand::Source(command) = parsed_recovery(args.clone()) else {
        panic!("后继关系核验解析失败")
    };
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(
        matches!(command,SourceCommand::CandidateSuccessorRelationshipVerify{receipt,bytes:123,sha256}
        if receipt==f.files.receipt && sha256=="a".repeat(64))
    );
    for index in [4, 6, 8] {
        let mut missing = args.clone();
        missing.drain(index..index + 2);
        assert!(parse(missing).is_err());
        let mut duplicate = args.clone();
        duplicate.extend_from_slice(&args[index..index + 2]);
        assert!(parse(duplicate).is_err());
    }
    for (index, value) in [
        (5, "relative.json"),
        (7, "0"),
        (7, "001"),
        (7, "-3"),
        (9, "abcd"),
    ] {
        let mut altered = args.clone();
        altered[index] = value.into();
        assert!(parse(altered).is_err());
    }
    for extras in [
        strings(&["--write"]),
        strings(&["--help", "--write"]),
        strings(&["--output", &text(&f.directory.join("out.json"))]),
    ] {
        assert!(parse([args.clone(), extras].concat()).is_err());
    }
    assert!(!f.directory.join("out.json").exists());
}

#[test]
fn candidate_capture_only_accepts_native_candidate_arguments() {
    let fixture = Fixture::new();
    let comparison = comparison_arguments(&fixture);
    let mut arguments = strings(&["check", "recovery", "source", "candidate-capture"]);
    let (pairs, remainder) = comparison[4..comparison.len() - 1].as_chunks::<2>();
    assert!(remainder.is_empty());
    for pair in pairs {
        if let Some(role) = pair[0].strip_prefix("--b1-") {
            arguments.extend([format!("--candidate-{role}"), pair[1].clone()]);
        } else if matches!(pair[0].as_str(), "--source-export-result" | "--output") {
            arguments.extend_from_slice(pair);
        }
    }
    assert!(parse(arguments.clone()).is_err());
    arguments.push("--write".into());
    let RecoveryCommand::Source(command @ SourceCommand::CandidateCapture(_)) =
        parsed_recovery(arguments.clone())
    else {
        panic!("候选来源采集没有解析为原生请求");
    };
    source::validate_command(&command, &root_dir()).unwrap();
    arguments.extend_from_slice(&comparison[4..6]);
    assert!(parse(arguments).is_err());
    assert!(!fixture.directory.join("comparison.json").exists());
}

#[test]
fn source_verify_before_retry_requires_explicit_write_and_absolute_bound_paths() {
    let fixture = Fixture::new();
    let predecessor = write(&fixture.directory, "predecessor.json");
    let output = fixture
        .directory
        .join("generation/verification-retry/source-runtime.json");
    let mut arguments = strings(&[
        "check",
        "recovery",
        "source",
        "verify-before-retry",
        "--source-generation",
        fixture.files.generation.to_str().unwrap(),
        "--predecessor",
        predecessor.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
    ]);
    assert!(
        parse(arguments.clone())
            .unwrap_err()
            .to_string()
            .contains("--write")
    );
    arguments.push("--write".into());
    let RecoveryCommand::Source(command @ SourceCommand::VerifyBeforeRetry(_)) =
        parsed_recovery(arguments.clone())
    else {
        panic!("source verify-before-retry 没有解析为结构化写入请求")
    };
    let SourceCommand::VerifyBeforeRetry(options) = &command else {
        unreachable!()
    };
    assert_eq!(options.source_generation, fixture.files.generation);
    assert_eq!(options.predecessor, predecessor);
    assert_eq!(options.output, output);
    source::validate_command(&command, &root_dir()).unwrap();
    assert!(!output.parent().unwrap().exists());

    let mut missing = arguments.clone();
    let predecessor_index = missing
        .iter()
        .position(|arg| arg == "--predecessor")
        .unwrap();
    drop(missing.drain(predecessor_index..=predecessor_index + 1));
    assert!(
        parse(missing)
            .unwrap_err()
            .to_string()
            .contains("--predecessor")
    );

    let backend = root_dir();
    for (flag, path) in [
        (
            "--source-generation",
            fixture
                .files
                .generation
                .strip_prefix(&backend)
                .unwrap()
                .into(),
        ),
        (
            "--predecessor",
            predecessor.strip_prefix(&backend).unwrap().into(),
        ),
        ("--predecessor", backend.join("Cargo.toml")),
        ("--output", output.strip_prefix(&backend).unwrap().into()),
        ("--output", output.with_file_name("retry.json")),
        (
            "--output",
            output
                .parent()
                .unwrap()
                .with_file_name("verification")
                .join("source-runtime.json"),
        ),
    ] {
        let mut invalid = arguments.clone();
        let index = invalid.iter().position(|arg| arg == flag).unwrap();
        invalid[index + 1] = text(&path);
        assert!(parse(invalid).is_err(), "{flag}");
    }
    assert!(!output.parent().unwrap().exists());
}

#[test]
fn source_verify_before_retry_plan_has_the_pre_producer_check_and_original_stages() {
    let prefix = ["check", "recovery", "source", "verify-before-retry"];
    let mut arguments = strings(&prefix);
    arguments.push("--plan".into());
    let RecoveryCommand::Source(command @ SourceCommand::VerifyBeforeRetryPlan) =
        parsed_recovery(arguments.clone())
    else {
        panic!("source verify-before-retry --plan 没有解析为只读计划")
    };
    source::validate_command(&command, Path::new("nonexistent-backend")).unwrap();
    for extra in [
        ["--write"].as_slice(),
        ["--predecessor", "no-file"].as_slice(),
    ] {
        let mut invalid = arguments.clone();
        invalid.extend(strings(extra));
        assert!(parse(invalid).is_err());
    }
    for operation in ["verify", "verify-recover"] {
        assert!(
            parse(strings(&[
                "check", "recovery", "source", operation, "--plan"
            ]))
            .is_err()
        );
    }

    let plan = source::evidence::source_runtime_verify_retry_plan().unwrap();
    let stages = plan.as_array().unwrap();
    assert_eq!(
        stages.first().and_then(serde_json::Value::as_str),
        Some("pre-producer-prefix")
    );
    let before = stages
        .iter()
        .position(|stage| stage == "capture-before")
        .unwrap();
    let producer = stages.iter().position(|stage| stage == "producer").unwrap();
    let publish = stages.iter().position(|stage| stage == "publish").unwrap();
    assert!(before < producer && producer < publish);
    assert_eq!(
        stages.last().and_then(serde_json::Value::as_str),
        Some("checkpoint")
    );
}

fn comparison_arguments(fixture: &Fixture) -> Vec<String> {
    let roots = (0..5)
        .map(|index| {
            let root = fixture.directory.join(format!("source-{index}"));
            fs::create_dir_all(root.join(".local-tests")).unwrap();
            fs::create_dir_all(root.join("dist/.vite")).unwrap();
            root
        })
        .collect::<Vec<_>>();
    let b0_build = write(&roots[1].join(".local-tests"), "build.json");
    let b0_environment = write(&roots[1].join(".local-tests"), "environment.json");
    let b1_build = write(&roots[3].join(".local-tests"), "build.json");
    let b1_environment = write(&roots[3].join(".local-tests"), "environment.json");
    let b0_frontend_build = write(&roots[2].join("dist/.vite"), "restore-build.json");
    let b1_frontend_build = write(&roots[4].join("dist/.vite"), "restore-build.json");
    vec![
        "check".into(),
        "recovery".into(),
        "source".into(),
        "comparison-capture".into(),
        "--b0-backend".into(),
        text(&roots[0]),
        "--b0-adapter-backend".into(),
        text(&roots[1]),
        "--b0-frontend".into(),
        text(&roots[2]),
        "--b0-backend-build".into(),
        text(&b0_build),
        "--b0-backend-environment".into(),
        text(&b0_environment),
        "--b0-frontend-build".into(),
        text(&b0_frontend_build),
        "--b1-backend".into(),
        text(&roots[3]),
        "--b1-frontend".into(),
        text(&roots[4]),
        "--b1-backend-build".into(),
        text(&b1_build),
        "--b1-backend-environment".into(),
        text(&b1_environment),
        "--b1-frontend-build".into(),
        text(&b1_frontend_build),
        "--source-export-result".into(),
        text(&fixture.files.export),
        "--output".into(),
        text(&fixture.directory.join("comparison.json")),
        "--write".into(),
    ]
}

#[test]
fn rejects_ambiguous_or_unsafe_runtime_and_source_arguments() {
    let fixture = Fixture::new();
    let mut valid_status = fixture.runtime_prefix("status");
    valid_status.extend(fixture.control_arguments());
    let mut duplicate = valid_status.clone();
    duplicate.extend(vec!["--target-plan".into(), text(&fixture.files.target)]);
    let mut read_write = valid_status.clone();
    read_write.push("--write".into());
    let mut unknown = valid_status.clone();
    unknown.extend(strings(&["--unknown", "value"]));
    for arguments in [duplicate, read_write, unknown] {
        assert!(parse(arguments).is_err());
    }

    let relative_source = strings(&[
        "check",
        "recovery",
        "runtime",
        "verify",
        "--source-backend",
        "relative",
        "--source-frontend",
        fixture.directory.to_str().unwrap(),
        "--bindings",
        fixture.files.bindings.to_str().unwrap(),
        "--receipt",
        fixture.files.receipt.to_str().unwrap(),
    ]);
    assert!(parse(relative_source).is_err());

    let mut missing_write = strings(&["check", "recovery", "source", "verify"]);
    missing_write.extend(vec![
        "--source-generation".into(),
        text(&fixture.files.generation),
        "--output".into(),
        text(&fixture.directory.join("source.json")),
    ]);
    assert!(parse(missing_write).is_err());
    let wrong_source_output = strings(&[
        "check",
        "recovery",
        "source",
        "verify",
        "--source-generation",
        fixture.files.generation.to_str().unwrap(),
        "--output",
        fixture.directory.join("source.json").to_str().unwrap(),
        "--write",
    ]);
    assert!(parse(wrong_source_output).is_err());
    let missing_recovery_output = fixture
        .directory
        .join("missing/verification/source-runtime.json");
    let missing_recovery = strings(&[
        "check",
        "recovery",
        "source",
        "verify-recover",
        "--source-generation",
        fixture.files.generation.to_str().unwrap(),
        "--output",
        missing_recovery_output.to_str().unwrap(),
        "--write",
    ]);
    assert!(parse(missing_recovery).is_err());

    let build_output = fixture.directory.join("relative-frontend-build.json");
    let mut relative_frontend = fixture.runtime_prefix("build");
    relative_frontend.extend(fixture.source_arguments());
    relative_frontend.extend(strings(&[
        "--expected-head",
        SHA_A,
        "--expected-frontend-head",
        SHA_B,
        "--output",
        build_output.to_str().unwrap(),
        "--write",
        "--frontend-dir",
        "relative-frontend",
    ]));
    assert!(parse(relative_frontend).is_err());

    let mut meaningless_frontend = valid_status;
    meaningless_frontend.extend(vec!["--frontend-dir".into(), text(&root_dir())]);
    assert!(parse(meaningless_frontend).is_err());
}

#[test]
fn rejects_invalid_runtime_values_and_source_relationships() {
    let fixture = Fixture::new();
    let mut verify = fixture.runtime_prefix("verify");
    verify.extend(fixture.source_arguments());
    verify.extend(vec![
        "--bindings".into(),
        text(&fixture.files.bindings),
        "--receipt".into(),
        text(&fixture.files.receipt),
    ]);
    let mut adapter_only = verify.clone();
    adapter_only.extend(strings(&[
        "--adapter-contract",
        "legacy-stable-readiness-b0-v1",
    ]));
    let mut product_only = verify.clone();
    product_only.extend(vec!["--product-backend".into(), text(&root_dir())]);
    let mut unknown_contract = verify;
    unknown_contract.extend(vec![
        "--adapter-contract".into(),
        "unknown".into(),
        "--product-backend".into(),
        text(&root_dir()),
    ]);
    for arguments in [adapter_only, product_only, unknown_contract] {
        assert!(parse(arguments).is_err());
    }

    let mut stop = fixture.runtime_prefix("stop");
    stop.extend(fixture.control_arguments());
    stop.extend(strings(&["--generation", "0", "--write"]));
    assert!(parse(stop).is_err());

    let mut build = fixture.runtime_prefix("build");
    build.extend(fixture.source_arguments());
    build.extend(vec![
        "--expected-head".into(),
        SHA_A.to_uppercase(),
        "--expected-frontend-head".into(),
        SHA_B.into(),
        "--output".into(),
        text(&fixture.directory.join("invalid-sha-build.json")),
        "--write".into(),
    ]);
    assert!(parse(build).is_err());

    let mut start = fixture.runtime_prefix("start");
    start.extend(fixture.control_arguments());
    start.extend(fixture.source_arguments());
    start.extend(vec![
        "--build-receipt".into(),
        text(&fixture.files.build),
        "--bindings".into(),
        text(&fixture.files.bindings),
    ]);
    start.extend(strings(&["--timeout", "NaN", "--write"]));
    assert!(parse(start).is_err());

    let mut duplicate_sources = comparison_arguments(&fixture);
    let b0 = option_value(&duplicate_sources, "--b0-backend");
    replace_option(&mut duplicate_sources, "--b1-frontend", b0);
    assert!(parse(duplicate_sources).is_err());

    let mut swapped_environment = comparison_arguments(&fixture);
    let b1_environment = option_value(&swapped_environment, "--b1-backend-environment");
    let index = swapped_environment
        .iter()
        .position(|value| value == "--b0-backend-environment")
        .unwrap();
    swapped_environment[index + 1] = b1_environment;
    assert!(parse(swapped_environment).is_err());

    let mut wrong_receipt = comparison_arguments(&fixture);
    replace_option(
        &mut wrong_receipt,
        "--b0-frontend-build",
        text(&fixture.files.build),
    );
    assert!(parse(wrong_receipt).is_err());
}

#[test]
fn rejects_linked_external_source_before_private_protocol_creation() {
    let fixture = Fixture::new();
    let target = fixture.directory.join("external-source");
    let linked = fixture.directory.join("linked-source");
    fs::create_dir(&target).unwrap();
    create_directory_link(&target, &linked);
    let mut verify = fixture.runtime_prefix("verify");
    verify.extend(fixture.source_arguments());
    verify.extend(vec![
        "--bindings".into(),
        text(&fixture.files.bindings),
        "--receipt".into(),
        text(&fixture.files.receipt),
    ]);
    replace_option(&mut verify, "--source-backend", text(&linked));
    assert!(parse(verify).is_err());
    #[cfg(unix)]
    fs::remove_file(&linked).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&linked).unwrap();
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

fn option_value(arguments: &[String], name: &str) -> String {
    let index = arguments.iter().position(|value| value == name).unwrap();
    arguments[index + 1].clone()
}

fn replace_option(arguments: &mut [String], name: &str, value: String) {
    let index = arguments
        .iter()
        .position(|current| current == name)
        .unwrap();
    arguments[index + 1] = value;
}

#[test]
fn help_is_rendered_by_the_typed_public_entry_without_filesystem_access() {
    for arguments in [
        strings(&["check", "recovery", "runtime", "--help"]),
        strings(&["check", "recovery", "runtime", "register", "--help"]),
        strings(&["check", "recovery", "source", "--help"]),
        strings(&["check", "recovery", "source", "comparison-verify", "--help"]),
    ] {
        assert!(matches!(
            parsed_recovery(arguments),
            RecoveryCommand::Runtime(RuntimeCommand::Help(_))
                | RecoveryCommand::Source(SourceCommand::Help(_))
        ));
    }
}

fn resume_arguments(fixture: &Fixture) -> (tempfile::TempDir, Vec<String>, PathBuf) {
    let backend = root_dir();
    let external = tempfile::tempdir_in(backend.parent().unwrap()).unwrap();
    let predecessor = write(external.path(), "exit.json");
    let output = fixture
        .directory
        .join("generation/verification-retry-resume/source-runtime.json");
    let arguments = strings(&[
        "check",
        "recovery",
        "source",
        "verify-before-resume",
        "--source-generation",
        fixture.files.generation.to_str().unwrap(),
        "--predecessor",
        predecessor.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--write",
    ]);
    (external, arguments, output)
}

#[test]
fn source_verify_before_resume_accepts_an_external_absolute_exit_receipt_without_writing() {
    let fixture = Fixture::new();
    let (external, arguments, output) = resume_arguments(&fixture);
    assert!(external.path().is_absolute());
    assert!(!external.path().starts_with(root_dir()));
    let predecessor = external.path().join("exit.json");
    let original = fs::read(&predecessor).unwrap();
    let RecoveryCommand::Source(SourceCommand::VerifyBeforeResume(options)) =
        parsed_recovery(arguments)
    else {
        panic!("source verify-before-resume 没有解析为结构化写入请求")
    };
    assert_eq!(options.source_generation, fixture.files.generation);
    assert_eq!(options.predecessor, predecessor);
    assert_eq!(options.output, output);
    assert_eq!(fs::read(&predecessor).unwrap(), original);
    assert!(!output.parent().unwrap().exists());
}

#[test]
fn source_verify_before_resume_rejects_missing_duplicate_extra_and_plan_arguments() {
    let fixture = Fixture::new();
    let (_external, arguments, output) = resume_arguments(&fixture);
    let mut without_write = arguments.clone();
    assert_eq!(without_write.pop().as_deref(), Some("--write"));
    assert!(
        parse(without_write)
            .unwrap_err()
            .to_string()
            .contains("--write")
    );
    for flag in ["--source-generation", "--predecessor", "--output"] {
        let index = arguments.iter().position(|value| value == flag).unwrap();
        let mut missing = arguments.clone();
        drop(missing.drain(index..=index + 1));
        assert!(parse(missing).is_err(), "缺少 {flag}");
        let mut duplicate = arguments.clone();
        duplicate.extend([flag.to_owned(), arguments[index + 1].clone()]);
        assert!(parse(duplicate).is_err(), "重复 {flag}");
    }
    for extra in [
        strings(&["--plan"]),
        strings(&["--write"]),
        strings(&["--timeout", "1"]),
        strings(&["--unknown", "value"]),
        strings(&["unexpected"]),
    ] {
        let mut invalid = arguments.clone();
        invalid.extend(extra);
        assert!(parse(invalid).is_err());
    }
    assert!(!output.parent().unwrap().exists());
}

#[test]
fn source_verify_before_resume_rejects_unmanaged_or_inexact_paths_and_missing_predecessors() {
    let fixture = Fixture::new();
    let (external, arguments, output) = resume_arguments(&fixture);
    let outside_source = write(external.path(), "source-generation.json");
    let wrong_leaf = write(external.path(), "observer.json");
    let backend = root_dir();
    for (flag, path) in [
        ("--source-generation", outside_source),
        ("--source-generation", backend.join("Cargo.toml")),
        (
            "--source-generation",
            fixture
                .files
                .generation
                .strip_prefix(&backend)
                .unwrap()
                .into(),
        ),
        ("--predecessor", wrong_leaf),
        ("--predecessor", PathBuf::from("exit.json")),
        ("--predecessor", external.path().join("missing/exit.json")),
        (
            "--output",
            external
                .path()
                .join("verification-retry-resume/source-runtime.json"),
        ),
        (
            "--output",
            backend.join("verification-retry-resume/source-runtime.json"),
        ),
        ("--output", output.strip_prefix(&backend).unwrap().into()),
        ("--output", output.with_file_name("resume.json")),
        (
            "--output",
            output
                .parent()
                .unwrap()
                .with_file_name("verification-retry")
                .join("source-runtime.json"),
        ),
    ] {
        let mut invalid = arguments.clone();
        replace_option(&mut invalid, flag, text(&path));
        assert!(parse(invalid).is_err(), "{flag}: {path:?}");
    }
    assert!(!output.parent().unwrap().exists());
}
