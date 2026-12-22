use std::path::PathBuf;

use crate::{
    cli::{
        BindingsInputOptions, CandidateBackupReferenceOptions, CliError, ProductInputOptions,
        RecoveryInputsCommand, ReferenceInputMode, ReferenceInputOptions, RestoreInputPublication,
        RestoreInputSide, RestoreSources,
    },
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    utc_timestamp::rfc3339_order_key,
    workspace::root_dir,
};

#[derive(Default)]
struct Options {
    arm_input: Option<PathBuf>,
    fresh_target_verify: Option<PathBuf>,
    side: Option<RestoreInputSide>,
    id: Option<String>,
    work_dir: Option<PathBuf>,
    reference_plan: Option<PathBuf>,
    backup_receipt: Option<PathBuf>,
    comparison_sources: Option<PathBuf>,
    candidate_sources: Option<PathBuf>,
    fault_at: Option<String>,
    target_plan: Option<PathBuf>,
    record: Option<PathBuf>,
    runtime_registration: Option<PathBuf>,
    continuation_result: Option<PathBuf>,
    review_expired_registration: bool,
    continuation_sha256: Option<String>,
    output: Option<PathBuf>,
    write: bool,
    timings: bool,
    independent_b1: bool,
    candidate_backup: bool,
    candidate_relationship: Option<PathBuf>,
    source_export_result: Option<PathBuf>,
    source_generation: Option<PathBuf>,
    inventory: Option<PathBuf>,
}

pub(super) fn parse(args: &[String]) -> Result<RecoveryInputsCommand, CliError> {
    let Some((operation, values)) = args.split_first() else {
        return Err(CliError::new("check recovery inputs 缺少明确子操作"));
    };
    if matches!(operation.as_str(), "--help" | "-h") && values.is_empty() {
        return Ok(RecoveryInputsCommand::Help);
    }
    if operation == "reconcile-interrupted-locks" {
        if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
            return Ok(RecoveryInputsCommand::Help);
        }
        let [flag, path, mode @ ..] = values else {
            return Err(CliError::new("中断锁核对需要原续传登记及明确模式"));
        };
        if flag != "--registration" || !valid_value(path) {
            return Err(CliError::new("中断锁核对只接受原 --registration"));
        }
        let registration = input(&mut Some(PathBuf::from(path)), "--registration")?;
        let output = match mode {
            [inspect] if inspect == "--inspect" => None,
            [target, path, write]
                if target == "--output" && valid_value(path) && write == "--write" =>
            {
                Some(output_path(PathBuf::from(path))?)
            }
            _ => {
                return Err(CliError::new(
                    "仅允许 --inspect 或 --output <新文件> --write",
                ));
            }
        };
        return Ok(RecoveryInputsCommand::ReconcileInterruptedLocks {
            registration,
            output,
        });
    }
    if operation == "continue-interrupted-copy" {
        if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
            return Ok(RecoveryInputsCommand::Help);
        }
        let [
            authorization,
            approval,
            digest,
            sha256,
            target,
            output,
            mode,
        ] = values
        else {
            return Err(CliError::new(
                "接续需要 --approval <文件> --approval-sha256 <摘要> --output <新文件> (--write | --verify-projection)",
            ));
        };
        if authorization != "--approval"
            || digest != "--approval-sha256"
            || target != "--output"
            || !valid_value(approval)
            || !valid_value(output)
            || !valid_sha256(sha256)
        {
            return Err(CliError::new(
                "接续仅接受已授权原文件、精确小写摘要和唯一新输出",
            ));
        }
        let approval = input(&mut Some(PathBuf::from(approval)), "--approval")?;
        let output = output_path(PathBuf::from(output))?;
        return match mode.as_str() {
            "--write" => Ok(RecoveryInputsCommand::ContinueInterruptedCopy {
                approval,
                approval_sha256: sha256.clone(),
                output,
            }),
            "--verify-projection" => Ok(RecoveryInputsCommand::VerifyInterruptedProjection {
                approval,
                approval_sha256: sha256.clone(),
                output,
            }),
            _ => Err(CliError::new(
                "仅允许 --write 或 --verify-projection，必须且只能指定一个",
            )),
        };
    }
    if operation == "review-interrupted-copy" {
        if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
            return Ok(RecoveryInputsCommand::Help);
        }
        let [source, close, target, output, write] = values else {
            return Err(CliError::new(
                "只读续传审阅需要 --marker-close <签收> --output <新文件> --write",
            ));
        };
        if source != "--marker-close"
            || target != "--output"
            || write != "--write"
            || !valid_value(close)
            || !valid_value(output)
        {
            return Err(CliError::new("续传审阅只接受已签收的标记结果和新文件"));
        }
        return Ok(RecoveryInputsCommand::ReviewInterruptedCopy {
            marker_close: input(&mut Some(PathBuf::from(close)), "--marker-close")?,
            output: output_path(PathBuf::from(output))?,
        });
    }
    if operation == "observe-interrupted-copy" {
        if matches!(values, [help] if matches!(help.as_str(), "--help" | "-h")) {
            return Ok(RecoveryInputsCommand::Help);
        }
        let [source, request, target, output, write] = values else {
            return Err(CliError::new(
                "观察中断复制需要 --request <文件> --output <新文件> --write",
            ));
        };
        if source != "--request"
            || target != "--output"
            || write != "--write"
            || !valid_value(request)
            || !valid_value(output)
        {
            return Err(CliError::new("中断观察只接受请求和唯一新本地输出"));
        }
        return Ok(RecoveryInputsCommand::ObserveInterruptedCopy {
            request: input(&mut Some(PathBuf::from(request)), "--request")?,
            output: output_path(PathBuf::from(output))?,
        });
    }
    if !["reference", "product", "bindings", "measurement-bindings"].contains(&operation.as_str()) {
        return Err(CliError::new(format!(
            "未知 recovery inputs 子操作：{operation}"
        )));
    }
    if values.len() == 1 && matches!(values[0].as_str(), "--help" | "-h") {
        return Ok(RecoveryInputsCommand::Help);
    }
    let options = parse_options(values)?;
    match operation.as_str() {
        "reference" if options.candidate_backup => build_candidate_backup(options),
        "reference" => build_reference(options),
        "product" => build_product(options),
        "bindings" => build_bindings(options),
        "measurement-bindings" => build_measurement(options),
        _ => unreachable!("operation 已由调用方核验"),
    }
}

