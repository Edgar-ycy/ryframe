//! 普通及扩展 main 推送的只读取证。API 响应只供本次 Plan 或 Required 使用。
//! 不记录请求头、响应正文或错误正文，不接受调用方提供的下载地址。
use super::{
    Baseline, Environment, History, Job, Push, Workflow, positive, prior_runs, resolve, succeeded,
    time, valid_git_sha, verify_push,
};
use ::time::{OffsetDateTime, SignedDuration as Span, format_description::well_known::Rfc3339};
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    time::Duration,
};

#[cfg(test)]
#[path = "../../../tests/unit/ci/trusted_baseline/github.rs"]
mod tests;

const REPOSITORY: &str = "Edgar-ycy/ryframe";
const ROOT: &str = "https://api.github.com/repos/Edgar-ycy/ryframe/actions";
const MAIN: &str = "refs/heads/main";
const PER_PAGE: u64 = 100;
const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const JOBS: [Job; 5] = [
    Job::Python,
    Job::Rust,
    Job::Resource,
    Job::Integration,
    Job::Windows,
];

struct Context {
    workflow: Workflow,
    event: Value,
    repository_id: u64,
    head: String,
    run_id: u64,
    run_number: u64,
    attempt: u64,
}

fn number(value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == value)
        .ok_or_else(|| "GitHub 运行标识不是有效正整数".to_owned())
}

impl Context {
    fn load(
        workflow: Workflow,
        get: impl Fn(&str) -> Result<String, String>,
        read: impl FnOnce(&Path) -> Result<Value, String>,
    ) -> Result<Self, String> {
        if get("GITHUB_EVENT_NAME")? != "push"
            || get("GITHUB_ACTIONS")? != "true"
            || get("GITHUB_REF")? != MAIN
            || get("GITHUB_REPOSITORY")? != REPOSITORY
            || get("GITHUB_WORKFLOW_REF")? != format!("{REPOSITORY}/{}@{MAIN}", workflow.path())
        {
            return Err("仅允许从原仓库 main 的普通 push 取证".into());
        }
        let head = get("GITHUB_SHA")?;
        if !valid_git_sha(&head) || get("GITHUB_WORKFLOW_SHA")? != head {
            return Err("本次工作流与源码不同源".into());
        }
        let repository_id = number(&get("GITHUB_REPOSITORY_ID")?)?;
        let event = read(Path::new(&get("GITHUB_EVENT_PATH")?))?;
        if event["repository"]["full_name"] != REPOSITORY
            || event["repository"]["id"] != repository_id
            || event["ref"] != MAIN
            || event["after"] != head
            || ["created", "forced", "deleted"]
                .iter()
                .any(|name| event[*name].as_bool() != Some(false))
        {
            return Err("GitHub 事件不是本仓库的普通 main 推送".into());
        }
        Ok(Self {
            workflow,
            event,
            repository_id,
            head,
            run_id: number(&get("GITHUB_RUN_ID")?)?,
            run_number: number(&get("GITHUB_RUN_NUMBER")?)?,
            attempt: number(&get("GITHUB_RUN_ATTEMPT")?)?,
        })
    }

    fn push(&self, workflow_id: u64) -> Push<'_> {
        Push {
            event_name: "push",
            event: &self.event,
            repository: REPOSITORY,
            repository_id: self.repository_id,
            head: &self.head,
            workflow_id,
            run_id: self.run_id,
            run_number: self.run_number,
            attempt: self.attempt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Query {
    Workflow(Workflow),
    Run(u64),
    Runs {
        workflow: u64,
        start: OffsetDateTime,
        end: OffsetDateTime,
        page: u64,
    },
    Jobs {
        run: u64,
        attempt: u64,
    },
}

impl Query {
    fn url(self) -> Result<url::Url, String> {
        let endpoint = match self {
            Self::Workflow(Workflow::Ordinary) => "workflows/ci.yml".into(),
            Self::Workflow(Workflow::Extended) => "workflows/extended-ci.yml".into(),
            Self::Run(id) => format!("runs/{id}"),
            Self::Runs { workflow, .. } => format!("workflows/{workflow}/runs"),
            Self::Jobs { run, attempt } => format!("runs/{run}/attempts/{attempt}/jobs"),
        };
        let mut url =
            url::Url::parse(&format!("{ROOT}/{endpoint}")).map_err(|_| "GitHub 官方端点无效")?;
        match self {
            Self::Runs {
                start, end, page, ..
            } => {
                let stamp = |date: OffsetDateTime| {
                    date.to_utc()
                        .format(&Rfc3339)
                        .map_err(|_| "GitHub 时间窗无效")
                };
                let created = format!("{}..{}", stamp(start)?, stamp(end)?);
                url.query_pairs_mut()
                    .append_pair("branch", "main")
                    .append_pair("event", "push")
                    .append_pair("created", &created)
                    .append_pair("per_page", &PER_PAGE.to_string())
                    .append_pair("page", &page.to_string());
            }
            Self::Jobs { .. } => {
                url.query_pairs_mut()
                    .append_pair("per_page", &PER_PAGE.to_string());
            }
            _ => {}
        }
        Ok(url)
    }
}

trait Transport {
    async fn get(&self, query: Query) -> Result<Value, String>;
}

struct Github {
    client: Client,
    auth: HeaderValue,
}

impl Github {
    fn new(token: &str) -> Result<Self, String> {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("GitHub Actions 只读授权格式无效".into());
        }
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| "GitHub 授权格式无效")?;
        auth.set_sensitive(true);
        crate::http_session::install_crypto_provider().map_err(|_| "无法初始化 GitHub TLS")?;
        let client = Client::builder()
            .tls_backend_rustls()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .user_agent("RyFrame-xtask-ci")
            .build()
            .map_err(|_| "无法初始化 GitHub 只读客户端")?;
        Ok(Self { client, auth })
    }
}

