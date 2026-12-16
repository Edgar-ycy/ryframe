//! 仅消费控制器从当前仓库受信通道取得的 Actions 响应。Git 差异不能证明运行环境一致。
//! Plan、Required、安全检查没有可复用的 Job 变体。调用方须在 Plan 与 Required 独立复核。
use super::{
    documentation, independent,
    resource_gate::{ChangeStatus, ChangedFile, parse_name_status},
    valid_git_sha,
};
use crate::process::command_output_quiet;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[path = "trusted_baseline/extended.rs"]
mod extended;
#[path = "trusted_baseline/frozen.rs"]
mod frozen;
#[path = "trusted_baseline/github.rs"]
mod github;
pub(super) use extended::ExtendedScope;
#[path = "trusted_baseline/scope.rs"]
mod scope;
pub(crate) use scope::Scope;

#[cfg(test)]
#[path = "../../tests/unit/ci/trusted_baseline.rs"]
mod tests;

const WORKFLOW: &str = ".github/workflows/ci.yml";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Workflow {
    Ordinary,
    Extended,
}
impl Workflow {
    fn path(self) -> &'static str {
        match self {
            Self::Ordinary => WORKFLOW,
            Self::Extended => ".github/workflows/extended-ci.yml",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Ordinary => "CI",
            Self::Extended => "Extended CI",
        }
    }
    fn jobs(self) -> &'static [Job] {
        match self {
            Self::Ordinary => &github::JOBS,
            Self::Extended => &extended::JOBS,
        }
    }
}
const INPUTS: [&str; 7] = [
    WORKFLOW,
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    "xtask/Cargo.toml",
    "xtask/src/ci.rs",
    "xtask/src/ci",
];
const PLAN: &str = "Plan & Preflight";
const REQUIRED: &str = "Required";
const SECURITY: &str = "Security, Supply Chain & Deployment";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Job {
    Python,
    Rust,
    Resource,
    Integration,
    Windows,
    Cgroup,
    Core,
    Business,
}

impl Job {
    fn workflow(self) -> Workflow {
        match self {
            Self::Cgroup | Self::Core | Self::Business => Workflow::Extended,
            _ => Workflow::Ordinary,
        }
    }
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Python => "preflight-python",
            Self::Rust => "rust-gate",
            Self::Resource => "resource-gate",
            Self::Integration => "integration",
            Self::Windows => "windows-smoke",
            Self::Cgroup => "devex-cgroup",
            Self::Core => "full-stack-e2e.core",
            Self::Business => "full-stack-e2e.business",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Python => "Preflight Python",
            Self::Rust => "Rust Gate",
            Self::Resource => "Resource & Contract Gate",
            Self::Integration => "MySQL 8.0.46, Redis 7.4.9 & AWS-LC TLS Integration",
            Self::Windows => "Windows Smoke",
            Self::Cgroup => "Linux DevEx Cgroup Memory",
            Self::Core => "Real API MySQL Redis full-stack build",
            Self::Business => "Generated business crate data migration build",
        }
    }
    fn steps(self) -> &'static [&'static str] {
        match self {
            Self::Python => &[
                "检出与 Plan 一致的后端源码",
                "检出 Plan 实际使用的前端提交",
                "安装 Rust 工具链",
                "固定 CI Python 3.12",
                "执行完整 Python 预检",
            ],
            Self::Rust => &[
                "检出后端源码",
                "安装 Rust 工具链",
                "安装固定版本 sccache",
                "预取离线业务夹具的跨平台锁定依赖",
                "选择匹配的前端提交",
                "检出前端资源 Workspace",
                "安装 Node.js",
                "安装 pnpm",
                "安装前端生成校验依赖",
                "执行 Clippy、feature、Workspace 测试与快照门禁",
            ],
            Self::Resource => &[
                "Initialize containers",
                "检出后端源码",
                "安装 Rust 工具链",
                "固定 CI Python 3.12",
                "预取离线业务夹具的跨平台锁定依赖",
                "选择匹配的前端提交",
                "检出前端资源 Workspace",
                "安装 Node.js",
                "安装 pnpm",
                "安装前端资源校验依赖",
                "验证 Rust 资源门禁回放器",
                "准备隔离服务文件配置",
                "执行资源影响闭包与消费者门禁",
            ],
            Self::Integration => &[
                "Initialize containers",
                "检出后端源码",
                "安装 Rust 工具链",
                "准备离线生成器的锁定 Cargo 依赖",
                "准备隔离服务文件配置",
                "验证 MySQL、Redis 与 AWS-LC TLS 真实出站协议",
            ],
            Self::Cgroup => extended::CGROUP,
            Self::Core => extended::CORE,
            Self::Business => extended::BUSINESS,
            Self::Windows => &[
                "检出后端源码",
                "安装 Rust 工具链",
                "安装固定版本 sccache",
                "校验候选契约并选择配套前端提交",
                "检出前端真实 Workspace",
                "安装 Node.js",
                "安装 pnpm",
                "安装前端依赖",
                "准备离线生成器的锁定 Cargo 依赖",
                "执行 Windows 产品、工具、进程与资源 Workspace 门禁",
            ],
        }
    }
    fn runner(self) -> &'static str {
        if self == Self::Windows {
            "windows-latest"
        } else {
            "ubuntu-24.04"
        }
    }
}