fn parse_options(args: &[String]) -> Result<Options, CliError> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let name = args[index].as_str();
        if let Some(flag) = match name {
            "--write" => Some(&mut options.write),
            "--timings" => Some(&mut options.timings),
            "--independent-b1" => Some(&mut options.independent_b1),
            "--review-expired-registration" => Some(&mut options.review_expired_registration),
            "--candidate-backup" => Some(&mut options.candidate_backup),
            _ => None,
        } {
            super::super::set_once(flag, name)?;
            index += 1;
            continue;
        }
        let value = args
            .get(index + 1)
            .filter(|value| valid_value(value))
            .ok_or_else(|| CliError::new(format!("{name} 缺少有效取值")))?;
        set_value(&mut options, name, value)?;
        index += 2;
    }
    Ok(options)
}

fn set_value(options: &mut Options, name: &str, value: &str) -> Result<(), CliError> {
    match name {
        "--arm-input" => set_path(&mut options.arm_input, name, value),
        "--fresh-target-verify" => set_path(&mut options.fresh_target_verify, name, value),
        "--side" => set_side(&mut options.side, name, value),
        "--id" => set_string(&mut options.id, name, value),
        "--work-dir" => set_path(&mut options.work_dir, name, value),
        "--reference-plan" => set_path(&mut options.reference_plan, name, value),
        "--source-export-result" => set_path(&mut options.source_export_result, name, value),
        "--source-generation" => set_path(&mut options.source_generation, name, value),
        "--inventory" => set_path(&mut options.inventory, name, value),
        "--candidate-relationship" => set_path(&mut options.candidate_relationship, name, value),
        "--backup-receipt" => set_path(&mut options.backup_receipt, name, value),
        "--comparison-sources" => set_path(&mut options.comparison_sources, name, value),
        "--candidate-sources" => set_path(&mut options.candidate_sources, name, value),
        "--fault-at" => set_string(&mut options.fault_at, name, value),
        "--target-plan" => set_path(&mut options.target_plan, name, value),
        "--runtime-registration" => set_path(&mut options.runtime_registration, name, value),
        "--continuation-result" => set_path(&mut options.continuation_result, name, value),
        "--continuation-sha256" => set_string(&mut options.continuation_sha256, name, value),
        "--record" => set_path(&mut options.record, name, value),
        "--output" => set_path(&mut options.output, name, value),
        _ => Err(CliError::new(format!("未知 recovery inputs 参数：{name}"))),
    }
}

