use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Result,
    cli::{
        RepositorySlug, RequiredAction, RequiredEvent, RequiredJobResult, RequiredOptions,
        valid_frontend_source_sha,
    },
};

use super::task_plan::{CiJob, plan_outputs, required_ci_jobs};

const FIXED_REQUIRED_JOBS: &[&str] = &["plan", "windows-smoke", "security-audit"];
const PLAN_EVIDENCE_OUTPUTS: [&str; 7] = [
    "language_check",
    "workflow_check",
    "preflight_check",
    "backend_commit",
    "preflight_frontend_repository",
    "preflight_frontend_commit",
    "windows_backend_commit",
];

pub(super) fn run(options: &RequiredOptions) -> Result<()> {
    let root = crate::workspace::root_dir();
    let event = options.event.as_str();
    if std::env::var("GITHUB_EVENT_NAME")? != event {
        return Err("Required 事件与运行环境不符".into());
    }
    let action = options.action.map(RequiredAction::as_str).unwrap_or("");
    if options.event == RequiredEvent::PullRequest {
        let path = std::env::var_os("GITHUB_EVENT_PATH").ok_or("缺少 PR 事件文件")?;
        let event: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        if event["action"].as_str() != Some(action) {
            return Err("Required 的 PR 动作与事件原件不一致".into());
        }
    }
    let base = super::documentation::event_base(event);
    let mut options = options.clone();
    let scope = super::trusted_baseline::Scope::collect(&root, event, action, base.as_deref())?
        .map(|scope| {
            let plan = options
                .needs
                .get_mut("plan")
                .ok_or("Required 缺少 Plan 结果")?;
            scope.reconcile(&mut plan.outputs)
        })
        .transpose()?;
    let expected = match &scope {
        Some(scope) => scope.jobs(&root, base.as_deref())?,
        None => {
            let isolated = super::independent::independent(&root, event, action, base.as_deref());
            super::select_jobs(&root, event, action, base.as_deref(), isolated)?
        }
    };
    let head = super::independent::checked_head(&root)?;
    let source = super::independent::source_head(event, &head)?;
    let errors = validate_required_jobs(&options, &expected, &head, &source)?;
    if !errors.is_empty() {
        return Err(errors.join("\n").into());
    }
    if expected.contains(&CiJob::Preflight) {
        let repository = super::frontend_source::select_frontend_repository(&root, || {
            std::env::var("GITHUB_REPOSITORY_OWNER").ok()
        })?;
        let plan = &options.needs["plan"].outputs;
        if plan["preflight_frontend_repository"] != repository {
            return Err("预检前端仓库与当前工作区登记不一致".into());
        }
        if options.event == RequiredEvent::PullRequest {
            super::frontend_source::verify_pr_frontend_checkout(
                &root,
                std::env::var_os("GITHUB_EVENT_PATH").map(Into::into),
                base.clone(),
                &plan["preflight_frontend_commit"],
            )?;
        }
    }
    let deployment_base = deployment_base(options.event, base.as_deref(), scope.as_ref());
    let deployment = super::deployment_required_at(&root, deployment_base, &head)?;
    verify_deployment(&options.needs["security-audit"].outputs, &head, deployment)?;
    let action = match options.action {
        Some(action) => format!(", action={}", action.as_str()),
        None => String::new(),
    };
    println!(
        "Required 汇总校验通过（event={}{}）",
        options.event.as_str(),
        action
    );
    Ok(())
}