pub(crate) struct Push<'a> {
    pub(crate) event_name: &'a str,
    pub(crate) event: &'a Value,
    pub(crate) repository: &'a str,
    pub(crate) repository_id: u64,
    pub(crate) head: &'a str,
    pub(crate) workflow_id: u64,
    pub(crate) run_id: u64,
    pub(crate) run_number: u64,
    pub(crate) attempt: u64,
}

// 调用方先验证独立来源、有效期和实际覆盖。摘要须包括作业参数、有效断言、
// 镜像、工具链、配套前端、服务与外部输入。Actions 的 runner 标签本身不构成指纹。
pub(crate) struct Environment<'a> {
    pub(crate) run_id: u64,
    pub(crate) attempt: u64,
    // 当前作业可能尚未分配数字 ID，当前预期用 None，历史实测必须是实际 ID。
    pub(crate) job_id: Option<u64>,
    pub(crate) job: Job,
    pub(crate) head: &'a str,
    pub(crate) sha256: &'a str,
}

pub(crate) struct History<'a> {
    // 当前 workflow 的 main push 无状态过滤时间窗，包含当前运行及窗口内全部页。
    pub(crate) runs: &'a Value,
    // 对每个较早的成功运行只接受该 run_attempt 对应的完整 jobs 响应。
    pub(crate) jobs: &'a BTreeMap<u64, Value>,
    pub(crate) environments: &'a [Environment<'a>],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Impact {
    MustRun(&'static str),
    // 这里只提供复用候选；当前文档检查、完整计划和 Required 仍须通过。
    ProseOnly,
    IndependentTests,
}

#[derive(Debug)]
pub(crate) struct Baseline {
    pub(crate) job: Job,
    pub(crate) run_id: u64,
    pub(crate) attempt: u64,
    pub(crate) job_id: u64,
    pub(crate) base: String,
    pub(crate) head: String,
    pub(crate) inputs_sha256: String,
    pub(crate) environment_sha256: Option<String>,
    pub(crate) changes: Vec<ChangedFile>,
    pub(crate) impact: Impact,
}

impl Baseline {
    pub(crate) fn paths(&self) -> BTreeSet<&str> {
        self.changes
            .iter()
            .flat_map(|change| {
                change
                    .old_path
                    .as_deref()
                    .into_iter()
                    .chain([change.path.as_str()])
            })
            .collect()
    }
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = vec!["--no-replace-objects"];
    command.extend_from_slice(args);
    command_output_quiet(root, "git", &command)
        .map_err(|_| format!("无法核对 Git {}，必须重新执行", args[0]))
}

fn ancestor(root: &Path, base: &str, head: &str) -> Result<(), String> {
    if !valid_git_sha(base)
        || !valid_git_sha(head)
        || git(root, &["merge-base", base, head])?.trim() != base
    {
        return Err("缺少已核实的 Git 祖先关系".into());
    }
    Ok(())
}

fn inputs(root: &Path, sha: &str) -> Result<String, String> {
    workflow_inputs(root, sha, Workflow::Ordinary)
}
fn workflow_inputs(root: &Path, sha: &str, workflow: Workflow) -> Result<String, String> {
    let mut paths_required = INPUTS;
    paths_required[0] = workflow.path();
    let tree = git(
        root,
        &[&["ls-tree", "-z", sha, "--"][..], &paths_required[..]].concat(),
    )?;
    let mut paths = BTreeSet::new();
    for entry in tree.split_terminator('\0') {
        let (meta, path) = entry.split_once('\t').ok_or("Git 输入格式异常")?;
        let prefix = if path == "xtask/src/ci" {
            "040000 tree "
        } else {
            "100644 blob "
        };
        if !meta.strip_prefix(prefix).is_some_and(valid_git_sha)
            || !paths_required.contains(&path)
            || !paths.insert(path)
        {
            return Err("CI 必需输入类型、路径或标识无效".into());
        }
    }
    if paths.len() != INPUTS.len() {
        return Err("CI 工作流、工具链或计划器输入不完整".into());
    }
    Ok(hex::encode(Sha256::digest(tree.as_bytes())))
}

fn changes(root: &Path, base: &str, head: &str) -> Result<Vec<ChangedFile>, String> {
    let diff = git(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            base,
            head,
            "--",
        ],
    )?;
    if diff.contains('\\') || !diff.ends_with('\0') {
        return Err("累计路径为空或含不可安全归一的文件名".into());
    }
    parse_name_status(&diff)
}

