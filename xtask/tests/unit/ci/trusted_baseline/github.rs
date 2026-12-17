use super::super::{
    INPUTS, Impact, PLAN, REQUIRED, SECURITY, WORKFLOW, extended as extended_history, git,
};
use super::*;
use crate::Result;
use ::time::macros::datetime;
use std::cell::Cell;
use tempfile::TempDir;

struct Offline<F>(F);

impl<F: Fn(Query) -> std::result::Result<Value, String>> Transport for Offline<F> {
    async fn get(&self, query: Query) -> std::result::Result<Value, String> {
        (self.0)(query)
    }
}

const START: OffsetDateTime = datetime!(2026-01-01 00:00 UTC);
const END: OffsetDateTime = datetime!(2026-01-01 00:05 UTC);

#[test]
fn github_baseline_routes_only_to_official_read_endpoints() -> Result<()> {
    for (query, path) in [
        (Query::Workflow(Workflow::Ordinary), "workflows/ci.yml"),
        (
            Query::Workflow(Workflow::Extended),
            "workflows/extended-ci.yml",
        ),
        (Query::Run(11), "runs/11"),
        (
            Query::Runs {
                workflow: 10,
                start: START,
                end: END,
                page: 2,
            },
            "workflows/10/runs",
        ),
        (
            Query::Jobs {
                run: 11,
                attempt: 3,
            },
            "runs/11/attempts/3/jobs",
        ),
    ] {
        let url = query.url()?;
        assert_eq!(url.origin().ascii_serialization(), "https://api.github.com");
        assert_eq!(
            url.path(),
            format!("/repos/Edgar-ycy/ryframe/actions/{path}")
        );
        assert!(url.username().is_empty() && url.password().is_none() && url.fragment().is_none());
        let params = url.query_pairs().into_owned().collect::<BTreeMap<_, _>>();
        if matches!(query, Query::Runs { .. }) {
            assert_eq!(params["branch"], "main");
            assert_eq!(params["event"], "push");
            assert_eq!(
                params["created"],
                "2026-01-01T00:00:00Z..2026-01-01T00:05:00Z"
            );
            assert_eq!(params["per_page"], "100");
            assert_eq!(params["page"], "2");
        }
    }
    Ok(())
}

#[test]
fn github_baseline_never_reads_pr_events_or_credentials() {
    for (event, reference) in [
        ("pull_request", MAIN),
        ("pull_request_target", MAIN),
        ("workflow_dispatch", MAIN),
        ("push", "refs/tags/v1.0.0"),
        ("push", "refs/heads/topic"),
    ] {
        let result = Context::load(
            Workflow::Ordinary,
            |key| {
                Ok(match key {
                    "GITHUB_EVENT_NAME" => event,
                    "GITHUB_ACTIONS" => "true",
                    "GITHUB_REF" => reference,
                    _ => panic!("不应读取 {key}"),
                }
                .to_owned())
            },
            |_| panic!("不应打开事件文件"),
        );
        assert!(result.is_err());
    }
}

#[tokio::test]
async fn github_baseline_rejects_missing_duplicate_and_changed_pages() -> Result<()> {
    let page = |first: u64, last: u64| {
        (first..=last).map(|id|
        json!({"id":id,"url":format!("{ROOT}/runs/{id}"),"created_at":"2026-01-01T00:01:00Z"})
    ).collect::<Vec<_>>()
    };
    for (count, last, ok) in [
        (101, page(101, 101), true),
        (101, vec![], false),
        (101, page(1, 1), false),
        (102, page(101, 102), false),
        (
            101,
            vec![
                json!({"id":101,"url":format!("{ROOT}/runs/101"),"created_at":"2026-01-01T01:00:00Z"}),
            ],
            false,
        ),
    ] {
        let requests = Cell::new(0);
        let api = Offline(|query| {
            requests.set(requests.get() + 1);
            match query {
                Query::Runs { page: 1, .. } => {
                    Ok(json!({"total_count":101,"workflow_runs":page(1,100)}))
                }
                Query::Runs { page: 2, .. } => {
                    Ok(json!({"total_count":count,"workflow_runs":last}))
                }
                _ => panic!("不应请求 {query:?}"),
            }
        });
        let result = window(&api, 44, START, END).await;
        assert_eq!(requests.get(), 2);
        assert_eq!(result.is_ok(), ok);
        if ok {
            assert_eq!(result?.len(), 101)
        }
    }
    Ok(())
}

