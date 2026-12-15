use std::{collections::BTreeMap, path::PathBuf};

use serde::Deserialize;

use super::super::model::{
    CiCommand, CliError, ConsumerContractOptions, DeploymentOptions, DeploymentPhase,
    PreflightOptions, PreflightPart, RequiredAction, RequiredEvent, RequiredJobResult,
    RequiredNeed, RequiredOptions, ResourceGateReplayOptions, RustGateOptions, SecurityCommand,
    SecurityReportKind, SecurityReportOptions,
};

#[path = "ci/frontend_source.rs"]
mod frontend_source;
#[path = "ci/full_stack_config.rs"]
mod full_stack_config;
use frontend_source::parse_frontend_source;
#[path = "ci/required.rs"]
mod required;
#[path = "ci/resource_gate.rs"]
mod resource_gate;

pub(super) fn parse_ci(args: &[String]) -> Result<CiCommand, CliError> {
    match args {
        [command, rest @ ..] if command == "full-stack-config" => {
            full_stack_config::parse(rest).map(CiCommand::FullStackConfig)
        }
        [command, rest @ ..] if command == "plan" => parse_base_sha(rest).map(CiCommand::Plan),
        [command, rest @ ..] if command == "preflight" => {
            parse_preflight(rest).map(CiCommand::Preflight)
        }
        [command, rest @ ..] if command == "rust-gate" => {
            parse_rust_gate(rest).map(CiCommand::RustGate)
        }
        [command, operation, rest @ ..] if command == "resource-gate" && operation == "replay" => {
            parse_resource_gate_replay(rest).map(CiCommand::ResourceGateReplay)
        }
        [command, rest @ ..] if command == "resource-gate" => {
            resource_gate::parse(rest).map(CiCommand::ResourceGate)
        }
        [command] if command == "integration" => Ok(CiCommand::Integration),
        [command, rest @ ..] if command == "consumer-contract" => {
            parse_consumer_contract(rest).map(CiCommand::ConsumerContract)
        }
        [command, rest @ ..] if command == "frontend-source" => {
            parse_frontend_source(rest).map(CiCommand::FrontendSource)
        }
        [command, option, input] if command == "extended-required" && option == "--input" => {
            required::read_extended(input).map(CiCommand::ExtendedRequired)
        }
        [command, rest @ ..] if command == "required" => {
            parse_required(rest).map(CiCommand::Required)
        }
        [command, operation] if command == "security" && operation == "source" => {
            Ok(CiCommand::Security(SecurityCommand::Source))
        }
        [command, operation, kind, rest @ ..] if command == "security" && operation == "report" => {
            parse_security_report(kind, rest)
                .map(SecurityCommand::Report)
                .map(CiCommand::Security)
        }
        [command, operation, phase, rest @ ..]
            if command == "security" && operation == "deployment" =>
        {
            parse_deployment(phase, rest)
                .map(SecurityCommand::Deployment)
                .map(CiCommand::Security)
        }
        _ => Err(CliError::new(
            "用法：cargo xtask check ci <plan|preflight|rust-gate|resource-gate|integration|consumer-contract|frontend-source|required|extended-required|security>；正式消费契约使用 consumer-contract [--frontend-ref <SHA>] [--target-dir <绝对目录>] [--backend-head <SHA> --backend-repository <owner/repo> --candidate-openapi <绝对文件>]；前端来源使用 frontend-source --event-name <事件> [--event <绝对文件>] [--base-sha <SHA>] [--prefer-marker] [--candidate-openapi <绝对文件>] [--release-ref <ref>] [--fallback-main-on-invalid-base]；安全门禁使用 security source、security report <cyclonedx|trivy> 或 security deployment <source|image>；资源门禁回放由 Rust 执行：resource-gate replay --manifest <文件> --work-dir <.local-tests/resource-gate-replay 内目录> --report <同一目录内新文件> [--activation-gate]",
        )),
    }
}

