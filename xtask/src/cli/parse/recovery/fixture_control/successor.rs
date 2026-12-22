use crate::{
    cli::{
        CliError, FixtureArmMode, FixtureRelationshipMode, FixtureSuccessorArm,
        FixtureSuccessorArmInput, FixtureSuccessorCloseExpired, FixtureSuccessorCommand,
        FixtureSuccessorGeneration, FixtureSuccessorMeasurementObserve,
        FixtureSuccessorRelationship,
    },
    local_test_path::LocalTestPathKind,
};

use super::super::runtime_values::external_directory;
use super::{
    ParsedOptions, new_directory, output_file, parse_side, reject_write, require_write,
    valid_copy_name,
};

pub(super) fn parse(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let Some((operation, values)) = args.split_first() else {
        return Err(CliError::new("fixture successor 缺少明确操作"));
    };
    if matches!(operation.as_str(), "--help" | "-h") && values.is_empty() {
        return Ok(FixtureSuccessorCommand::Help);
    }
    if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureSuccessorCommand::Help);
    }
    match operation.as_str() {
        "relationship" => relationship(values),
        "generation-request" => generation(values),
        "arm-request" => arm(values),
        "arm-input" => arm_input(values),
        "close-expired" => close_expired(values),
        "measurement-observe" | "measurement-rebind" => measurement(operation, values),
        "dual-reconcile" => {
            let options = ParsedOptions::parse(values, &["--run-dir"])?;
            Ok(FixtureSuccessorCommand::DualReconcile {
                run_dir: options.path("--run-dir", LocalTestPathKind::ExistingDirectory)?,
                write: options.write,
            })
        }
        "reboot-storage" => {
            let options = ParsedOptions::parse(
                values,
                &["--run-dir", "--registration", "--terminal-sha256"],
            )?;
            let evidence = options.require("--terminal-sha256")?;
            if evidence.len() != 64 || !evidence.bytes().all(|v| v.is_ascii_hexdigit()) {
                return Err(CliError::new("需要原中断锁收口文件的完整 SHA-256"));
            }
            Ok(FixtureSuccessorCommand::RebootStorage {
                run_dir: options.path("--run-dir", LocalTestPathKind::ExistingDirectory)?,
                registration: input(&options, "--registration")?,
                evidence: evidence.to_ascii_lowercase(),
                write: options.write,
            })
        }
        "dual-restart" => {
            let options = ParsedOptions::parse(
                values,
                &[
                    "--run-dir",
                    "--registration",
                    "--request",
                    "--terminal-sha256",
                ],
            )?;
            require_write(&options, "successor dual-restart")?;
            let evidence = options.require("--terminal-sha256")?;
            if evidence.len() != 64 || !evidence.bytes().all(|v| v.is_ascii_hexdigit()) {
                return Err(CliError::new("需要双服务只读核验的完整 SHA-256"));
            }
            Ok(FixtureSuccessorCommand::DualRestart {
                run_dir: options.path("--run-dir", LocalTestPathKind::ExistingDirectory)?,
                registration: input(&options, "--registration")?,
                request: input(&options, "--request")?,
                evidence: evidence.to_ascii_lowercase(),
            })
        }
        "dual-terminal" => {
            let options = ParsedOptions::parse(values, &["--run-dir", "--registration"])?;
            reject_write(&options, "successor dual-terminal")?;
            Ok(FixtureSuccessorCommand::DualTerminal {
                run_dir: options.path("--run-dir", LocalTestPathKind::ExistingDirectory)?,
                registration: input(&options, "--registration")?,
            })
        }
        _ => Err(CliError::new(format!(
            "未知 fixture successor 操作：{operation}"
        ))),
    }
}

fn measurement(operation: &str, args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let rebind = operation == "measurement-rebind";
    let mut fields = vec!["--run-dir", "--plan", "--report", "--state", "--output"];
    if rebind {
        fields.push("--observation");
    }
    let options = ParsedOptions::parse(args, &fields)?;
    require_write(
        &options,
        if rebind {
            "successor measurement-rebind"
        } else {
            "successor measurement-observe"
        },
    )?;
    let inputs = FixtureSuccessorMeasurementObserve {
        run_dir: options.path("--run-dir", LocalTestPathKind::ExistingDirectory)?,
        plan: input(&options, "--plan")?,
        report: input(&options, "--report")?,
        state: input(&options, "--state")?,
        output: output_file(options.require("--output")?, "--output")?,
    };
    if rebind {
        Ok(FixtureSuccessorCommand::MeasurementRebind {
            inputs,
            observation: input(&options, "--observation")?,
        })
    } else {
        Ok(FixtureSuccessorCommand::MeasurementObserve(inputs))
    }
}