fn positive(v: &Value, key: &str) -> Result<u64, String> {
    v[key]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or_else(|| format!("缺少或无效的 Actions {key}"))
}

fn time(v: &Value, key: &str) -> Result<OffsetDateTime, String> {
    v[key]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .ok_or_else(|| format!("缺少或无效的 Actions {key}"))
}

fn complete<'a>(response: &'a Value, key: &str) -> Result<&'a [Value], String> {
    let values = response[key].as_array().ok_or("缺少 Actions 响应列表")?;
    if values.is_empty() || response["total_count"].as_u64() != Some(values.len() as u64) {
        return Err(format!("Actions {key} 为空或分页不完整"));
    }
    Ok(values)
}

fn repository(push: &Push<'_>, repo: &Value) -> bool {
    repo["full_name"] == push.repository && repo["id"] == push.repository_id
}

fn verify_push(root: &Path, push: &Push<'_>) -> Result<(), String> {
    let evt = push.event;
    if push.event_name != "push"
        || evt["ref"] != "refs/heads/main"
        || evt["after"] != push.head
        || ["forced", "created", "deleted"]
            .iter()
            .any(|key| evt[*key].as_bool() != Some(false))
        || crate::cli::RepositorySlug::parse(push.repository, "repository").is_err()
        || push.repository_id == 0
        || push.workflow_id == 0
        || !repository(push, &evt["repository"])
        || !valid_git_sha(push.head)
        || !git(
            root,
            &["for-each-ref", "--format=%(refname)", "refs/replace/"],
        )?
        .is_empty()
        || git(root, &["rev-parse", "--is-shallow-repository"])?.trim() != "false"
        || git(root, &["rev-parse", "HEAD^{commit}"])?.trim() != push.head
    {
        return Err("不是可验证的当前仓库 main 普通 push 或完整检出".into());
    }
    let before = evt["before"].as_str().ok_or("缺少当前 push 的 before")?;
    if before == push.head {
        return Err("当前 push 缺少有效变化".into());
    }
    ancestor(root, before, push.head)
}