fn set_target_dir(slot: &mut Option<PathBuf>, value: Option<&String>) -> Result<(), CliError> {
    let path = PathBuf::from(required_argument(value, "--target-dir")?);
    if !path.is_absolute() {
        return Err(CliError::new("--target-dir 必须是绝对目录"));
    }
    if slot.replace(path).is_some() {
        return Err(CliError::new("--target-dir 不能重复"));
    }
    Ok(())
}

fn parse_rust_gate(args: &[String]) -> Result<RustGateOptions, CliError> {
    let mut options = RustGateOptions::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--frontend-ref" => {
                let value = required_argument(args.get(index + 1), "--frontend-ref")?;
                if options.frontend_ref.replace(value.to_owned()).is_some() {
                    return Err(CliError::new("--frontend-ref 不能重复"));
                }
                index += 2;
            }
            "--profile" => {
                let value = required_argument(args.get(index + 1), "--profile")?;
                if !matches!(value, "standard" | "windows-smoke") {
                    return Err(CliError::new("--profile 只允许 standard 或 windows-smoke"));
                }
                if options.profile.replace(value.to_owned()).is_some() {
                    return Err(CliError::new("--profile 不能重复"));
                }
                index += 2;
            }
            name @ ("--jobs" | "--test-jobs") => {
                let value = required_argument(args.get(index + 1), name)?;
                let (slot, minimum) = if name == "--jobs" {
                    (&mut options.jobs, 2)
                } else {
                    (&mut options.test_jobs, 1)
                };
                let jobs = value
                    .parse::<usize>()
                    .ok()
                    .filter(|jobs| (minimum..=64).contains(jobs))
                    .ok_or_else(|| {
                        CliError::new(format!("{name} 必须是 {minimum} 到 64 的整数"))
                    })?;
                if slot.replace(jobs).is_some() {
                    return Err(CliError::new(format!("{name} 不能重复")));
                }
                index += 2;
            }
            "--target-dir" => {
                set_target_dir(&mut options.target_dir, args.get(index + 1))?;
                index += 2;
            }
            "--plan" => {
                super::set_once(&mut options.plan, "--plan")?;
                index += 1;
            }
            unknown => return Err(CliError::new(format!("未知参数：{unknown}"))),
        }
    }
    if options.profile.as_deref() == Some("windows-smoke")
        && (options.jobs.is_some() || options.plan)
    {
        return Err(CliError::new(
            "--jobs 和 --plan 只适用于 standard Rust gate",
        ));
    }
    if let Some(frontend_ref) = options.frontend_ref.as_deref() {
        if !valid_git_sha(frontend_ref) {
            return Err(CliError::new(
                "--frontend-ref 必须是非零的 40 位十六进制提交 SHA",
            ));
        }
        options.frontend_ref = Some(frontend_ref.to_ascii_lowercase());
    }
    Ok(options)
}

fn parse_consumer_contract(args: &[String]) -> Result<ConsumerContractOptions, CliError> {
    let mut options = ConsumerContractOptions::default();
    let mut index = 0;
    while index < args.len() {
        let (slot, name) = match args[index].as_str() {
            "--frontend-ref" => (&mut options.frontend_ref, "--frontend-ref"),
            "--backend-head" => (&mut options.backend_head, "--backend-head"),
            "--backend-repository" => (&mut options.backend_repository, "--backend-repository"),
            "--target-dir" => {
                set_target_dir(&mut options.target_dir, args.get(index + 1))?;
                index += 2;
                continue;
            }
            "--candidate-openapi" => {
                let value = required_argument(args.get(index + 1), "--candidate-openapi")?;
                if options
                    .candidate_openapi
                    .replace(PathBuf::from(value))
                    .is_some()
                {
                    return Err(CliError::new("--candidate-openapi 不能重复"));
                }
                index += 2;
                continue;
            }
            unknown => return Err(CliError::new(format!("未知参数：{unknown}"))),
        };
        let value = required_argument(args.get(index + 1), name)?;
        if slot.replace(value.to_owned()).is_some() {
            return Err(CliError::new(format!("{name} 不能重复")));
        }
        index += 2;
    }

    if let Some(head) = options.backend_head.as_deref() {
        if !valid_git_sha(head) {
            return Err(CliError::new(
                "--backend-head 必须是非零的 40 位十六进制提交 SHA",
            ));
        }
        options.backend_head = Some(head.to_ascii_lowercase());
    }
    if let Some(frontend_ref) = options.frontend_ref.as_deref() {
        if !valid_git_sha(frontend_ref) {
            return Err(CliError::new(
                "--frontend-ref 必须是非零的 40 位十六进制提交 SHA",
            ));
        }
        options.frontend_ref = Some(frontend_ref.to_ascii_lowercase());
    }
    if options
        .candidate_openapi
        .as_ref()
        .is_some_and(|path| !path.is_absolute())
    {
        return Err(CliError::new("--candidate-openapi 必须是绝对路径"));
    }
    let source_fields = [
        options.backend_head.is_some(),
        options.backend_repository.is_some(),
        options.candidate_openapi.is_some(),
    ];
    if source_fields.iter().any(|present| *present) && !source_fields.iter().all(|present| *present)
    {
        return Err(CliError::new(
            "正式消费契约来源校验必须同时提供 --backend-head、--backend-repository 和 --candidate-openapi",
        ));
    }
    Ok(options)
}

