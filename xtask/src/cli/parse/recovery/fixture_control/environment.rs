use crate::{
    cli::{
        CliError, FixtureEnvironmentCommand, FixtureEnvironmentInputs, FixtureFileOutput,
        FixtureSecretCredential, SuccessorEnvironment, SuccessorRuntimeEnvironment,
    },
    local_test_path::LocalTestPathKind,
};

use super::{ParsedOptions, new_directory, parse_side, reject_write, require_write};

const INPUTS: &[&str] = &[
    "--review",
    "--execution-source",
    "--maintenance-build",
    "--side",
];

pub(super) fn parse(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let Some((operation, values)) = args.split_first() else {
        return Err(CliError::new("fixture environment 缺少明确操作"));
    };
    if matches!(operation.as_str(), "--help" | "-h") && values.is_empty() {
        return Ok(FixtureEnvironmentCommand::Help);
    }
    if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureEnvironmentCommand::Help);
    }
    match operation.as_str() {
        "plan" => parse_plan(values),
        "prepare" => parse_prepare(values),
        "prepare-successor-runtime" => parse_runtime(values),
        "prepare-successor" => {
            let options = ParsedOptions::parse(
                values,
                &[
                    "--review",
                    "--execution-source",
                    "--maintenance-build",
                    "--secrets-dir",
                    "--output",
                ],
            )?;
            require_write(&options, "environment prepare-successor")?;
            Ok(FixtureEnvironmentCommand::PrepareSuccessor(
                SuccessorEnvironment {
                    review: options.path("--review", LocalTestPathKind::ExistingFile)?,
                    execution_source: options
                        .path("--execution-source", LocalTestPathKind::ExistingFile)?,
                    maintenance_build: options
                        .path("--maintenance-build", LocalTestPathKind::ExistingFile)?,
                    secrets_dir: options
                        .path("--secrets-dir", LocalTestPathKind::ExistingDirectory)?,
                    output: new_directory(options.require("--output")?, "--output")?,
                },
            ))
        }
        "review" => parse_review(values),
        "measurement-secrets" => {
            let options = ParsedOptions::parse(
                values,
                &["--execution-source", "--mysql-client", "--output"],
            )?;
            require_write(&options, "environment measurement-secrets")?;
            Ok(FixtureEnvironmentCommand::MeasurementSecrets {
                execution_source: options
                    .path("--execution-source", LocalTestPathKind::ExistingFile)?,
                mysql_client: options.path("--mysql-client", LocalTestPathKind::ExistingFile)?,
                output: new_directory(options.require("--output")?, "--output")?,
            })
        }
        "rotate-secrets" => parse_rotate(values),
        "bootstrap-secrets" => parse_bootstrap(values),
        _ => Err(CliError::new(format!(
            "未知 fixture environment 操作：{operation}"
        ))),
    }
}

fn parse_runtime(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options = ParsedOptions::parse(
        args,
        &[
            "--relationship",
            "--relationship-bytes",
            "--relationship-sha256",
            "--output",
        ],
    )?;
    require_write(&options, "environment prepare-successor-runtime")?;
    let raw = options.require("--relationship-bytes")?;
    let bytes = raw
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == raw)
        .ok_or_else(|| CliError::new("后继关系文件字节数必须是规范正整数"))?;
    let sha256 = options.require("--relationship-sha256")?;
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CliError::new("后继关系文件 SHA-256 格式错误"));
    }
    for key in ["--relationship", "--output"] {
        if !std::path::Path::new(options.require(key)?).is_absolute() {
            return Err(CliError::new(format!("{key} 必须是绝对路径")));
        }
    }
    let relationship = options.path("--relationship", LocalTestPathKind::ExistingFile)?;
    let output = new_directory(options.require("--output")?, "--output")?;
    if relationship.parent() != output.parent() {
        return Err(CliError::new("后继运行环境必须与已签关系文件同级"));
    }
    Ok(FixtureEnvironmentCommand::PrepareSuccessorRuntime(
        SuccessorRuntimeEnvironment {
            relationship,
            bytes,
            sha256: sha256.to_ascii_lowercase(),
            output,
        },
    ))
}

fn parse_plan(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options = ParsedOptions::parse(args, INPUTS)?;
    reject_write(&options, "environment plan")?;
    environment_inputs(&options).map(FixtureEnvironmentCommand::Plan)
}

fn parse_prepare(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options = ParsedOptions::parse(
        args,
        &[
            "--review",
            "--execution-source",
            "--maintenance-build",
            "--side",
            "--output",
            "--secrets-dir",
        ],
    )?;
    require_write(&options, "environment prepare")?;
    let inputs = environment_inputs(&options)?;
    let output = new_directory(options.require("--output")?, "--output")?;
    let secrets_dir =
        options.optional_path("--secrets-dir", LocalTestPathKind::ExistingDirectory)?;
    Ok(FixtureEnvironmentCommand::Prepare {
        inputs,
        output,
        secrets_dir,
    })
}

fn parse_review(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options = ParsedOptions::parse(args, &["--review", "--output"])?;
    require_write(&options, "environment review")?;
    Ok(FixtureEnvironmentCommand::Review {
        review: options.path("--review", LocalTestPathKind::ExistingFile)?,
        output: FixtureFileOutput {
            output: super::output_file(options.require("--output")?, "--output")?,
        },
    })
}

fn parse_rotate(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options = ParsedOptions::parse(
        args,
        &["--fixture", "--output", "--credential", "--secrets-dir"],
    )?;
    require_write(&options, "environment rotate-secrets")?;
    let credential = match options.optional("--credential") {
        None | Some("administrator") => FixtureSecretCredential::Administrator,
        Some("jwt") => FixtureSecretCredential::Jwt,
        Some(_) => return Err(CliError::new("--credential 必须是 administrator 或 jwt")),
    };
    Ok(FixtureEnvironmentCommand::RotateSecrets {
        fixture: options.path("--fixture", LocalTestPathKind::ExistingFile)?,
        output: new_directory(options.require("--output")?, "--output")?,
        credential,
        secrets_dir: options
            .optional_path("--secrets-dir", LocalTestPathKind::ExistingDirectory)?,
    })
}

fn parse_bootstrap(args: &[String]) -> Result<FixtureEnvironmentCommand, CliError> {
    let options =
        ParsedOptions::parse(args, &["--source-fixture", "--source-secrets", "--fixture"])?;
    require_write(&options, "environment bootstrap-secrets")?;
    Ok(FixtureEnvironmentCommand::BootstrapSecrets {
        source_fixture: options.path("--source-fixture", LocalTestPathKind::ExistingFile)?,
        source_secrets: options.path("--source-secrets", LocalTestPathKind::ExistingDirectory)?,
        fixture: options.path("--fixture", LocalTestPathKind::ExistingFile)?,
    })
}

fn environment_inputs(options: &ParsedOptions) -> Result<FixtureEnvironmentInputs, CliError> {
    Ok(FixtureEnvironmentInputs {
        review: options.path("--review", LocalTestPathKind::ExistingFile)?,
        execution_source: options.path("--execution-source", LocalTestPathKind::ExistingFile)?,
        maintenance_build: options.path("--maintenance-build", LocalTestPathKind::ExistingFile)?,
        side: parse_side(options.optional("--side").unwrap_or("seed"), true)?,
    })
}