fn prior_runs<'a>(
    push: &Push<'_>,
    history: &History<'a>,
    workflow: Workflow,
) -> Result<Vec<&'a Value>, String> {
    let mut prior = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut current = None;
    for run in complete(history.runs, "workflow_runs")? {
        let id = positive(run, "id")?;
        let number = positive(run, "run_number")?;
        let attempt = positive(run, "run_attempt")?;
        if run["workflow_id"] != push.workflow_id
            || run["name"] != workflow.name()
            || run["path"] != workflow.path()
            || run["event"] != "push"
            || run["head_branch"] != "main"
            || !repository(push, &run["repository"])
            || !repository(push, &run["head_repository"])
            || !run["head_sha"].as_str().is_some_and(valid_git_sha)
            || !ids.insert(id)
        {
            return Err("Actions 运行来源或唯一性核对失败".into());
        }
        if id == push.run_id {
            if number != push.run_number
                || attempt != push.attempt
                || run["head_sha"] != push.head
                || run["status"] != "in_progress"
                || run.get("conclusion") != Some(&Value::Null)
            {
                return Err("当前 Actions 运行身份不符".into());
            }
            current = Some(time(run, "created_at")?);
        } else if id >= push.run_id
            || number >= push.run_number
            || prior.insert(number, run).is_some()
        {
            return Err("历史运行序号重复或不早于当前运行".into());
        }
    }
    let started = current.ok_or("未包含当前 Actions 运行")?;
    let mut candidates = Vec::new();
    for run in prior.into_values().rev() {
        let created = time(run, "created_at")?;
        if created >= started {
            return Err("历史运行创建时间不早于当前运行".into());
        }
        if run["status"] == "completed" && run["conclusion"] == "success" {
            let finished = time(run, "updated_at")?;
            if finished < created || finished >= started {
                return Err("历史成功未在当前运行前封口".into());
            }
            candidates.push(run);
        } else if !matches!(
            run["status"].as_str(),
            Some("completed" | "queued" | "in_progress" | "waiting" | "pending" | "requested")
        ) || (run["status"] == "completed"
            && !matches!(
                run["conclusion"].as_str(),
                Some(
                    "failure"
                        | "cancelled"
                        | "skipped"
                        | "timed_out"
                        | "neutral"
                        | "action_required"
                        | "stale"
                        | "startup_failure"
                )
            ))
            || (run["status"] != "completed" && run.get("conclusion") != Some(&Value::Null))
        {
            return Err("历史运行状态不完整".into());
        }
    }
    Ok(candidates)
}

fn steps(job: &Value, runner: &str, names: &[&str]) -> Result<(), String> {
    if job["status"] != "completed"
        || job["conclusion"] != "success"
        || !job["labels"]
            .as_array()
            .is_some_and(|values| values.len() == 1 && values[0] == runner)
    {
        return Err("作业未成功或平台标签不同".into());
    }
    let started = time(job, "started_at")?;
    let finished = time(job, "completed_at")?;
    let steps = job["steps"].as_array().ok_or("缺少作业步骤")?;
    let mut next = 0;
    let mut previous = 0;
    for step in steps {
        let number = positive(step, "number")?;
        if number <= previous {
            return Err("作业步骤序号重复或逆序".into());
        }
        previous = number;
        let name = step["name"].as_str().ok_or("缺少作业步骤名称")?;
        if names.contains(&name) {
            if names.get(next) != Some(&name)
                || step["status"] != "completed"
                || step["conclusion"] != "success"
            {
                return Err(format!("必需步骤缺失、重复、顺序错误或未成功：{name}"));
            }
            let start = time(step, "started_at")?;
            let end = time(step, "completed_at")?;
            if start < started || end < start || end > finished {
                return Err("必需步骤时间不在作业窗口内".into());
            }
            next += 1;
        }
    }
    if next != names.len() {
        return Err(format!("缺少必需步骤：{}", names[next]));
    }
    Ok(())
}

