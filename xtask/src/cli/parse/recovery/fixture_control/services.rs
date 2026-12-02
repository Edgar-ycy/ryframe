use crate::{
    cli::{CliError, FixtureServiceOperation, FixtureServicesCommand, FixtureServicesOptions},
    local_test_path::LocalTestPathKind,
};

use super::{ParsedOptions, reject_write, require_write};

pub(super) fn parse(args: &[String]) -> Result<FixtureServicesCommand, CliError> {
    let Some((operation, values)) = args.split_first() else {
        return Err(CliError::new("fixture services 缺少明确操作"));
    };
    if matches!(operation.as_str(), "--help" | "-h") && values.is_empty() {
        return Ok(FixtureServicesCommand::Help);
    }
    if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
        return Ok(FixtureServicesCommand::Help);
    }
    let operation = service_operation(operation)?;
    let options = ParsedOptions::parse(values, &["--review", "--environment", "--owner-binding"])?;
    if operation.is_read_only() {
        reject_write(&options, operation.as_str())?;
    } else {
        require_write(&options, "services")?;
    }
    let owner_binding =
        options.optional_path("--owner-binding", LocalTestPathKind::ExistingFile)?;
    if matches!(
        operation,
        FixtureServiceOperation::Reconcile
            | FixtureServiceOperation::HandoffRustfs
            | FixtureServiceOperation::Recover
            | FixtureServiceOperation::Restart
            | FixtureServiceOperation::RestartRedis
            | FixtureServiceOperation::RestartRedisAfterHandoff
    ) != owner_binding.is_some()
    {
        return Err(CliError::new(
            "本服务生命周期操作的 --owner-binding 缺失或不适用",
        ));
    }
    Ok(FixtureServicesCommand::Run(FixtureServicesOptions {
        operation,
        review: options.path("--review", LocalTestPathKind::ExistingFile)?,
        environment: options.path("--environment", LocalTestPathKind::ExistingFile)?,
        owner_binding,
    }))
}

fn service_operation(value: &str) -> Result<FixtureServiceOperation, CliError> {
    match value {
        "rustfs" => Ok(FixtureServiceOperation::Rustfs),
        "redis" => Ok(FixtureServiceOperation::Redis),
        "buckets" => Ok(FixtureServiceOperation::Buckets),
        "status" => Ok(FixtureServiceOperation::Status),
        "close" => Ok(FixtureServiceOperation::Close),
        "handoff-rustfs" => Ok(FixtureServiceOperation::HandoffRustfs),
        "reconcile" => Ok(FixtureServiceOperation::Reconcile),
        "recover" => Ok(FixtureServiceOperation::Recover),
        "restart" => Ok(FixtureServiceOperation::Restart),
        "restart-redis" => Ok(FixtureServiceOperation::RestartRedis),
        "retained-redis-status" => Ok(FixtureServiceOperation::RetainedRedisStatus),
        "restart-redis-after-handoff" => Ok(FixtureServiceOperation::RestartRedisAfterHandoff),
        _ => Err(CliError::new(format!(
            "未知 fixture services 操作：{value}"
        ))),
    }
}