fn build_reference(mut options: Options) -> Result<RecoveryInputsCommand, CliError> {
    let arm_input = input(&mut options.arm_input, "--arm-input")?;
    let side = required(&mut options.side, "--side")?;
    let mode = if std::mem::take(&mut options.independent_b1) {
        if side != RestoreInputSide::Candidate || options.fresh_target_verify.is_some() {
            return Err(CliError::new(
                "--independent-b1 只允许 --side candidate，不能同时指定 --fresh-target-verify",
            ));
        }
        ReferenceInputMode::IndependentB1
    } else {
        ReferenceInputMode::Successor {
            fresh_target_verify: input(&mut options.fresh_target_verify, "--fresh-target-verify")?,
        }
    };
    let id = identifier(&mut options.id, "--id")?;
    let work_dir = path(
        required(&mut options.work_dir, "--work-dir")?,
        LocalTestPathKind::NewDirectory,
        "--work-dir",
    )?;
    let publication = publication(&mut options)?;
    let timings =
        matches!(mode, ReferenceInputMode::IndependentB1) && std::mem::take(&mut options.timings);
    ensure_empty(&options, "reference")?;
    Ok(RecoveryInputsCommand::Reference(ReferenceInputOptions {
        timings,
        arm_input,
        mode,
        side,
        id,
        work_dir,
        publication,
    }))
}

fn build_candidate_backup(mut options: Options) -> Result<RecoveryInputsCommand, CliError> {
    options.candidate_backup = false;
    let source_export_result = input(&mut options.source_export_result, "--source-export-result")?;
    let source_generation = input(&mut options.source_generation, "--source-generation")?;
    let inventory = input(&mut options.inventory, "--inventory")?;
    let candidate_relationship = options
        .candidate_relationship
        .take()
        .map(|pathbuf| {
            path(
                pathbuf,
                LocalTestPathKind::ExistingFile,
                "--candidate-relationship",
            )
        })
        .transpose()?;
    let id = identifier(&mut options.id, "--id")?;
    let work_dir = path(
        required(&mut options.work_dir, "--work-dir")?,
        LocalTestPathKind::NewDirectory,
        "--work-dir",
    )?;
    let publication = publication(&mut options)?;
    ensure_empty(&options, "reference --candidate-backup")?;
    Ok(RecoveryInputsCommand::CandidateBackupReference(
        CandidateBackupReferenceOptions {
            candidate_relationship,
            source_export_result,
            source_generation,
            inventory,
            id,
            work_dir,
            publication,
        },
    ))
}

fn build_product(mut options: Options) -> Result<RecoveryInputsCommand, CliError> {
    let reference_plan = input(&mut options.reference_plan, "--reference-plan")?;
    let backup_receipt = input(&mut options.backup_receipt, "--backup-receipt")?;
    let sources = match (
        options.comparison_sources.is_some(),
        options.candidate_sources.is_some(),
    ) {
        (true, true) => {
            return Err(CliError::new(
                "--candidate-sources 和 --comparison-sources 不能同时指定",
            ));
        }
        (false, true) => RestoreSources::Candidate(input(
            &mut options.candidate_sources,
            "--candidate-sources",
        )?),
        _ => RestoreSources::Comparison(input(
            &mut options.comparison_sources,
            "--comparison-sources",
        )?),
    };
    let arm_input = input(&mut options.arm_input, "--arm-input")?;
    let fresh_target_verify = input(&mut options.fresh_target_verify, "--fresh-target-verify")?;
    let side = required(&mut options.side, "--side")?;
    if matches!(sources, RestoreSources::Candidate(_)) && side != RestoreInputSide::Candidate {
        return Err(CliError::new("--candidate-sources 只允许 --side candidate"));
    }
    let id = identifier(&mut options.id, "--id")?;
    let fault_at = required(&mut options.fault_at, "--fault-at")?;
    validate_fault_at(&fault_at)?;
    let publication = publication(&mut options)?;
    let timings =
        matches!(sources, RestoreSources::Candidate(_)) && std::mem::take(&mut options.timings);
    ensure_empty(&options, "product")?;
    Ok(RecoveryInputsCommand::Product(ProductInputOptions {
        timings,
        reference_plan,
        backup_receipt,
        sources,
        arm_input,
        fresh_target_verify,
        side,
        id,
        fault_at,
        publication,
    }))
}