fn parse_preflight(args: &[String]) -> Result<PreflightOptions, CliError> {
    let mut options = PreflightOptions::default();
    let mut seen_base = false;
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err(CliError::new("preflight 参数缺少值"));
        };
        match flag.as_str() {
            "--base-sha" if !seen_base => {
                seen_base = true;
                options.base_sha = parse_base_sha(pair)?;
            }
            "--part" if options.part.is_none() => {
                options.part = Some(match value.as_str() {
                    "checks" => PreflightPart::Checks,
                    "python" => PreflightPart::Python,
                    _ => return Err(CliError::new("preflight --part 只接受 checks 或 python")),
                });
            }
            "--base-sha" | "--part" => {
                return Err(CliError::new("preflight --base-sha 和 --part 均不得重复"));
            }
            _ => return Err(CliError::new("preflight 只接受 --base-sha 和 --part")),
        }
    }
    Ok(options)
}

fn parse_base_sha(args: &[String]) -> Result<Option<String>, CliError> {
    match args {
        [] => Ok(None),
        [option, value] if option == "--base-sha" => {
            if value.is_empty() {
                return Ok(None);
            }
            if !valid_git_sha(value) {
                return Err(CliError::new(
                    "--base-sha 必须是非零的 40 位十六进制提交 SHA；无基准事件应传空值或省略参数",
                ));
            }
            Ok(Some(value.to_ascii_lowercase()))
        }
        _ => Err(CliError::new(
            "此 CI 子命令只接受可选参数 --base-sha <SHA>，不得重复指定",
        )),
    }
}

fn valid_git_sha(value: &str) -> bool {
    value.len() == 40
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !value.bytes().all(|byte| byte == b'0')
}

fn parse_security_report(kind: &str, args: &[String]) -> Result<SecurityReportOptions, CliError> {
    let kind = match kind {
        "cyclonedx" => SecurityReportKind::CycloneDx,
        "trivy" => SecurityReportKind::Trivy,
        _ => return Err(CliError::new("security report 只允许 cyclonedx 或 trivy")),
    };
    let mut input = None;
    let mut require_reproducible = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--input" => {
                let value = required_argument(args.get(index + 1), "--input")?;
                if input.replace(PathBuf::from(value)).is_some() {
                    return Err(CliError::new("--input 不能重复"));
                }
                index += 2;
            }
            "--require-reproducible"
                if kind == SecurityReportKind::CycloneDx && !require_reproducible =>
            {
                require_reproducible = true;
                index += 1;
            }
            "--require-reproducible" if kind == SecurityReportKind::Trivy => {
                return Err(CliError::new(
                    "--require-reproducible 只适用于 CycloneDX 报告",
                ));
            }
            "--require-reproducible" => {
                return Err(CliError::new("--require-reproducible 不能重复"));
            }
            unknown => return Err(CliError::new(format!("未知参数：{unknown}"))),
        }
    }
    let input = input.ok_or_else(|| CliError::new("缺少必需参数 --input"))?;
    if !input.is_absolute() {
        return Err(CliError::new("--input 必须是绝对路径"));
    }
    Ok(SecurityReportOptions {
        kind,
        input,
        require_reproducible,
    })
}