impl Transport for Github {
    async fn get(&self, query: Query) -> Result<Value, String> {
        let mut response = self
            .client
            .get(query.url()?)
            .header(ACCEPT, "application/vnd.github+json")
            .header(AUTHORIZATION, self.auth.clone())
            .send()
            .await
            .map_err(|_| "GitHub Actions 读取失败")?;
        if response.status() != StatusCode::OK {
            return Err(format!(
                "GitHub Actions 读取失败 HTTP {}",
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "GitHub 响应未完成")? {
            if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
                return Err("GitHub 响应超出上限".into());
            }
            bytes.extend_from_slice(&chunk)
        }
        serde_json::from_slice(&bytes).map_err(|_| "GitHub Actions 响应不是有效 JSON".into())
    }
}

fn whole_second(record: &Value, key: &str) -> Result<OffsetDateTime, String> {
    let stamp = time(record, key)?;
    if stamp.nanosecond() != 0 {
        return Err("GitHub 时间窗精度不一致".into());
    }
    Ok(stamp)
}

fn run_url(run: &Value) -> Result<(), String> {
    if run["url"] != format!("{ROOT}/runs/{}", positive(run, "id")?) {
        return Err("GitHub 运行不属于固定仓库".into());
    }
    Ok(())
}

async fn window(
    api: &impl Transport,
    workflow: u64,
    start: OffsetDateTime,
    end: OffsetDateTime,
) -> Result<Vec<Value>, String> {
    let mut total = None;
    let mut runs = Vec::new();
    let mut seen = BTreeSet::new();
    for page in 1..=10 {
        let response = api
            .get(Query::Runs {
                workflow,
                start,
                end,
                page,
            })
            .await?;
        let count = response["total_count"]
            .as_u64()
            .ok_or("缺少 Actions 运行总数")?;
        if *total.get_or_insert(count) != count || count > 1000 {
            return Err("GitHub 筛选结果变动或超过可核验的分页范围".into());
        }
        let rows = response["workflow_runs"]
            .as_array()
            .ok_or("缺少 Actions 运行列表")?;
        if rows.len() as u64 != (count - runs.len() as u64).min(PER_PAGE) {
            return Err("GitHub Actions 历史分页有缺口".into());
        }
        for run in rows {
            run_url(run)?;
            if !seen.insert(positive(run, "id")?)
                || !(start..=end).contains(&whole_second(run, "created_at")?)
            {
                return Err("GitHub Actions 历史重复或不在查询窗口内".into());
            }
            runs.push(run.clone());
        }
        if runs.len() as u64 == count {
            return Ok(runs);
        }
    }
    Err("GitHub 分页无法结束".into())
}

fn stable_run(listed: &Value, direct: &Value) -> Result<(), String> {
    run_url(direct)?;
    for name in [
        "id",
        "workflow_id",
        "path",
        "name",
        "event",
        "head_sha",
        "head_branch",
        "run_number",
        "run_attempt",
        "created_at",
        "status",
        "conclusion",
    ] {
        if listed.get(name).is_none() || listed.get(name) != direct.get(name) {
            return Err(format!("Actions 运行字段 {name} 前后不一致"));
        }
    }
    for name in ["repository", "head_repository"] {
        if listed[name]["id"] != direct[name]["id"]
            || listed[name]["full_name"] != direct[name]["full_name"]
        {
            return Err("Actions 运行仓库身份漂移".into());
        }
    }
    if direct["status"] == "completed" && direct["updated_at"] != listed["updated_at"] {
        return Err("Actions 历史封口已变化".into());
    }
    Ok(())
}

async fn job_response(api: &impl Transport, run: &Value) -> Result<Value, String> {
    let id = positive(run, "id")?;
    let attempt = positive(run, "run_attempt")?;
    let response = api.get(Query::Jobs { run: id, attempt }).await?;
    for job in super::complete(&response, "jobs")? {
        if job["run_url"] != run["url"]
            || job["url"] != format!("{ROOT}/jobs/{}", positive(job, "id")?)
        {
            return Err("GitHub 作业链接与运行身份不符".into());
        }
    }
    stable_run(run, &api.get(Query::Run(id)).await?)?;
    Ok(response)
}

async fn capture(
    root: &Path,
    context: &Context,
    api: &impl Transport,
    environment: &[Environment<'_>],
) -> Result<Vec<Baseline>, String> {
    let kind = context.workflow;
    let workflow = api.get(Query::Workflow(kind)).await?;
    let id = positive(&workflow, "id")?;
    if workflow["path"] != kind.path()
        || workflow["name"] != kind.name()
        || workflow["state"] != "active"
        || workflow["url"] != format!("{ROOT}/workflows/{id}")
    {
        return Err("CI 运行定义与官方工作流身份不符".into());
    }
    let push = context.push(id);
    verify_push(root, &push)?;
    let current = api.get(Query::Run(context.run_id)).await?;
    let first = whole_second(&workflow, "created_at")?;
    let mut end = whole_second(&current, "created_at")?;
    if first > end || end > OffsetDateTime::now_utc() {
        return Err("当前运行早于 CI 工作流或晚于观测时间".into());
    }
    let mut accumulated = Vec::new();
    let mut jobs = BTreeMap::new();
    let mut remaining = kind.jobs().to_vec();
    // 窗口按 UTC 秒首尾闭合，连续向前扩展，直到各职责都有成功的实际步骤。
    // 当前窗口内的分页必须完整，即使第一页已经出现可用运行。
    let mut span = Span::days(1);
    loop {
        let start = end.checked_sub(span).unwrap_or(first).max(first);
        accumulated.extend(window(api, id, start, end).await?);
        let runs = json!({"total_count":accumulated.len(),"workflow_runs":accumulated});
        let listed = accumulated
            .iter()
            .find(|row| row["id"] == context.run_id)
            .ok_or("查询缺少当前 Actions 运行")?;
        stable_run(listed, &current)?;
        if accumulated
            .iter()
            .any(|row| row["id"] != context.run_id && row["status"] != "completed")
        {
            return Err("历史中有尚未封口的运行".into());
        }
        let empty = History {
            runs: &runs,
            jobs: &BTreeMap::new(),
            environments: environment,
        };
        for run in prior_runs(&push, &empty, kind)? {
            let run_id = positive(run, "id")?;
            if jobs.contains_key(&run_id) {
                continue;
            }
            let response = job_response(api, run).await?;
            let mut missing = Vec::new();
            for job in remaining {
                if succeeded(run, &response, job)?.is_none() {
                    missing.push(job)
                }
            }
            jobs.insert(run_id, response);
            remaining = missing;
            if remaining.is_empty() {
                stable_run(&current, &api.get(Query::Run(context.run_id)).await?)?;
                let history = History {
                    runs: &runs,
                    jobs: &jobs,
                    environments: environment,
                };
                return kind
                    .jobs()
                    .iter()
                    .copied()
                    .map(|job| resolve(root, &push, job, &history))
                    .collect();
            }
        }
        if start == first {
            return Err("缺少足够的已核验成功作业".into());
        }
        end = start - Span::seconds(1);
        span = span.saturating_mul(2);
    }
}

fn read_env(name: &str) -> Result<String, String> {
    env::var(name).map_err(|_| format!("缺少 GitHub Actions 标准字段 {name}"))
}

/// 取证失败时禁止用单次 push.before 缩小范围。成功后仍要独立判断作业适用性。
pub(crate) fn collect(
    root: &Path,
    environment: &[Environment<'_>],
) -> Result<Vec<Baseline>, String> {
    collect_for(root, environment, Workflow::Ordinary)
}
pub(super) fn collect_for(
    root: &Path,
    environment: &[Environment<'_>],
    workflow: Workflow,
) -> Result<Vec<Baseline>, String> {
    let context = Context::load(workflow, read_env, |path| {
        let raw = fs::read(path).map_err(|_| "无法读取 GitHub 事件文件")?;
        serde_json::from_slice(&raw).map_err(|_| "GitHub 事件格式错误".into())
    })?;
    // 仅在受信 main 事件内读取已解除导出的标准输入，Git/Cargo 不继承授权。
    if env::var_os("GITHUB_TOKEN").is_some() {
        return Err("取证凭据仍在子进程环境内".into());
    }
    let token = read_token(std::io::stdin().lock())?;
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err("取证需要独立同步控制器".into());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法建立 Actions 取证运行时")?;
    runtime.block_on(async {
        let api = Github::new(&token)?;
        tokio::time::timeout(
            Duration::from_secs(90),
            capture(root, &context, &api, environment),
        )
        .await
        .map_err(|_| "GitHub Actions 取证超时")?
    })
}

fn read_token(reader: impl std::io::Read) -> Result<String, String> {
    use std::io::Read;
    let mut raw = String::new();
    reader
        .take(8193)
        .read_to_string(&mut raw)
        .map_err(|_| "读取只读授权失败")?;
    if raw.len() > 8192 {
        return Err("只读授权超长".into());
    }
    let token = raw.strip_suffix('\n').unwrap_or(&raw);
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("GitHub Actions 只读授权格式无效".into());
    }
    Ok(token.to_owned())
}
