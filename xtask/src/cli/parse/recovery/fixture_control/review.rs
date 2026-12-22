use crate::{
    cli::{
        CliError, FixtureCandidateSuccessor, FixtureReconciledReview, FixtureReviewCommand,
        FixtureReviewOptions, MeasurementDatabase,
    },
    local_test_path::LocalTestPathKind,
};

use super::{ParsedOptions, new_directory, output_file, require_write};

const OPTIONS: &[&str] = &[
    "--template",
    "--execution-source",
    "--future-root",
    "--id",
    "--api-port",
    "--worker-port",
    "--frontend-port",
    "--rustfs-api-port",
    "--rustfs-console-port",
    "--redis-port",
    "--output",
];

pub(super) fn parse(args: &[String]) -> Result<FixtureReviewCommand, CliError> {
    if matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureReviewCommand::Help);
    }
    if let Some((first, rest)) = args.split_first()
        && first == "candidate-successor"
    {
        return candidate_successor(rest);
    }
    if let Some((first, rest)) = args.split_first()
        && first == "after-reconcile"
    {
        let options = ParsedOptions::parse(
            rest,
            &[
                "--workspace",
                "--execution-source",
                "--future-root",
                "--output",
            ],
        )?;
        require_write(&options, "review after-reconcile")?;
        return Ok(FixtureReviewCommand::AfterReconcile(
            FixtureReconciledReview {
                workspace: options.path("--workspace", LocalTestPathKind::ExistingDirectory)?,
                execution_source: options
                    .path("--execution-source", LocalTestPathKind::ExistingFile)?,
                future_root: new_directory(options.require("--future-root")?, "--future-root")?,
                output: output_file(options.require("--output")?, "--output")?,
            },
        ));
    }
    let (args, operation, sides) = match args.first().map(String::as_str) {
        Some("candidate") => (&args[1..], "review candidate", 2),
        Some("measurement") => (&args[1..], "review measurement", 1),
        _ => (args, "review renew", 3),
    };
    if sides != 3 && matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureReviewCommand::Help);
    }
    let mut allowed = OPTIONS.to_vec();
    if sides == 1 {
        allowed.extend([
            "--mysql-port",
            "--mysql-server-uuid",
            "--secrets-dir",
            "--registered-databases",
        ]);
    }
    let options = ParsedOptions::parse(args, &allowed)?;
    require_write(&options, operation)?;
    let ports = [
        port(&options, "--api-port")?,
        port(&options, "--worker-port")?,
        port(&options, "--frontend-port")?,
        port(&options, "--rustfs-api-port")?,
        port(&options, "--rustfs-console-port")?,
        port(&options, "--redis-port")?,
    ];
    validate_ports(&ports, sides)?;
    let output = FixtureReviewOptions {
        template: options.path("--template", LocalTestPathKind::ExistingFile)?,
        execution_source: options.path("--execution-source", LocalTestPathKind::ExistingFile)?,
        future_root: new_directory(options.require("--future-root")?, "--future-root")?,
        id: review_id(options.require("--id")?)?,
        api_port: ports[0],
        worker_port: ports[1],
        frontend_port: ports[2],
        rustfs_api_port: ports[3],
        rustfs_console_port: ports[4],
        redis_port: ports[5],
        output: output_file(options.require("--output")?, "--output")?,
    };
    Ok(if sides == 1 {
        let raw = options.require("--mysql-server-uuid")?;
        let server_uuid = uuid::Uuid::parse_str(raw)
            .ok()
            .filter(|id| !id.is_nil() && id.to_string() == raw)
            .ok_or_else(|| CliError::new("--mysql-server-uuid 必须是带连字符的非零小写 UUID"))?;
        let raw = options.require("--mysql-port")?;
        let port = raw
            .parse::<u16>()
            .ok()
            .filter(|value| *value >= 1024 && !ports.contains(value) && value.to_string() == raw)
            .ok_or_else(|| CliError::new("--mysql-port 必须是独立的 1024 至 65535 端口"))?;
        let secrets_dir = options.path("--secrets-dir", LocalTestPathKind::ExistingDirectory)?;
        FixtureReviewCommand::Measurement(
            output,
            MeasurementDatabase {
                port,
                server_uuid,
                secrets_dir,
                registered_databases: options
                    .optional_path("--registered-databases", LocalTestPathKind::ExistingFile)?,
            },
        )
    } else if sides == 2 {
        FixtureReviewCommand::Candidate(output)
    } else {
        FixtureReviewCommand::Renew(output)
    })
}

fn port(options: &ParsedOptions, name: &str) -> Result<u16, CliError> {
    let value = options
        .require(name)?
        .parse::<u16>()
        .map_err(|_| CliError::new(format!("{name} 必须是 1024 至 65533 的端口基数")))?;
    if (1024..=65533).contains(&value) {
        Ok(value)
    } else {
        Err(CliError::new(format!(
            "{name} 必须是 1024 至 65533 的端口基数"
        )))
    }
}

fn validate_ports(values: &[u16; 6], sides: u16) -> Result<(), CliError> {
    let mut expanded = Vec::with_capacity(12);
    for value in &values[..3] {
        expanded.extend((0..sides).map(|offset| *value + offset));
    }
    expanded.extend_from_slice(&values[3..]);
    expanded.sort_unstable();
    if expanded.windows(2).any(|pair| pair[0] == pair[1]) {
        Err(CliError::new(if sides == 1 {
            "测量 API、Worker、前端以及 RustFS、Redis 端口不能重叠"
        } else if sides == 2 {
            "正式候选 API、Worker、前端以及 RustFS、Redis 端口不能重叠"
        } else {
            "三侧 API、Worker、前端以及 RustFS、Redis 端口不能重叠"
        }))
    } else {
        Ok(())
    }
}

fn review_id(value: &str) -> Result<String, CliError> {
    if (3..=32).contains(&value.len())
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        Ok(value.to_owned())
    } else {
        Err(CliError::new(
            "--id 必须以小写字母或数字开头，仅含小写字母、数字或连字符，长度 3 至 32",
        ))
    }
}

fn candidate_successor(args: &[String]) -> Result<FixtureReviewCommand, CliError> {
    if matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureReviewCommand::Help);
    }
    let options = ParsedOptions::parse(
        args,
        &[
            "--original-review",
            "--failed-output",
            "--measurement-review",
            "--id",
            "--candidate-root",
            "--api-port",
            "--worker-port",
            "--frontend-port",
            "--output",
        ],
    )?;
    require_write(&options, "review candidate-successor")?;
    let ports = [
        port(&options, "--api-port")?,
        port(&options, "--worker-port")?,
        port(&options, "--frontend-port")?,
    ];
    if std::collections::BTreeSet::from(ports).len() != ports.len() {
        return Err(CliError::new("后继 API、Worker 和前端端口不得重复"));
    }
    Ok(FixtureReviewCommand::CandidateSuccessor(
        FixtureCandidateSuccessor {
            original_review: options.path("--original-review", LocalTestPathKind::ExistingFile)?,
            failed_output: options.path("--failed-output", LocalTestPathKind::ExistingFile)?,
            measurement_review: options
                .path("--measurement-review", LocalTestPathKind::ExistingFile)?,
            id: review_id(options.require("--id")?)?,
            candidate_root: new_directory(
                options.require("--candidate-root")?,
                "--candidate-root",
            )?,
            ports,
            output: output_file(options.require("--output")?, "--output")?,
        },
    ))
}