fn build_measurement(mut options: Options) -> Result<RecoveryInputsCommand, CliError> {
    let continuation = match (
        options.continuation_result.take(),
        options.continuation_sha256.take(),
    ) {
        (None, None) => None,
        (Some(result), Some(sha256)) => {
            if !result.is_absolute() || !valid_sha256(&sha256) {
                return Err(CliError::new(
                    "--continuation-result 必须为绝对路径，--continuation-sha256 必须为 64 位小写十六进制摘要",
                ));
            }
            Some((
                path(
                    result,
                    LocalTestPathKind::ExistingFile,
                    "--continuation-result",
                )?,
                sha256,
            ))
        }
        _ => {
            return Err(CliError::new(
                "--continuation-result 与 --continuation-sha256 必须同时提供",
            ));
        }
    };
    if options.review_expired_registration && continuation.is_none() {
        return Err(CliError::new("登记审阅仅适用于完整续传结果与精确摘要"));
    }
    let selected = crate::cli::MeasurementInputOptions {
        continuation,
        review_expired_registration: std::mem::take(&mut options.review_expired_registration),
        reference_plan: input(&mut options.reference_plan, "--reference-plan")?,
        target_plan: input(&mut options.target_plan, "--target-plan")?,
        backup_receipt: input(&mut options.backup_receipt, "--backup-receipt")?,
        runtime_registration: input(&mut options.runtime_registration, "--runtime-registration")?,
        output: publication(&mut options)?
            .ok_or_else(|| CliError::new("测量观察必须显式指定 --output 与 --write"))?
            .output,
    };
    ensure_empty(&options, "measurement-bindings")?;
    Ok(RecoveryInputsCommand::MeasurementBindings(selected))
}

fn build_bindings(mut options: Options) -> Result<RecoveryInputsCommand, CliError> {
    let reference_plan = input(&mut options.reference_plan, "--reference-plan")?;
    let target_plan = input(&mut options.target_plan, "--target-plan")?;
    let backup_receipt = input(&mut options.backup_receipt, "--backup-receipt")?;
    let record = input(&mut options.record, "--record")?;
    let publication = publication(&mut options)?;
    ensure_empty(&options, "bindings")?;
    Ok(RecoveryInputsCommand::Bindings(BindingsInputOptions {
        reference_plan,
        target_plan,
        backup_receipt,
        record,
        publication,
    }))
}

fn publication(options: &mut Options) -> Result<Option<RestoreInputPublication>, CliError> {
    match (options.output.take(), options.write) {
        (None, false) => Ok(None),
        (Some(output), true) => {
            options.write = false;
            Ok(Some(RestoreInputPublication {
                output: output_path(output)?,
            }))
        }
        _ => Err(CliError::new(
            "输入预览不落盘；发布必须同时指定 --output 与 --write",
        )),
    }
}

fn ensure_empty(options: &Options, operation: &str) -> Result<(), CliError> {
    let present = [
        ("--arm-input", options.arm_input.is_some()),
        (
            "--fresh-target-verify",
            options.fresh_target_verify.is_some(),
        ),
        ("--side", options.side.is_some()),
        ("--id", options.id.is_some()),
        ("--work-dir", options.work_dir.is_some()),
        ("--reference-plan", options.reference_plan.is_some()),
        ("--backup-receipt", options.backup_receipt.is_some()),
        ("--comparison-sources", options.comparison_sources.is_some()),
        ("--candidate-sources", options.candidate_sources.is_some()),
        ("--fault-at", options.fault_at.is_some()),
        ("--target-plan", options.target_plan.is_some()),
        ("--record", options.record.is_some()),
        (
            "--runtime-registration",
            options.runtime_registration.is_some(),
        ),
        (
            "--continuation-result",
            options.continuation_result.is_some(),
        ),
        (
            "--continuation-sha256",
            options.continuation_sha256.is_some(),
        ),
        ("--output", options.output.is_some()),
        ("--write", options.write),
        ("--timings", options.timings),
        ("--independent-b1", options.independent_b1),
        (
            "--review-expired-registration",
            options.review_expired_registration,
        ),
        ("--candidate-backup", options.candidate_backup),
        (
            "--candidate-relationship",
            options.candidate_relationship.is_some(),
        ),
        (
            "--source-export-result",
            options.source_export_result.is_some(),
        ),
        ("--source-generation", options.source_generation.is_some()),
        ("--inventory", options.inventory.is_some()),
    ];
    if let Some((name, _)) = present.into_iter().find(|(_, value)| *value) {
        Err(CliError::new(format!(
            "{name} 不属于 recovery inputs {operation}"
        )))
    } else {
        Ok(())
    }
}