fn stamp(run: u64, second: u64) -> String {
    format!("2026-01-01T00:{run:02}:{second:02}Z")
}

fn run(id: u64, sha: &str, conclusion: Value) -> Value {
    let repo = json!({"full_name":REPOSITORY,"id":123});
    let status = if conclusion.is_null() {
        "in_progress"
    } else {
        "completed"
    };
    json!({"id":id,"run_number":id,"run_attempt":1,"workflow_id":44,"name":"CI","path":WORKFLOW,
        "url":format!("{ROOT}/runs/{id}"),"head_branch":"main","head_sha":sha,"event":"push",
        "created_at":stamp(id,0),"updated_at":stamp(id,55),"status":status,"conclusion":conclusion,
        "repository":repo,"head_repository":repo})
}

fn jobs(run: &Value) -> Value {
    let id = run["id"].as_u64().unwrap();
    let task = |index: u64, name: &str, runner: &str, required: &[&str]| {
        let steps=required.iter().enumerate().map(|(i,name)|
            json!({"name":name,"number":i+1,"status":"completed","conclusion":"success","started_at":stamp(id,3),"completed_at":stamp(id,4)})
        ).collect::<Vec<_>>();
        let job = id * 100 + index;
        json!({"id":job,"url":format!("{ROOT}/jobs/{job}"),"name":name,"workflow_name":run["name"],"head_branch":"main",
            "run_url":run["url"],"run_id":id,"run_attempt":1,"head_sha":run["head_sha"],"labels":[runner],
            "status":"completed","conclusion":"success","started_at":stamp(id,2),"completed_at":stamp(id,50),"steps":steps})
    };
    if run["name"] == Workflow::Extended.name() {
        let mut values = extended_history::JOBS
            .into_iter()
            .enumerate()
            .map(|(i, job)| task(i as u64, job.name(), job.runner(), job.steps()))
            .collect::<Vec<_>>();
        values.push(task(
            6,
            "Extended Plan",
            "ubuntu-24.04",
            extended_history::PLAN_STEPS,
        ));
        values.push(task(
            7,
            "Extended Required",
            "ubuntu-24.04",
            extended_history::REQUIRED_STEPS,
        ));
        return json!({"total_count":values.len(),"jobs":values});
    }
    let mut values = JOBS
        .iter()
        .enumerate()
        .map(|(i, job)| task(i as u64, job.name(), job.runner(), job.steps()))
        .collect::<Vec<_>>();
    values.push(task(
        6,
        PLAN,
        "ubuntu-24.04",
        &[
            "Run actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
            "安装 Rust 工具链",
            "构建计划工具",
            "计算动态门禁计划",
            "检查后端 Rust 字节比例下限",
            "选择快速预检匹配的前端提交",
            "检出快速预检使用的前端源码",
            "安装 Rust 格式化工具链",
            "校验 GitHub Actions 工作流",
            "执行仓库快速预检",
        ],
    ));
    values.push(task(
        7,
        REQUIRED,
        "ubuntu-24.04",
        &[
            "检出汇总规则",
            "安装 Rust 工具链",
            "构建汇总工具",
            "汇总必须门禁",
        ],
    ));
    values.push(task(
        8,
        SECURITY,
        "ubuntu-24.04",
        &[
            "Run actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09",
            "Install Rust toolchain",
            "Install cargo-audit",
            "Install cargo-deny",
            "校验供应链来源",
            "校验部署来源",
            "构建生产镜像",
            "校验生产镜像内容",
        ],
    ));
    json!({"total_count":values.len(),"jobs":values})
}