fn close_expired(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let options = ParsedOptions::parse(args, &["--runtime-registration", "--output"])?;
    require_write(&options, "successor close-expired")?;
    Ok(FixtureSuccessorCommand::CloseExpired(
        FixtureSuccessorCloseExpired {
            registration: input(&options, "--runtime-registration")?,
            output: output_file(options.require("--output")?, "--output")?,
        },
    ))
}

fn relationship(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let (options, candidate) = ParsedOptions::parse_with_switch(
        args,
        &[
            "--source-result",
            "--predecessor-review",
            "--predecessor-request",
            "--successor-review",
            "--seed-request",
            "--base-request",
            "--candidate-request",
            "--candidate-environment",
            "--id",
            "--output",
        ],
        Some("--candidate-recovery"),
    )?;
    require_write(&options, "successor relationship")?;
    let mode = if candidate {
        if ["--seed-request", "--base-request", "--candidate-request"]
            .iter()
            .any(|flag| options.optional(flag).is_some())
        {
            return Err(CliError::new("正式候选关系只接受 --candidate-environment"));
        }
        FixtureRelationshipMode::CandidateRecovery {
            environment: input(&options, "--candidate-environment")?,
        }
    } else {
        if options.optional("--candidate-environment").is_some() {
            return Err(CliError::new(
                "--candidate-environment 需要 --candidate-recovery",
            ));
        }
        FixtureRelationshipMode::Historical {
            seed: input(&options, "--seed-request")?,
            base: input(&options, "--base-request")?,
            candidate: input(&options, "--candidate-request")?,
        }
    };
    Ok(FixtureSuccessorCommand::Relationship(
        FixtureSuccessorRelationship {
            source_result: input(&options, "--source-result")?,
            predecessor_review: input(&options, "--predecessor-review")?,
            predecessor_request: input(&options, "--predecessor-request")?,
            successor_review: input(&options, "--successor-review")?,
            mode,
            id: valid_copy_name(options.require("--id")?, "--id")?,
            output: output_file(options.require("--output")?, "--output")?,
        },
    ))
}

fn generation(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let options = ParsedOptions::parse(
        args,
        &[
            "--successor",
            "--source-backend",
            "--expected-head",
            "--backend-build",
            "--maintenance-build",
            "--source-environment",
            "--config-dir",
            "--execution-source",
            "--id",
            "--adapter-contract",
            "--product-backend",
            "--output",
        ],
    )?;
    let output = paired_output(&options, "successor generation-request")?;
    let expected_head = options.require("--expected-head")?;
    if expected_head.len() != 40 || !expected_head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(CliError::new(
            "--expected-head 必须是 40 位十六进制 Git SHA",
        ));
    }
    let adapter_contract = options.optional("--adapter-contract");
    let product_backend = options.optional("--product-backend");
    if adapter_contract.is_some() != product_backend.is_some() {
        return Err(CliError::new(
            "--adapter-contract 与 --product-backend 必须同时指定",
        ));
    }
    if adapter_contract.is_some_and(|value| value != "legacy-stable-readiness-b0-v1") {
        return Err(CliError::new("--adapter-contract 不是已登记的 B0 适配关系"));
    }
    Ok(FixtureSuccessorCommand::GenerationRequest(
        FixtureSuccessorGeneration {
            successor: input(&options, "--successor")?,
            source_backend: external_directory(
                options.require("--source-backend")?,
                "--source-backend",
            )?,
            expected_head: expected_head.to_ascii_lowercase(),
            backend_build: input(&options, "--backend-build")?,
            maintenance_build: input(&options, "--maintenance-build")?,
            source_environment: input(&options, "--source-environment")?,
            config_dir: external_directory(options.require("--config-dir")?, "--config-dir")?,
            execution_source: options
                .optional("--execution-source")
                .map(|_| input(&options, "--execution-source"))
                .transpose()?,
            id: valid_copy_name(options.require("--id")?, "--id")?,
            adapter_contract: adapter_contract.map(ToOwned::to_owned),
            product_backend: product_backend
                .map(|value| external_directory(value, "--product-backend"))
                .transpose()?,
            output,
        },
    ))
}