fn parse_deployment(phase: &str, args: &[String]) -> Result<DeploymentOptions, CliError> {
    let phase = match phase {
        "source" => DeploymentPhase::Source,
        "image" => DeploymentPhase::Image,
        _ => return Err(CliError::new("deployment 阶段只允许 source 或 image")),
    };
    let allowed = match phase {
        DeploymentPhase::Source => ["--base", "--head", "--github-output"].as_slice(),
        DeploymentPhase::Image => ["--base", "--head", "--image", "--expected-commit"].as_slice(),
    };
    let values = deployment_named_options(args, allowed)?;
    let base = deployment_value(&values, "--base", true)?.to_owned();
    let head = deployment_value(&values, "--head", true)?.to_owned();
    let github_output = values.get("--github-output").map(PathBuf::from);
    let image = values.get("--image").cloned();
    let expected_commit = values.get("--expected-commit").cloned();
    if github_output
        .as_ref()
        .is_some_and(|path| !path.is_absolute())
    {
        return Err(CliError::new("--github-output 必须是绝对路径"));
    }
    if image
        .as_deref()
        .is_some_and(|value| !valid_image_reference(value))
    {
        return Err(CliError::new("--image 格式无效"));
    }
    if expected_commit
        .as_deref()
        .is_some_and(|value| !valid_sha(value))
    {
        return Err(CliError::new(
            "--expected-commit 必须是非零的 40 位小写十六进制 SHA",
        ));
    }
    if phase == DeploymentPhase::Image
        && valid_sha(&head)
        && expected_commit.as_deref() != Some(head.as_str())
    {
        return Err(CliError::new(
            "有效的 --head 必须与 --expected-commit 精确一致",
        ));
    }
    Ok(DeploymentOptions {
        phase,
        base,
        head,
        github_output,
        image,
        expected_commit,
    })
}

fn deployment_named_options(
    args: &[String],
    allowed: &[&str],
) -> Result<BTreeMap<String, String>, CliError> {
    let mut values = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        if !allowed.contains(&option) {
            return Err(CliError::new(format!("未知参数：{option}")));
        }
        let allow_empty = matches!(option, "--base" | "--head");
        let value = args
            .get(index + 1)
            .filter(|value| (allow_empty || !value.trim().is_empty()) && !value.starts_with('-'))
            .ok_or_else(|| CliError::new(format!("{option} 缺少取值")))?;
        if values.insert(option.to_owned(), value.clone()).is_some() {
            return Err(CliError::new(format!("{option} 不能重复")));
        }
        index += 2;
    }
    for option in allowed {
        deployment_value(&values, option, matches!(*option, "--base" | "--head"))?;
    }
    Ok(values)
}

fn deployment_value<'a>(
    values: &'a BTreeMap<String, String>,
    option: &str,
    allow_empty: bool,
) -> Result<&'a str, CliError> {
    values
        .get(option)
        .filter(|value| allow_empty || !value.is_empty())
        .map(String::as_str)
        .ok_or_else(|| CliError::new(format!("缺少必需参数 {option}")))
}