pub(crate) fn validate_required_jobs(
    options: &RequiredOptions,
    expected: &[CiJob],
    head: &str,
    source: &str,
) -> Result<Vec<String>> {
    let mut errors = Vec::new();
    validate_names(
        "required job",
        required_job_names(),
        options.needs.keys().map(String::as_str).collect(),
        &mut errors,
    );
    let Some(plan) = options.needs.get("plan") else {
        return Ok(errors);
    };
    validate_names(
        "CI plan 输出",
        plan_output_names(),
        plan.outputs
            .keys()
            .map(String::as_str)
            .filter(|name| !PLAN_EVIDENCE_OUTPUTS.contains(name))
            .collect(),
        &mut errors,
    );
    let invalid = plan
        .outputs
        .iter()
        .filter(|(name, _)| !PLAN_EVIDENCE_OUTPUTS.contains(&name.as_str()))
        .filter_map(|(name, value)| (!matches!(value.as_str(), "true" | "false")).then_some(name))
        .cloned()
        .collect::<Vec<_>>();
    if !invalid.is_empty() {
        errors.push(format!(
            "CI plan 输出必须是 true/false：{}",
            invalid.join(", ")
        ));
    }
    if !errors.is_empty() {
        return Ok(errors);
    }
    if plan_outputs(expected)
        .into_iter()
        .any(|(name, enabled)| plan.outputs[name] != bool_text(enabled))
    {
        errors.push("必须执行同一 CI 计划器独立选择的门禁".into());
    }
    if expected.contains(&CiJob::Preflight) && !output_enabled(&plan.outputs, CiJob::Preflight) {
        errors.push("当前变更必须启用 preflight".into());
    }
    for key in ["language_check", "workflow_check", "preflight_check"] {
        let required = key == "language_check" || expected.contains(&CiJob::Preflight);
        let outcome = if required { "success" } else { "skipped" };
        if plan.outputs.get(key).map(String::as_str) != Some(outcome) {
            errors.push(format!("计划步骤 {key} 缺少实际结果或结果不是 {outcome}"));
        }
    }
    validate_preflight_source(&plan.outputs, &mut errors);
    validate_results(options, &plan.outputs, &mut errors);
    validate_platform_sources(
        options,
        expected.contains(&CiJob::Preflight),
        head,
        source,
        &mut errors,
    );
    let resource = &options.needs["resource-gate"].outputs;
    if expected.contains(&CiJob::ConsumerContract) {
        if options.event != RequiredEvent::PullRequest
            || resource.get("consumer_backend").map(String::as_str) != Some(source)
            || resource.get("consumer_repository")
                != plan.outputs.get("preflight_frontend_repository")
            || resource.get("frontend_commit") != plan.outputs.get("preflight_frontend_commit")
        {
            errors.push("消费者步骤未成功或前后端实际检出与计划、事件不同源".into());
        }
    } else if ["consumer_backend", "consumer_repository"]
        .iter()
        .any(|key| resource.get(*key).is_some_and(|value| !value.is_empty()))
    {
        errors.push("未计划消费者检查却出现消费者执行证明".into());
    }
    if !plan
        .outputs
        .get("backend_commit")
        .is_some_and(|sha| super::valid_git_sha(sha) && sha == head)
    {
        errors.push("CI plan 缺少后端实际检出提交或与汇总检出不一致".into());
    }
    if expected.contains(&CiJob::Preflight) {
        for (kind, job) in [
            (CiJob::RustGate, "rust-gate"),
            (CiJob::ResourceGate, "resource-gate"),
            (CiJob::Integration, "integration"),
        ] {
            if !expected.contains(&kind) {
                continue;
            }
            let checked = &options.needs[job].outputs;
            if checked.get("verified_backend").map(String::as_str) != Some(source) {
                errors.push(format!("{job} 必需步骤未成功或后端实际检出不同源"));
            }
            if job != "integration"
                && (checked.get("frontend_commit") != plan.outputs.get("preflight_frontend_commit")
                    || checked.get("frontend_repository")
                        != plan.outputs.get("preflight_frontend_repository"))
            {
                errors.push(format!("{job} 前端实际检出与预检仓库或提交不一致"));
            }
        }
    }
    Ok(errors)
}

fn validate_names(
    label: &str,
    expected: BTreeSet<&str>,
    actual: BTreeSet<&str>,
    errors: &mut Vec<String>,
) {
    let missing = expected.difference(&actual).copied().collect::<Vec<_>>();
    let extra = actual.difference(&expected).copied().collect::<Vec<_>>();
    if !missing.is_empty() {
        errors.push(format!("缺少{label}：{}", missing.join(", ")));
    }
    if !extra.is_empty() {
        errors.push(format!("包含未知{label}：{}", extra.join(", ")));
    }
}

fn required_job_names() -> BTreeSet<&'static str> {
    FIXED_REQUIRED_JOBS
        .iter()
        .copied()
        .chain(required_ci_jobs().map(|(_, name)| name))
        .collect()
}