// 安全检查本轮仍独立执行。历史部署来源检查按影响决定两个镜像步骤是否同时跳过。
fn security_steps(job: &Value) -> Result<(), String> {
    let names = &[
        "Run actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
        "Install Rust toolchain",
        "Install cargo-audit",
        "Install cargo-deny",
        "校验供应链来源",
        "校验部署来源",
        "构建生产镜像",
        "校验生产镜像内容",
    ];
    let records = job["steps"].as_array().ok_or("缺少安全检查步骤")?;
    let mut deployment = records.iter().filter(|row| {
        row["name"]
            .as_str()
            .is_some_and(|name| names[5..].contains(&name))
    });
    // 任一步缺失、重复或顺序不符均不能作为跳过依据。
    if let (Some(source), Some(build), Some(check), None) = (
        deployment.next(),
        deployment.next(),
        deployment.next(),
        deployment.next(),
    ) && source["name"] == "校验部署来源"
        && build["name"] == "构建生产镜像"
        && check["name"] == "校验生产镜像内容"
        && [build, check]
            .iter()
            .all(|row| row["status"] == "completed" && row["conclusion"] == "skipped")
    {
        return steps(job, "ubuntu-24.04", &names[..6]);
    }
    steps(job, "ubuntu-24.04", names)
}

fn succeeded(run: &Value, jobs: &Value, job: Job) -> Result<Option<u64>, String> {
    let mut by_name = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let created = time(run, "created_at")?;
    let closed = time(run, "updated_at")?;
    for item in complete(jobs, "jobs")? {
        let name = item["name"].as_str().ok_or("缺少作业名称")?;
        if item["run_id"] != run["id"]
            || item["run_attempt"] != run["run_attempt"]
            || item["head_sha"] != run["head_sha"]
            || item["head_branch"] != "main"
            || item["workflow_name"] != job.workflow().name()
            || item["status"] != "completed"
            || !matches!(item["conclusion"].as_str(), Some("success" | "skipped"))
            || !ids.insert(positive(item, "id")?)
            || by_name.insert(name, item).is_some()
        {
            return Err("历史作业重复、运行代次或结果不符".into());
        }
        if item["conclusion"] == "success" {
            let start = time(item, "started_at")?;
            let end = time(item, "completed_at")?;
            if start < created || end < start || end > closed {
                return Err("作业时间不在运行窗口内".into());
            }
        }
    }
    if job.workflow() == Workflow::Extended {
        return extended::succeeded(&by_name, job);
    }
    let expected = [
        PLAN,
        REQUIRED,
        SECURITY,
        Job::Python.name(),
        Job::Rust.name(),
        Job::Windows.name(),
        Job::Resource.name(),
        Job::Integration.name(),
    ];
    if by_name.len() != expected.len() || expected.iter().any(|name| !by_name.contains_key(name)) {
        return Err("CI 作业集合不符".into());
    }
    steps(
        by_name[PLAN],
        "ubuntu-24.04",
        &[
            "Run actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
            "安装 Rust 工具链",
            "构建计划工具",
            "计算动态门禁计划",
            "检查后端 Rust 字节比例下限",
        ],
    )?;
    if by_name[Job::Python.name()]["conclusion"] == "success" {
        steps(
            by_name[PLAN],
            "ubuntu-24.04",
            &[
                "选择快速预检匹配的前端提交",
                "检出快速预检使用的前端源码",
                "安装 Rust 格式化工具链",
                "校验 GitHub Actions 工作流",
                "执行仓库快速预检",
            ],
        )?;
    }
    steps(
        by_name[REQUIRED],
        "ubuntu-24.04",
        &[
            "检出汇总规则",
            "安装 Rust 工具链",
            "构建汇总工具",
            "汇总必须门禁",
        ],
    )?;
    security_steps(by_name[SECURITY])?;
    let target = by_name[job.name()];
    if target["conclusion"] == "skipped" {
        return Ok(None);
    }
    steps(target, job.runner(), job.steps())?;
    Ok(Some(positive(target, "id")?))
}