fn valid_sha(value: &str) -> bool {
    value.len() == 40
        && !value.bytes().all(|byte| byte == b'0')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn valid_image_reference(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'.' | b'_' | b'/' | b'@' | b':' | b'+' | b'-')
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequiredNeedDocument {
    result: String,
    #[serde(default, deserialize_with = "required::unique_map")]
    outputs: BTreeMap<String, String>,
}

fn parse_required(args: &[String]) -> Result<RequiredOptions, CliError> {
    let values = required_named_options(args)?;
    if let Some(input) = values.get("--input") {
        if values.len() != 1 {
            return Err(CliError::new(
                "--input 不能与 --event/--action/--needs-json 混用",
            ));
        }
        return required::read(input);
    }
    let event = RequiredEvent::parse(required_value(&values, "--event")?)?;
    let action = RequiredAction::parse(event, values.get("--action").map(String::as_str))?;
    let needs = parse_required_needs(required_value(&values, "--needs-json")?)?;
    Ok(RequiredOptions {
        event,
        action,
        needs,
    })
}

fn required_named_options(args: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let allowed = ["--input", "--event", "--action", "--needs-json"];
    let mut values = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        if !allowed.contains(&option) {
            return Err(CliError::new(format!("未知参数：{option}")));
        }
        let value = args
            .get(index + 1)
            .filter(|value| option == "--action" || !value.trim().is_empty())
            .filter(|value| value.is_empty() || !value.starts_with('-'))
            .ok_or_else(|| CliError::new(format!("{option} 缺少取值")))?;
        if values.insert(option.to_owned(), value.clone()).is_some() {
            return Err(CliError::new(format!("{option} 不能重复")));
        }
        index += 2;
    }
    Ok(values)
}

fn required_value<'a>(
    values: &'a BTreeMap<String, String>,
    option: &str,
) -> Result<&'a str, CliError> {
    values
        .get(option)
        .map(String::as_str)
        .ok_or_else(|| CliError::new(format!("缺少必需参数 {option}")))
}

fn parse_required_needs(value: &str) -> Result<BTreeMap<String, RequiredNeed>, CliError> {
    let document = required::needs(value)?;
    validated_needs(document)
}

fn validated_needs(
    document: BTreeMap<String, RequiredNeedDocument>,
) -> Result<BTreeMap<String, RequiredNeed>, CliError> {
    let mut needs = BTreeMap::new();
    for (name, need) in document {
        validate_need(&name, &need)?;
        needs.insert(
            name,
            RequiredNeed {
                result: RequiredJobResult::parse(&need.result)?,
                outputs: need.outputs,
            },
        );
    }
    Ok(needs)
}

fn validate_need(name: &str, need: &RequiredNeedDocument) -> Result<(), CliError> {
    if name.trim().is_empty() {
        return Err(CliError::new("needs JSON 的 job 名称必须是非空字符串"));
    }
    if need.outputs.keys().any(|name| name.trim().is_empty())
        || need.outputs.values().any(|value| value.is_empty())
    {
        return Err(CliError::new(
            "needs JSON 的 output 名称和值必须是非空字符串",
        ));
    }
    Ok(())
}

fn parse_resource_gate_replay(args: &[String]) -> Result<ResourceGateReplayOptions, CliError> {
    let mut manifest = None;
    let mut work_dir = None;
    let mut report = None;
    let mut activation_gate = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--manifest" | "--work-dir" | "--report" => {
                let option = args[index].as_str();
                let value = required_argument(args.get(index + 1), option)?;
                let target = match option {
                    "--manifest" => &mut manifest,
                    "--work-dir" => &mut work_dir,
                    "--report" => &mut report,
                    _ => unreachable!(),
                };
                if target.replace(PathBuf::from(value)).is_some() {
                    return Err(CliError::new(format!("{option} 不能重复")));
                }
                index += 2;
            }
            "--activation-gate" if !activation_gate => {
                activation_gate = true;
                index += 1;
            }
            "--activation-gate" => return Err(CliError::new("--activation-gate 不能重复")),
            unknown => return Err(CliError::new(format!("未知参数：{unknown}"))),
        }
    }
    Ok(ResourceGateReplayOptions {
        manifest: manifest.ok_or_else(|| CliError::new("缺少必需参数 --manifest"))?,
        work_dir: work_dir.ok_or_else(|| CliError::new("缺少必需参数 --work-dir"))?,
        report: report.ok_or_else(|| CliError::new("缺少必需参数 --report"))?,
        activation_gate,
    })
}

fn required_argument<'a>(value: Option<&'a String>, option: &str) -> Result<&'a str, CliError> {
    value
        .filter(|value| !value.trim().is_empty() && !value.starts_with('-'))
        .map(String::as_str)
        .ok_or_else(|| CliError::new(format!("{option} 缺少取值")))
}