fn arm(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let candidate = args.iter().any(|value| value == "--candidate-recovery");
    let flag = if candidate {
        "--candidate-recovery"
    } else {
        "--independent-b1"
    };
    let (options, selected) = ParsedOptions::parse_with_switch(
        args,
        &[
            "--successor",
            "--source-export-result",
            "--workspace",
            "--verification",
            "--id",
            "--side",
            "--copy-directory",
            "--output",
        ],
        Some(flag),
    )?;
    if selected && options.require("--side")? != "candidate" {
        return Err(CliError::new(format!(
            "{flag} 必须与 --side candidate 一起使用"
        )));
    }
    let mode = match (candidate, selected) {
        (true, _) => FixtureArmMode::CandidateRecovery,
        (false, true) => FixtureArmMode::B1Measurement,
        (false, false) => FixtureArmMode::Historical,
    };
    let output = paired_output(&options, "successor arm-request")?;
    let verification = options
        .optional("--verification")
        .map(|_| input(&options, "--verification"))
        .transpose()?;
    if verification.is_some() && mode != FixtureArmMode::CandidateRecovery {
        return Err(CliError::new("--verification 仅用于正式候选后继"));
    }
    Ok(FixtureSuccessorCommand::ArmRequest(FixtureSuccessorArm {
        verification,
        successor: input(&options, "--successor")?,
        source_export_result: input(&options, "--source-export-result")?,
        workspace: options.path("--workspace", LocalTestPathKind::ExistingDirectory)?,
        id: valid_copy_name(options.require("--id")?, "--id")?,
        side: parse_side(options.require("--side")?, false)?,
        mode,
        copy_directory: new_directory(options.require("--copy-directory")?, "--copy-directory")?,
        output,
    }))
}

fn paired_output(
    options: &ParsedOptions,
    operation: &str,
) -> Result<Option<std::path::PathBuf>, CliError> {
    match (options.optional("--output"), options.write) {
        (None, false) => {
            reject_write(options, operation)?;
            Ok(None)
        }
        (Some(value), true) => output_file(value, "--output").map(Some),
        _ => Err(CliError::new(format!(
            "{operation} 写入必须同时指定 --output 与 --write；默认预览不落盘"
        ))),
    }
}

fn arm_input(args: &[String]) -> Result<FixtureSuccessorCommand, CliError> {
    let (options, timings) =
        ParsedOptions::parse_with_switch(args, &["--request", "--run-dir"], Some("--timings"))?;
    require_write(&options, "successor arm-input")?;
    Ok(FixtureSuccessorCommand::ArmInput(
        FixtureSuccessorArmInput {
            timings,
            request: input(&options, "--request")?,
            run_dir: new_directory(options.require("--run-dir")?, "--run-dir")?,
        },
    ))
}