fn fingerprint<'a>(
    history: &History<'a>,
    job: Job,
    run_id: u64,
    attempt: u64,
    job_id: Option<u64>,
    head: &str,
) -> Option<&'a str> {
    let mut candidates = history
        .environments
        .iter()
        .filter(|e| e.job == job && e.run_id == run_id);
    let proof = candidates.next()?;
    let sha = proof.sha256;
    (candidates.next().is_none()
        && proof.attempt == attempt
        && proof.job_id == job_id
        && proof.head == head
        && sha.len() == 64
        && sha.bytes().all(|b| b.is_ascii_hexdigit())
        && sha.bytes().any(|b| b != b'0'))
    .then_some(sha)
}

fn impact(root: &Path, proof: &Baseline) -> Result<Impact, String> {
    if proof.environment_sha256.is_none() {
        return Ok(Impact::MustRun(
            "历史与当前作业的可信环境或断言指纹缺失、重复或不同",
        ));
    }
    if proof
        .changes
        .iter()
        .any(|c| c.old_path.is_some() || c.status != ChangeStatus::Modified)
    {
        return Ok(Impact::MustRun("累计范围含新增、删除或重命名"));
    }
    if documentation::prose_only(root, &proof.base, &proof.head)
        .map_err(|_| "无法核验累计说明文字")?
    {
        return Ok(Impact::ProseOnly);
    }
    if matches!(proof.job, Job::Resource | Job::Integration)
        && independent::compare(root, &proof.base, &proof.head).map_err(|_| "无法核验独立测试")?
    {
        return Ok(Impact::IndependentTests);
    }
    Ok(Impact::MustRun("累计输入受影响、混合或无法安全分类"))
}

// Err 表示不能取基线，应执行本职责；不能转用 before 或未验证的旧响应。
// Ok 也不代表允许跳过，必须独立核对 impact 和当前计划的其他条件。
pub(crate) fn resolve(
    root: &Path,
    push: &Push<'_>,
    job: Job,
    history: &History<'_>,
) -> Result<Baseline, String> {
    verify_push(root, push)?;
    let runs = prior_runs(push, history, job.workflow())?;
    let head_inputs = workflow_inputs(root, push.head, job.workflow())?;
    for run in runs {
        let run_id = positive(run, "id")?;
        let attempt = positive(run, "run_attempt")?;
        let response = history.jobs.get(&run_id).ok_or("缺少成功运行的作业响应")?;
        let Some(job_id) = succeeded(run, response, job)? else {
            continue;
        };
        let base = run["head_sha"].as_str().ok_or("缺少基线提交")?;
        ancestor(
            root,
            base,
            push.event["before"].as_str().ok_or("缺少 before")?,
        )?;
        let changes = changes(root, base, push.head)?;
        let inputs_sha256 = workflow_inputs(root, base, job.workflow())?;
        let environment_sha256 = fingerprint(history, job, run_id, attempt, Some(job_id), base)
            .filter(|digest| {
                Some(*digest)
                    == fingerprint(history, job, push.run_id, push.attempt, None, push.head)
            })
            .map(str::to_owned);
        let mut proof = Baseline {
            job,
            run_id,
            attempt,
            job_id,
            base: base.to_owned(),
            head: push.head.to_owned(),
            inputs_sha256,
            environment_sha256,
            changes,
            impact: Impact::MustRun("工作流、计划器、锁文件或工具链发生变化"),
        };
        if proof.inputs_sha256 == head_inputs {
            proof.impact = impact(root, &proof)?
        }
        if git(root, &["rev-parse", "HEAD^{commit}"])?.trim() != push.head {
            return Err("核验期间 HEAD 已变化".into());
        }
        return Ok(proof);
    }
    Err(format!("{} 缺少较早的已核验成功作业", job.id()))
}
