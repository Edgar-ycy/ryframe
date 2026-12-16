use crate::{
    cli::{
        CliError, FixtureFileOutput, FixtureRequestCommand, FixtureRequestFile,
        FixtureRequestOptions, FixtureSuccessorRequest,
    },
    local_test_path::LocalTestPathKind,
};

use super::{ParsedOptions, output_file, parse_side, require_write, valid_identifier};

pub(super) fn parse(args: &[String]) -> Result<FixtureRequestCommand, CliError> {
    if matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureRequestCommand::Help);
    }
    if let [operation, values @ ..] = args
        && operation == "successor"
    {
        if matches!(values,[help] if matches!(help.as_str(),"--help"|"-h")) {
            return Ok(FixtureRequestCommand::Help);
        }
        return successor(values);
    }
    let options = ParsedOptions::parse(
        args,
        &[
            "--environment",
            "--candidate-relationship",
            "--service-run",
            "--id",
            "--side",
            "--output",
        ],
    )?;
    require_write(&options, "request publish")?;
    let side = parse_side(options.require("--side")?, true)?;
    if options.optional("--candidate-relationship").is_some()
        && side != crate::cli::FixtureSide::Candidate
    {
        return Err(CliError::new(
            "--candidate-relationship 只能用于 --side candidate",
        ));
    }
    Ok(FixtureRequestCommand::Publish(FixtureRequestOptions {
        environment: options.path("--environment", LocalTestPathKind::ExistingFile)?,
        candidate_relationship: options
            .optional_path("--candidate-relationship", LocalTestPathKind::ExistingFile)?,
        service_run: options.path("--service-run", LocalTestPathKind::ExistingDirectory)?,
        id: valid_identifier(options.require("--id")?, "--id")?,
        side,
        output: FixtureFileOutput {
            output: output_file(options.require("--output")?, "--output")?,
        },
    }))
}

fn successor(args: &[String]) -> Result<FixtureRequestCommand, CliError> {
    let options = ParsedOptions::parse(
        args,
        &[
            "--relationship",
            "--relationship-bytes",
            "--relationship-sha256",
            "--successor-runtime",
            "--successor-runtime-bytes",
            "--successor-runtime-sha256",
            "--id",
            "--output",
        ],
    )?;
    require_write(&options, "request successor")?;
    let file = |name: &str| -> Result<FixtureRequestFile, CliError> {
        let path = options.path(name, LocalTestPathKind::ExistingFile)?;
        let raw = options.require(&format!("{name}-bytes"))?;
        let bytes = raw
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == raw)
            .ok_or_else(|| CliError::new(format!("{name}-bytes 必须是规范正整数")))?;
        let sha256 = options.require(&format!("{name}-sha256"))?;
        if sha256.len() != 64 || !sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(CliError::new(format!(
                "{name}-sha256 必须是 SHA-256 文件摘要"
            )));
        }
        Ok(FixtureRequestFile {
            path,
            bytes,
            sha256: sha256.to_ascii_lowercase(),
        })
    };
    let relationship = file("--relationship")?;
    let runtime = file("--successor-runtime")?;
    let output = super::new_directory(options.require("--output")?, "--output")?;
    if output.parent() != relationship.path.parent() || runtime.path == relationship.path {
        return Err(CliError::new(
            "必须指定不同原件和与后继关系同级的新输出目录",
        ));
    }
    Ok(FixtureRequestCommand::Successor(FixtureSuccessorRequest {
        relationship,
        runtime,
        id: valid_identifier(options.require("--id")?, "--id")?,
        output,
    }))
}