fn input(options: &ParsedOptions, name: &str) -> Result<std::path::PathBuf, CliError> {
    options.path(name, LocalTestPathKind::ExistingFile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_successor_cli_needs_exact_terminal_and_write_switch() {
        let directory = crate::workspace::root_dir();
        let local = directory.join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let work = fixture.path().join("service-run");
        std::fs::create_dir(&work).unwrap();
        let input = fixture.path().join("registration.json");
        std::fs::write(&input, b"{}").unwrap();
        let args = [
            "dual-restart",
            "--run-dir",
            work.to_str().unwrap(),
            "--registration",
            input.to_str().unwrap(),
            "--request",
            input.to_str().unwrap(),
            "--terminal-sha256",
            &"b".repeat(64),
            "--write",
        ]
        .map(str::to_owned);
        let valid = parse(&args).unwrap();
        assert!(valid.writes());
        assert_eq!(valid.operation(), "dual-restart");
        let mut reboot = args[..5].to_vec();
        reboot[0] = "reboot-storage".to_owned();
        reboot.extend_from_slice(&args[7..9]);
        assert_eq!(parse(&reboot).unwrap().operation(), "reboot-storage");
        assert!(!parse(&reboot).unwrap().writes());
        for i in 1..reboot.len() {
            let mut missing = reboot.clone();
            missing.remove(i);
            assert!(parse(&missing).is_err());
        }
        let mut short = reboot.clone();
        short[6].pop();
        assert!(parse(&short).is_err());
        reboot.push("--write".to_owned());
        assert!(parse(&reboot).unwrap().writes());
        reboot.push("--write".to_owned());
        assert!(parse(&reboot).is_err());
        let mut reconcile = vec![
            "dual-reconcile".to_owned(),
            args[1].clone(),
            args[2].clone(),
        ];
        assert!(!parse(&reconcile).unwrap().writes());
        reconcile.push("--write".to_owned());
        assert!(parse(&reconcile).unwrap().writes());
        reconcile.push("--write".to_owned());
        assert!(parse(&reconcile).is_err());
        assert!(parse(&args[..9]).is_err());
        for hash in ["b".repeat(63), "z".repeat(64), "0".repeat(65)] {
            let mut bad = args.clone();
            bad[8] = hash;
            assert!(parse(&bad).is_err());
        }
    }

    #[test]
    fn dual_terminal_cli_accepts_only_existing_original_inputs_without_write() {
        let local = crate::workspace::root_dir().join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let directory = fixture.path().join("service-run");
        std::fs::create_dir(&directory).unwrap();
        let registration = fixture.path().join("registration.json");
        std::fs::write(&registration, b"{}").unwrap();
        let args = [
            "dual-terminal",
            "--run-dir",
            directory.to_str().unwrap(),
            "--registration",
            registration.to_str().unwrap(),
        ]
        .map(str::to_owned);
        let parsed = parse(&args).unwrap();
        assert!(!parsed.writes());
        assert_eq!(parsed.operation(), "dual-terminal");
        assert_eq!(
            parsed,
            FixtureSuccessorCommand::DualTerminal {
                run_dir: directory,
                registration
            }
        );
        assert!(parse(&args[..3]).is_err());
        assert!(parse(&[args.to_vec(), args[1..3].to_vec()].concat()).is_err());
        for extra in ["--write", "--output", "--unknown"] {
            let mut changed = args.to_vec();
            changed.push(extra.to_owned());
            assert!(parse(&changed).is_err(), "{extra}");
        }
        let mut reversed = args;
        reversed.swap(2, 4);
        assert!(parse(&reversed).is_err());
    }

    #[test]
    fn successor_arm_cli_verification_is_explicit_and_candidate_only() {
        let local = crate::workspace::root_dir().join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let root = fixture.path();
        let file = root.join("verify.json");
        let copy = root.join("copy");
        std::fs::write(&file, b"{}").unwrap();
        let input = file.to_str().unwrap();
        let mut args = [
            "arm-request",
            "--candidate-recovery",
            "--side",
            "candidate",
            "--successor",
            input,
            "--source-export-result",
            input,
            "--workspace",
            root.to_str().unwrap(),
            "--id",
            "new-arm",
            "--copy-directory",
            copy.to_str().unwrap(),
            "--verification",
            input,
        ]
        .map(str::to_owned);
        let FixtureSuccessorCommand::ArmRequest(options) = parse(&args).unwrap() else {
            panic!("应为 ARM 请求")
        };
        assert_eq!(options.verification.as_deref(), Some(file.as_path()));
        assert!(parse(&[args.to_vec(), args[14..].to_vec()].concat()).is_err());
        args[1] = "--independent-b1".into();
        assert!(parse(&args).is_err());
        assert!(!copy.exists());
    }

    #[test]
    fn close_expired_accepts_only_the_original_registration_and_new_output() {
        let local = crate::workspace::root_dir().join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let registration = fixture.path().join("registration.json");
        let output = fixture.path().join("closure.json");
        std::fs::write(&registration, b"{}").unwrap();
        let args = [
            "close-expired",
            "--runtime-registration",
            registration.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec();
        assert!(parse(&args).is_err());
        let valid = [args, vec!["--write".into()]].concat();
        let command = parse(&valid).unwrap();
        assert_eq!(command.operation(), "close-expired");
        assert!(command.writes());
        assert_eq!(
            command,
            FixtureSuccessorCommand::CloseExpired(FixtureSuccessorCloseExpired {
                registration,
                output: output.clone(),
            })
        );
        assert!(
            parse(
                &[
                    valid.clone(),
                    vec!["--fault-at".into(), "2026-01-01".into()]
                ]
                .concat()
            )
            .is_err()
        );
        assert!(!output.exists());
        std::fs::write(&output, b"prior evidence").unwrap();
        assert!(parse(&valid).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"prior evidence");
    }

    #[test]
    fn measurement_observe_requires_all_originals_new_output_and_write_without_starting_services() {
        let local = crate::workspace::root_dir().join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let run = fixture.path().join("service-run");
        std::fs::create_dir(&run).unwrap();
        let plan = fixture.path().join("target.json");
        let report = fixture.path().join("report.json");
        let state = run.join("state.json");
        for path in [&plan, &report, &state] {
            std::fs::write(path, b"{}").unwrap();
        }
        let output = fixture.path().join("receipt.json");
        let args = [
            "measurement-observe",
            "--run-dir",
            run.to_str().unwrap(),
            "--plan",
            plan.to_str().unwrap(),
            "--report",
            report.to_str().unwrap(),
            "--state",
            state.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--write",
        ]
        .map(str::to_owned);
        let command = parse(&args).unwrap();
        assert!(command.writes());
        assert_eq!(command.operation(), "measurement-observe");
        let mut rebind = args.to_vec();
        rebind[0] = "measurement-rebind".into();
        assert!(parse(&rebind).is_err());
        let observation = fixture.path().join("observation.json");
        std::fs::write(&observation, b"{}").unwrap();
        rebind.splice(
            11..11,
            [
                "--observation".into(),
                observation.to_str().unwrap().to_owned(),
            ],
        );
        let restore = parse(&rebind).unwrap();
        assert_eq!(restore.operation(), "measurement-rebind");
        assert!(restore.writes());
        assert!(
            matches!(&restore, FixtureSuccessorCommand::MeasurementRebind { observation: actual, .. } if actual == &observation)
        );
        for start in (1..rebind.len()).step_by(2) {
            let mut missing = rebind.clone();
            missing.drain(start..(start + 2).min(rebind.len()));
            assert!(parse(&missing).is_err());
        }
        for flag in ["--retry", "--observation", "--state"] {
            assert!(parse(&[rebind.clone(), vec![flag.into(), args[8].clone()]].concat()).is_err());
        }
        rebind[0] = "measurement-observe".into();
        assert!(parse(&rebind).is_err());
        rebind[0] = "measurement-rebind".into();
        assert_eq!(
            command,
            FixtureSuccessorCommand::MeasurementObserve(FixtureSuccessorMeasurementObserve {
                run_dir: run,
                plan,
                report,
                state,
                output: output.clone()
            })
        );
        for start in (1..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(start..(start + 2).min(args.len()));
            assert!(parse(&missing).is_err());
        }
        for extra in [
            vec!["--write".into()],
            vec!["--state".into(), args[8].clone()],
            vec!["--operation".into(), "restart".into()],
        ] {
            assert!(parse(&[args.to_vec(), extra].concat()).is_err());
        }
        assert!(!output.exists());
        std::fs::write(&output, b"keep").unwrap();
        assert!(parse(&args).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"keep");
    }

    #[test]
    fn independent_b1_arm_input_requires_explicit_write_and_a_new_run_directory() {
        let local = crate::workspace::root_dir().join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let fixture = tempfile::tempdir_in(local).unwrap();
        let request = fixture.path().join("request.json");
        let directory = fixture.path().join("new-run");
        std::fs::write(&request, b"{}").unwrap();
        let mut args = [
            "arm-input",
            "--request",
            request.to_str().unwrap(),
            "--run-dir",
            directory.to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec();
        assert!(parse(&args).is_err());
        args.push("--write".into());
        let parsed = parse(&args).unwrap();
        assert!(parsed.writes());
        assert_eq!(parsed.operation(), "arm-input");
        assert_eq!(
            parsed,
            FixtureSuccessorCommand::ArmInput(FixtureSuccessorArmInput {
                timings: false,
                request: request.clone(),
                run_dir: directory.clone(),
            })
        );
        assert!(!directory.exists());
        assert!(matches!(
            parse(&[args.clone(), vec!["--timings".into()]].concat()),
            Ok(FixtureSuccessorCommand::ArmInput(
                FixtureSuccessorArmInput { timings: true, .. }
            ))
        ));
        for extra in [
            vec!["--timings".into(), "--timings".into()],
            vec![
                "--run-dir".to_owned(),
                directory.to_string_lossy().into_owned(),
            ],
            vec!["--side".to_owned(), "candidate".to_owned()],
            vec!["--write".to_owned()],
        ] {
            assert!(parse(&[args.clone(), extra].concat()).is_err());
        }
        std::fs::create_dir(&directory).unwrap();
        assert!(parse(&args).is_err());
        assert_eq!(std::fs::read(&request).unwrap(), b"{}");
        assert!(std::fs::read_dir(&directory).unwrap().next().is_none());
    }
}