fn input(target: &mut Option<PathBuf>, name: &str) -> Result<PathBuf, CliError> {
    path(
        required(target, name)?,
        LocalTestPathKind::ExistingFile,
        name,
    )
}

fn output_path(value: PathBuf) -> Result<PathBuf, CliError> {
    let value = path(value, LocalTestPathKind::OutputFile, "--output")?;
    if !value.parent().is_some_and(std::path::Path::is_dir) {
        return Err(CliError::new("--output 的父目录必须已经存在"));
    }
    Ok(value)
}

fn path(value: PathBuf, kind: LocalTestPathKind, label: &str) -> Result<PathBuf, CliError> {
    let root = root_dir();
    let value = if value.is_absolute() {
        value
    } else {
        root.join(value)
    };
    validate_local_test_path(&value, &root, kind)
        .map_err(|error| CliError::new(format!("{label} 无效：{error}")))?;
    Ok(value)
}

fn identifier(target: &mut Option<String>, name: &str) -> Result<String, CliError> {
    let value = required(target, name)?;
    if value.is_empty()
        || value.len() > 64
        || !value
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        || !value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return Err(CliError::new(format!(
            "{name} 必须以小写字母或数字开头，只包含小写字母、数字、下划线或连字符，最长 64 字节"
        )));
    }
    Ok(value)
}

fn validate_fault_at(value: &str) -> Result<(), CliError> {
    let Some(body) = value.strip_suffix('Z') else {
        return Err(CliError::new("--fault-at 必须使用 UTC Z 时间"));
    };
    let precision = body
        .split_once('.')
        .map(|(_, fraction)| fraction.len())
        .unwrap_or(0);
    if !matches!(precision, 0 | 3 | 6)
        || rfc3339_order_key(value).is_err()
        || body
            .split_once('.')
            .is_some_and(|(_, fraction)| !fraction.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(CliError::new(
            "--fault-at 必须是 UTC Z 格式，并使用秒、毫秒或微秒精度",
        ));
    }
    Ok(())
}

fn required<T>(target: &mut Option<T>, name: &str) -> Result<T, CliError> {
    target
        .take()
        .ok_or_else(|| CliError::new(format!("缺少必需参数 {name}")))
}

fn set_path(target: &mut Option<PathBuf>, name: &str, value: &str) -> Result<(), CliError> {
    if target.is_some() {
        return Err(CliError::new(format!("{name} 不能重复")));
    }
    *target = Some(PathBuf::from(value));
    Ok(())
}

fn set_string(target: &mut Option<String>, name: &str, value: &str) -> Result<(), CliError> {
    if target.is_some() {
        return Err(CliError::new(format!("{name} 不能重复")));
    }
    *target = Some(value.to_owned());
    Ok(())
}

fn set_side(
    target: &mut Option<RestoreInputSide>,
    name: &str,
    value: &str,
) -> Result<(), CliError> {
    if target.is_some() {
        return Err(CliError::new(format!("{name} 不能重复")));
    }
    *target = Some(match value {
        "base" => RestoreInputSide::Base,
        "candidate" => RestoreInputSide::Candidate,
        _ => return Err(CliError::new("--side 只允许 base 或 candidate")),
    });
    Ok(())
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_value(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.contains(['\n', '\r', '\0'])
}

#[cfg(test)]
mod review_cli {
    use super::*;
    #[test]
    fn review_refuses_user_tasks_approval_or_missing_arguments() {
        let help = ["review-interrupted-copy", "--help"].map(str::to_owned);
        assert!(matches!(parse(&help), Ok(RecoveryInputsCommand::Help)));
        for flag in ["--request", "--approval", "--retry", "--pending", "--plan"] {
            let args = [
                "review-interrupted-copy",
                flag,
                "input.json",
                "--output",
                "out.json",
                "--write",
            ]
            .map(str::to_owned);
            assert!(parse(&args).is_err());
        }
        let no_write = [
            "review-interrupted-copy",
            "--marker-close",
            "in.json",
            "--output",
            "out.json",
        ]
        .map(str::to_owned);
        assert!(parse(&no_write).is_err());
    }
}