const PRODUCT: &str = "crates/ryframe-api/src/lib.rs";

#[derive(Clone, Copy)]
enum CancelledChange {
    Rename,
    Test,
    Product,
}

struct Checkout {
    temp: TempDir,
    context: Context,
    runs: Vec<Value>,
}

impl Checkout {
    fn new() -> Result<Self> {
        Self::fixture(Workflow::Ordinary, CancelledChange::Rename)
    }
    fn fixture(kind: Workflow, change: CancelledChange) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        git(root, &["init", "-q", "--object-format=sha1"])?;
        let commit = |message: &str| -> Result<String> {
            git(root, &["add", "-f", "-A", "--", "."])?;
            git(
                root,
                &[
                    "-c",
                    "user.name=CI Test",
                    "-c",
                    "user.email=ci@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-qm",
                    message,
                ],
            )?;
            Ok(git(root, &["rev-parse", "HEAD"])?.trim().into())
        };
        for path in INPUTS
            .into_iter()
            .filter(|path| *path != "xtask/src/ci")
            .chain([
                Workflow::Extended.path(),
                "xtask/src/ci/required.rs",
                "README.md",
                "src/old.rs",
                PRODUCT,
                "xtask/tests/internal/doctor.rs",
            ])
        {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, format!("Test {path}\n"))?;
        }
        let a = commit("A")?;
        let leaf = root.join("xtask/tests/internal/doctor.rs");
        match change {
            CancelledChange::Rename => {
                fs::rename(root.join("src/old.rs"), root.join("src/new.rs"))?
            }
            CancelledChange::Test => fs::write(&leaf, "B")?,
            CancelledChange::Product => fs::write(root.join(PRODUCT), "pub fn changed() {}\n")?,
        }
        let b = commit("B")?;
        if kind == Workflow::Extended && !matches!(change, CancelledChange::Product) {
            fs::write(&leaf, "C")?;
        } else {
            fs::write(root.join("README.md"), "New prose\n")?;
        }
        let c = commit("C")?;
        let event = json!({"ref":MAIN,"before":b,"after":c,"created":false,"forced":false,"deleted":false,
            "repository":{"full_name":REPOSITORY,"id":123}});
        let reference = format!("{REPOSITORY}/{}@{MAIN}", kind.path());
        let context = Context::load(
            kind,
            |key| {
                Ok(match key {
                    "GITHUB_ACTIONS" => "true",
                    "GITHUB_REPOSITORY" => REPOSITORY,
                    "GITHUB_REPOSITORY_ID" => "123",
                    "GITHUB_EVENT_NAME" => "push",
                    "GITHUB_REF" => MAIN,
                    "GITHUB_WORKFLOW_REF" => &reference,
                    "GITHUB_SHA" | "GITHUB_WORKFLOW_SHA" => &c,
                    "GITHUB_RUN_NUMBER" | "GITHUB_RUN_ID" => "3",
                    "GITHUB_RUN_ATTEMPT" => "1",
                    "GITHUB_EVENT_PATH" => "event.json",
                    _ => panic!("未预期的字段 {key}"),
                }
                .to_owned())
            },
            |_| Ok(event),
        )?;
        let mut case = Self {
            temp,
            context,
            runs: vec![
                run(3, &c, Value::Null),
                run(2, &b, json!("cancelled")),
                run(1, &a, json!("success")),
            ],
        };
        for row in &mut case.runs {
            row["name"] = json!(kind.name());
            row["path"] = json!(kind.path());
        }
        Ok(case)
    }

    fn response(&self, query: Query) -> Value {
        match query {
            Query::Workflow(kind) => {
                json!({"id":44,"name":kind.name(),"path":kind.path(),"state":"active",
                "url":format!("{ROOT}/workflows/44"),"created_at":"2026-01-01T00:00:00Z"})
            }
            Query::Run(id) => self.runs.iter().find(|r| r["id"] == id).unwrap().clone(),
            Query::Runs {
                workflow: 44,
                start,
                page: 1,
                ..
            } if start == START => json!({"total_count":self.runs.len(),"workflow_runs":self.runs}),
            Query::Jobs {
                run: id,
                attempt: 1,
            } => jobs(&self.response(Query::Run(id))),
            _ => panic!("未预期的取证请求 {query:?}"),
        }
    }
}