fn plan_output_names() -> BTreeSet<&'static str> {
    plan_outputs(&[])
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn validate_platform_sources(
    options: &RequiredOptions,
    enabled: bool,
    head: &str,
    source: &str,
    errors: &mut Vec<String>,
) {
    let plan = &options.needs["plan"].outputs;
    let windows = plan
        .get("windows_backend_commit")
        .map(String::as_str)
        .unwrap_or("");
    let expected = if enabled { source } else { "" };
    if windows != expected {
        errors.push("Windows 计划与事件指定的后端提交不一致".into());
    }
    // PR 的 Python 预检在合并提交执行，Windows 保持贡献者原始提交覆盖。
    for (job, backend) in [("preflight-python", head), ("windows-smoke", source)] {
        let actual = &options.needs[job].outputs;
        if !enabled {
            if !actual.is_empty() {
                errors.push(format!("{job} 不适用却出现执行证明"));
            }
            continue;
        }
        if actual.len() != 3
            || actual.get("verified_backend").map(String::as_str) != Some(backend)
            || actual.get("frontend_repository") != plan.get("preflight_frontend_repository")
            || actual.get("frontend_commit") != plan.get("preflight_frontend_commit")
        {
            errors.push(format!("{job} 必需步骤未成功或前后端检出不同源"));
        }
    }
}

fn validate_preflight_source(outputs: &BTreeMap<String, String>, errors: &mut Vec<String>) {
    let repository = outputs.get("preflight_frontend_repository");
    let commit = outputs.get("preflight_frontend_commit");
    let enabled = output_enabled(outputs, CiJob::Preflight);
    let valid = match (enabled, repository, commit) {
        (true, Some(repository), Some(commit)) => {
            RepositorySlug::parse(repository, "preflight_frontend_repository").is_ok()
                && valid_frontend_source_sha(commit)
        }
        (false, None, None) => true,
        (false, Some(repository), Some(commit)) => repository.is_empty() && commit.is_empty(),
        _ => false,
    };
    if !valid {
        errors.push("CI plan 的预检前端仓库与精确检出 SHA 必须完整并与 preflight 状态一致".into());
    }
}

fn validate_results(
    options: &RequiredOptions,
    outputs: &BTreeMap<String, String>,
    errors: &mut Vec<String>,
) {
    let mut expected = required_job_names()
        .into_iter()
        .map(|name| (name, RequiredJobResult::Skipped))
        .collect::<BTreeMap<_, _>>();
    expected.insert("plan", RequiredJobResult::Success);
    for (job, workflow_name) in required_ci_jobs() {
        let enabled = if job == CiJob::ResourceGate {
            output_enabled(outputs, CiJob::ResourceGate)
                || output_enabled(outputs, CiJob::ConsumerContract)
        } else {
            output_enabled(outputs, job)
        };
        expected.insert(
            workflow_name,
            if enabled {
                RequiredJobResult::Success
            } else {
                RequiredJobResult::Skipped
            },
        );
    }
    expected.insert("security-audit", RequiredJobResult::Success);
    if output_enabled(outputs, CiJob::Preflight) {
        expected.insert("windows-smoke", RequiredJobResult::Success);
    }
    for (name, expected_result) in expected {
        let actual = options
            .needs
            .get(name)
            .expect("required 名称已在前置步骤完整核验")
            .result;
        if actual != expected_result {
            errors.push(format!(
                "{name} 期望 {}，实际 {}",
                expected_result.as_str(),
                actual.as_str()
            ));
        }
    }
}

fn output_enabled(outputs: &BTreeMap<String, String>, job: CiJob) -> bool {
    outputs.get(job.output_name()).map(String::as_str) == Some("true")
}

fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

pub(super) fn verify_deployment(
    outputs: &BTreeMap<String, String>,
    head: &str,
    required: bool,
) -> Result<()> {
    let image = if required { "success" } else { "skipped" };
    for (key, value) in [
        ("verified_backend", head),
        ("supply_chain", "success"),
        ("deployment_source", "success"),
        ("deployment_required", bool_text(required)),
        ("deployment_build", image),
        ("deployment_image", image),
    ] {
        if outputs.get(key).map(String::as_str) != Some(value) {
            return Err(
                format!("security-audit 的 {key} 与实际检出或独立重算的部署计划不一致").into(),
            );
        }
    }
    Ok(())
}

pub(super) fn deployment_base<'a>(
    event: RequiredEvent,
    before: Option<&'a str>,
    scope: Option<&'a super::trusted_baseline::Scope>,
) -> &'a str {
    match event {
        RequiredEvent::PullRequest => before.unwrap_or(""),
        RequiredEvent::Push => scope.map_or("", super::trusted_baseline::Scope::deployment_base),
        RequiredEvent::WorkflowDispatch => "",
    }
}