#[tokio::test]
async fn github_baseline_reads_cancelled_ancestor_range_and_preserves_missing_environment()
-> Result<()> {
    let case = Checkout::new()?;
    let api = Offline(|query| Ok(case.response(query)));
    let proofs = capture(case.temp.path(), &case.context, &api, &[]).await?;
    assert_eq!(proofs.len(), JOBS.len());
    for proof in proofs {
        assert_eq!(proof.run_id, 1);
        assert_eq!(
            proof.paths(),
            BTreeSet::from(["README.md", "src/old.rs", "src/new.rs"])
        );
        assert!(matches!(proof.impact, Impact::MustRun(_)));
    }
    Ok(())
}

#[tokio::test]
async fn github_baseline_rejects_unsealed_or_changed_attempt_and_spoofed_job() -> Result<()> {
    let case = Checkout::new()?;
    for (target, pointer, replacement) in [
        (
            Query::Workflow(Workflow::Ordinary),
            "/state",
            json!("disabled_manually"),
        ),
        (Query::Run(3), "/workflow_id", json!(45)),
        (Query::Run(1), "/run_attempt", json!(2)),
        (Query::Run(1), "/updated_at", json!(stamp(3, 12))),
        (
            Query::Jobs { run: 1, attempt: 1 },
            "/jobs/0/run_url",
            json!("https://example.invalid"),
        ),
        (
            Query::Jobs { run: 1, attempt: 1 },
            "/jobs/1/steps/0/conclusion",
            json!("skipped"),
        ),
        (
            Query::Jobs { run: 1, attempt: 1 },
            "/jobs/2/head_sha",
            json!("0".repeat(40)),
        ),
    ] {
        let api = Offline(|query| {
            let mut value = case.response(query);
            if query == target {
                *value.pointer_mut(pointer).unwrap() = replacement.clone()
            }
            Ok(value)
        });
        assert!(
            capture(case.temp.path(), &case.context, &api, &[])
                .await
                .is_err(),
            "{pointer}"
        );
    }
    let api = Offline(|query| {
        let mut value = case.response(query);
        if matches!(query, Query::Runs { .. }) {
            value["workflow_runs"][1]["status"] = json!("in_progress");
            value["workflow_runs"][1]["conclusion"] = Value::Null;
        }
        Ok(value)
    });
    assert!(
        capture(case.temp.path(), &case.context, &api, &[])
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn github_baseline_authorization_is_single_line_bounded_and_not_echoed() -> Result<()> {
    assert_eq!(read_token("example\n".as_bytes())?, "example");
    for bad in [
        "\n".to_owned(),
        "example\nextra".into(),
        "example\0".into(),
        "example".repeat(1300),
    ] {
        assert!(!read_token(bad.as_bytes()).unwrap_err().contains("example"));
    }
    Ok(())
}

#[tokio::test]
async fn extended_docs_push_includes_cancelled_product_changes() -> Result<()> {
    let case = Checkout::fixture(Workflow::Extended, CancelledChange::Product)?;
    let root = case.temp.path();
    let before = case.context.event["before"].as_str().unwrap();
    let head = &case.context.head;
    assert_eq!(
        git(root, &["diff", "--name-only", before, head])?.trim(),
        "README.md"
    );
    let api = Offline(|query| Ok(case.response(query)));
    let proofs = capture(root, &case.context, &api, &[]).await?;
    let scope = extended_history::ExtendedScope::evaluate(root, before, head, &proofs)?;
    assert_ne!(scope.digest, "full");
    for proof in proofs {
        assert_eq!(proof.run_id, 1);
        assert_eq!(proof.paths(), BTreeSet::from([PRODUCT, "README.md"]));
        assert!(matches!(proof.impact, Impact::MustRun(_)));
    }
    assert_eq!(crate::ci::extended::selection(scope.isolated), (true, true));
    Ok(())
}

#[tokio::test]
async fn extended_baseline_tracks_both_matrices_and_cancelled_changes() -> Result<()> {
    for change in [CancelledChange::Rename, CancelledChange::Test] {
        let case = Checkout::fixture(Workflow::Extended, change)?;
        let api = Offline(|query| Ok(case.response(query)));
        let root = case.temp.path();
        let proofs = capture(root, &case.context, &api, &[]).await?;
        let before = case.context.event["before"].as_str().unwrap();
        let scope =
            extended_history::ExtendedScope::evaluate(root, before, &case.context.head, &proofs)?;
        assert_eq!(scope.isolated, matches!(change, CancelledChange::Test));
        assert_ne!(scope.digest, "full");
        assert!(
            proofs
                .iter()
                .all(|proof| proof.run_id == 1 && matches!(proof.impact, Impact::MustRun(_)))
        );
        assert!(
            extended_history::ExtendedScope::evaluate(
                root,
                before,
                &case.context.head,
                &proofs[..2]
            )
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn extended_baseline_rejects_cross_workflow_attempt_and_missing_steps() -> Result<()> {
    let case = Checkout::fixture(Workflow::Extended, CancelledChange::Test)?;
    let tasks = Query::Jobs { run: 1, attempt: 1 };
    for (query, pointer, value) in [
        (
            Query::Workflow(Workflow::Extended),
            "/path",
            json!(WORKFLOW),
        ),
        (tasks, "/jobs/0/run_attempt", json!(2)),
        (tasks, "/jobs/0/steps/4/conclusion", json!("failure")),
        (tasks, "/jobs/1/steps", json!([])),
        (tasks, "/jobs/1/steps/0/name", json!("not initialized")),
        (tasks, "/jobs/2/steps/0/conclusion", json!("skipped")),
        (tasks, "/jobs/1/workflow_name", json!("CI")),
        (tasks, "/jobs/2/conclusion", json!("skipped")),
        (tasks, "/jobs/2/head_sha", json!("d".repeat(40))),
        (tasks, "/jobs/4/steps/3/conclusion", json!("cancelled")),
    ] {
        let api = Offline(|requested| {
            let mut response = case.response(requested);
            if requested == query {
                *response.pointer_mut(pointer).unwrap() = value.clone();
            }
            Ok(response)
        });
        assert!(
            capture(case.temp.path(), &case.context, &api, &[])
                .await
                .is_err(),
            "{pointer}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn extended_baseline_cgroup_uses_older_success_when_latest_skipped() -> Result<()> {
    let mut case = Checkout::fixture(Workflow::Extended, CancelledChange::Test)?;
    case.runs[1]["conclusion"] = json!("success");
    let api = Offline(|query| {
        let mut response = case.response(query);
        if matches!(query, Query::Jobs { run: 2, .. }) {
            response["jobs"][0]["conclusion"] = json!("skipped");
            response["jobs"][0]["steps"] = json!([]);
        }
        Ok(response)
    });
    let proofs = capture(case.temp.path(), &case.context, &api, &[]).await?;
    assert_eq!(
        proofs.iter().map(|proof| proof.run_id).collect::<Vec<_>>(),
        [1, 2, 2]
    );
    Ok(())
}
