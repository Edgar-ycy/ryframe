use super::*;
use crate::Result;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

const REPO: &str = "owner/backend";
const DIGEST: &str = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef";
const LEAF: &str = "xtask/tests/internal/doctor.rs";
const UNKNOWN: &str = "unclassified/input.data";
const MOVED: &str = "unclassified/other.data";
const JOBS: [Job; 5] = [
    Job::Python,
    Job::Rust,
    Job::Resource,
    Job::Integration,
    Job::Windows,
];

fn commit(root: &Path, name: &str) -> Result<String> {
    command_output_quiet(root, "git", &["add", "-f", "-A", "--", "."])?;
    command_output_quiet(
        root,
        "git",
        &[
            "-c",
            "user.name=CI Test",
            "-c",
            "user.email=ci@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-qm",
            name,
        ],
    )?;
    Ok(command_output_quiet(root, "git", &["rev-parse", "HEAD"])?
        .trim()
        .into())
}

fn stamp(n: u64, second: u64) -> String {
    format!("2026-01-01T00:{n:02}:{second:02}Z")
}

fn repository_json() -> Value {
    json!({"id":9,"full_name":REPO})
}

fn run(n: u64, sha: &str, conclusion: Value) -> Value {
    let status = if conclusion.is_null() {
        "in_progress"
    } else {
        "completed"
    };
    json!({"name":"CI","workflow_id":44,"path":".github/workflows/ci.yml",
        "event":"push","head_branch":"main","head_sha":sha,"id":100+n,
        "run_number":n,"run_attempt":1,"status":status,"conclusion":conclusion,
        "repository":repository_json(),"head_repository":repository_json(),
        "created_at":stamp(n,1),"updated_at":stamp(n,58)})
}

fn job_id(n: u64, job: Job) -> u64 {
    100 * n + JOBS.iter().position(|value| *value == job).unwrap() as u64 + 1
}

fn jobs(n: u64, sha: &str) -> Value {
    let item = |id: u64, name: &str, label: &str, steps: &[&str]| {
        let steps = steps
            .iter()
            .enumerate()
            .map(|(index, name)| {
                json!({
                    "name":name,"number":index+1,"status":"completed","conclusion":"success",
                    "started_at":stamp(n,8),"completed_at":stamp(n,9)
                })
            })
            .collect::<Vec<_>>();
        json!({"id":id,"name":name,"run_id":100+n,"run_attempt":1,"workflow_name":"CI",
            "head_sha":sha,"head_branch":"main","labels":[label],"status":"completed",
            "started_at":stamp(n,4),"completed_at":stamp(n,55),"conclusion":"success","steps":steps})
    };
    let mut list = JOBS
        .iter()
        .map(|job| item(job_id(n, *job), job.name(), job.runner(), job.steps()))
        .collect::<Vec<_>>();
    list.push(item(
        n * 100 + 6,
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
    list.push(item(
        n * 100 + 7,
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
    list.push(item(
        n * 100 + 8,
        REQUIRED,
        "ubuntu-24.04",
        &[
            "检出汇总规则",
            "安装 Rust 工具链",
            "构建汇总工具",
            "汇总必须门禁",
        ],
    ));
    json!({"total_count":list.len(),"jobs":list})
}

struct Fixture {
    temp: TempDir,
    a: String,
    b: String,
    head: String,
    event: Value,
    runs: Value,
    jobs: BTreeMap<u64, Value>,
}

impl Fixture {
    fn new(change: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<Self> {
        Self::with_final(change, |root| {
            fs::write(root.join("README.md"), "Updated description.\n")
        })
    }
    fn with_final(
        change: impl FnOnce(&Path) -> std::io::Result<()>,
        last: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        command_output_quiet(root, "git", &["init", "-q", "--object-format=sha1"])?;
        for path in INPUTS.into_iter().filter(|p| *p != "xtask/src/ci").chain([
            "xtask/src/ci/task_plan.rs",
            LEAF,
            UNKNOWN,
            "README.md",
        ]) {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, format!("Initial data for {path}.\n"))?;
        }
        let a = commit(root, "A")?;
        change(root)?;
        let b = commit(root, "B")?;
        last(root)?;
        let head = commit(root, "C")?;
        let event = json!({"repository":repository_json(),"ref":"refs/heads/main","before":b,"after":head,
            "forced":false,"deleted":false,"created":false});
        let runs = json!({"total_count":3,"workflow_runs":[run(3,&head,Value::Null),
            run(1,&a,json!("success")),run(2,&b,json!("cancelled"))]});
        let jobs = BTreeMap::from([(101, jobs(1, &a))]);
        Ok(Self {
            temp,
            a,
            b,
            head,
            event,
            runs,
            jobs,
        })
    }

    fn docs() -> Result<Self> {
        Self::new(|root| fs::write(root.join("README.md"), "Second description.\n"))
    }

    fn push(&self) -> Push<'_> {
        Push {
            event_name: "push",
            event: &self.event,
            repository: REPO,
            repository_id: 9,
            head: &self.head,
            workflow_id: 44,
            run_id: 103,
            run_number: 3,
            attempt: 1,
        }
    }

    fn fingerprints(&self, job: Job) -> [Environment<'_>; 3] {
        [
            Environment {
                job,
                run_id: 101,
                attempt: 1,
                job_id: Some(job_id(1, job)),
                head: &self.a,
                sha256: DIGEST,
            },
            Environment {
                job,
                run_id: 102,
                attempt: 1,
                job_id: Some(job_id(2, job)),
                head: &self.b,
                sha256: DIGEST,
            },
            Environment {
                job,
                run_id: 103,
                attempt: 1,
                job_id: None,
                head: &self.head,
                sha256: DIGEST,
            },
        ]
    }

    fn inspect(&self, job: Job, env: &[Environment<'_>]) -> std::result::Result<Baseline, String> {
        resolve(
            self.temp.path(),
            &self.push(),
            job,
            &History {
                runs: &self.runs,
                jobs: &self.jobs,
                environments: env,
            },
        )
    }

    fn scope(&self) -> std::result::Result<Scope, String> {
        let proofs = JOBS
            .into_iter()
            .map(|job| self.inspect(job, &[]))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert!(
            proofs
                .iter()
                .all(|proof| matches!(proof.impact, Impact::MustRun(_)))
        );
        scope::evaluate(self.temp.path(), &self.b, &self.head, &proofs)
    }

    fn resolve(&self, job: Job) -> std::result::Result<Baseline, String> {
        self.inspect(job, &self.fingerprints(job))
    }
}

#[test]
fn trusted_baseline_cancelled_change_is_visible_to_every_job() -> Result<()> {
    let case = Fixture::new(|root| fs::write(root.join(LEAF), "#[test]\nfn changed() {}\n"))?;
    assert_eq!(case.scope()?.kind, scope::Kind::All);
    assert!(documentation::prose_only(
        case.temp.path(),
        &case.b,
        &case.head
    )?);
    for job in JOBS {
        let proof = case.resolve(job)?;
        assert_eq!(proof.job, job);
        assert_eq!(proof.run_id, 101);
        assert_eq!(proof.attempt, 1);
        assert_eq!(proof.job_id, job_id(1, job));
        assert_eq!(proof.base, case.a);
        assert_eq!(proof.head, case.head);
        assert_eq!(proof.paths(), BTreeSet::from(["README.md", LEAF]));
        assert!(matches!(proof.impact, Impact::MustRun(_)));
    }
    Ok(())
}

#[test]
fn trusted_baseline_preserves_independent_test_dependencies() -> Result<()> {
    let case = Fixture::with_final(
        |root| fs::write(root.join(LEAF), "first\n"),
        |root| fs::write(root.join(LEAF), "second\n"),
    )?;
    assert_eq!(case.scope()?.kind, scope::Kind::Tests);
    for job in [Job::Rust, Job::Python, Job::Windows] {
        assert!(matches!(case.resolve(job)?.impact, Impact::MustRun(_)));
    }
    for job in [Job::Integration, Job::Resource] {
        assert_eq!(case.resolve(job)?.impact, Impact::IndependentTests);
    }
    Ok(())
}

#[test]
fn trusted_baseline_selects_latest_executed_job_and_ignores_skips() -> Result<()> {
    let mut case = Fixture::docs()?;
    case.runs["workflow_runs"][2] = run(2, &case.b, json!("success"));
    assert!(case.resolve(Job::Rust).is_err());
    let mut response = jobs(2, &case.b);
    response["jobs"][1]["conclusion"] = json!("skipped");
    response["jobs"][1]["steps"] = json!([]);
    case.jobs.insert(102, response);
    let scope = case.scope()?;
    let proofs = JOBS
        .into_iter()
        .map(|job| case.inspect(job, &[]))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(
        scope::additional_migration_bases(Some(&case.b), &proofs),
        BTreeSet::from([case.a.as_str()])
    );
    assert_eq!(scope.base, case.a);
    assert_eq!(scope.kind, scope::Kind::Docs);
    for job in JOBS {
        let proof = case.resolve(job)?;
        assert_eq!(proof.run_id, if job == Job::Rust { 101 } else { 102 });
        assert_eq!(proof.impact, Impact::ProseOnly);
        assert_eq!(proof.environment_sha256.as_deref(), Some(DIGEST));
    }
    case.event["before"] = json!(case.a);
    assert!(case.resolve(Job::Integration).is_err());
    Ok(())
}

#[test]
fn trusted_baseline_returns_git_range_without_inventing_environment_evidence() -> Result<()> {
    let case = Fixture::docs()?;
    let proof = case.inspect(Job::Rust, &[])?;
    assert_eq!(proof.paths(), BTreeSet::from(["README.md"]));
    assert_eq!(proof.environment_sha256, None);
    assert!(matches!(proof.impact, Impact::MustRun(_)));
    for mode in 0..7 {
        let mut env = case.fingerprints(Job::Rust);
        match mode {
            0 => env[0].attempt = 2,
            1 => env[0].job_id = Some(job_id(1, Job::Windows)),
            2 => env[0].sha256 = "bad",
            3 => env[0].head = &case.b,
            4 => env[1].run_id = 101,
            5 => env[2].job = Job::Python,
            _ => env[2].sha256 = "abababababababababababababababababababababababababababababababab",
        }
        assert!(matches!(
            case.inspect(Job::Rust, &env)?.impact,
            Impact::MustRun(_)
        ));
    }
    Ok(())
}

#[test]
fn trusted_baseline_keeps_renames_deletions_unknowns_and_planner_changes() -> Result<()> {
    let rename = Fixture::new(|root| fs::rename(root.join(UNKNOWN), root.join(MOVED)))?;
    let proof = rename.resolve(Job::Integration)?;
    assert_eq!(proof.paths(), BTreeSet::from(["README.md", UNKNOWN, MOVED]));
    assert!(
        proof
            .changes
            .iter()
            .any(|c| c.status == ChangeStatus::Renamed && c.old_path.as_deref() == Some(UNKNOWN))
    );
    assert!(matches!(proof.impact, Impact::MustRun(_)));
    let delete = Fixture::new(|root| fs::remove_file(root.join(UNKNOWN)))?;
    let proof = delete.resolve(Job::Resource)?;
    assert!(
        proof
            .changes
            .iter()
            .any(|c| c.status == ChangeStatus::Deleted && c.path == UNKNOWN)
    );
    assert!(matches!(proof.impact, Impact::MustRun(_)));
    for path in [
        UNKNOWN,
        WORKFLOW,
        "xtask/src/ci/task_plan.rs",
        "rust-toolchain.toml",
        "Cargo.lock",
    ] {
        let case = Fixture::new(|root| fs::write(root.join(path), "updated\n"))?;
        let proof = case.resolve(Job::Windows)?;
        assert!(matches!(proof.impact, Impact::MustRun(_)));
        assert_eq!(
            proof.inputs_sha256 == inputs(case.temp.path(), &case.head)?,
            path == UNKNOWN
        );
    }
    Ok(())
}

#[test]
fn trusted_baseline_rejects_wrong_run_identity_history_and_current_event() -> Result<()> {
    let mut case = Fixture::docs()?;
    let valid = case.runs.clone();
    for (pointer, value) in [
        ("/total_count", json!(4)),
        ("/workflow_runs/0/id", json!(110)),
        ("/workflow_runs/0/run_attempt", json!(2)),
        ("/workflow_runs/0/head_sha", json!(case.a)),
        ("/workflow_runs/1/head_repository/id", json!(88)),
        (
            "/workflow_runs/1/repository/full_name",
            json!("other/backend"),
        ),
        ("/workflow_runs/1/workflow_id", json!(99)),
        (
            "/workflow_runs/1/path",
            json!(".github/workflows/release.yml"),
        ),
        ("/workflow_runs/1/event", json!("pull_request")),
        ("/workflow_runs/1/head_branch", json!("other")),
        ("/workflow_runs/1/head_sha", json!(case.head)),
        ("/workflow_runs/1/run_attempt", json!(2)),
        ("/workflow_runs/1/id", json!(103)),
        ("/workflow_runs/1/run_number", json!(3)),
        ("/workflow_runs/1/conclusion", json!("failure")),
        ("/workflow_runs/1/updated_at", json!(stamp(3, 8))),
        ("/workflow_runs/2/id", json!(101)),
        ("/workflow_runs/2/status", Value::Null),
    ] {
        case.runs = valid.clone();
        *case.runs.pointer_mut(pointer).unwrap() = value;
        assert!(case.resolve(Job::Rust).is_err(), "{pointer}");
    }
    case.runs = valid;
    let valid = case.event.clone();
    for (key, value) in [
        ("forced", json!(true)),
        ("ref", json!("refs/pull/1/merge")),
        ("after", json!(case.a)),
        ("before", json!("0".repeat(40))),
    ] {
        case.event = valid.clone();
        case.event[key] = value;
        assert!(case.resolve(Job::Rust).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn trusted_baseline_rejects_missing_duplicate_stale_or_unsuccessful_steps() -> Result<()> {
    let mut case = Fixture::docs()?;
    let valid = case.jobs[&101].clone();
    for (pointer, value) in [
        ("/total_count", json!(9)),
        ("/jobs/1/id", json!(101)),
        ("/jobs/1/name", json!("Windows Smoke")),
        ("/jobs/1/run_attempt", json!(2)),
        ("/jobs/1/run_id", json!(102)),
        ("/jobs/1/head_sha", json!(case.b)),
        ("/jobs/1/labels", json!(["windows-latest"])),
        ("/jobs/1/conclusion", json!("cancelled")),
        ("/jobs/1/status", json!("in_progress")),
        ("/jobs/1/steps", json!([])),
        ("/jobs/1/steps/9/conclusion", json!("skipped")),
        ("/jobs/1/steps/9/status", json!("in_progress")),
        ("/jobs/1/steps/9/name", json!("输出 sccache 命中统计")),
        ("/jobs/1/steps/9/number", json!(9)),
        ("/jobs/1/steps/9/completed_at", json!(stamp(2, 9))),
        ("/jobs/7/steps/1/conclusion", json!("failure")),
        ("/jobs/7/steps/0/name", json!("未检出")),
        ("/jobs/7/steps/3/conclusion", json!("skipped")),
        ("/jobs/6/steps/0/name", json!("Run actions/checkout@main")),
        ("/jobs/6/steps/2/conclusion", json!("cancelled")),
        ("/jobs/6/steps/5/conclusion", json!("failure")),
        ("/jobs/6/steps/6/conclusion", json!("skipped")),
        ("/jobs/5/steps/1/conclusion", json!("skipped")),
        ("/jobs/5/steps/9/conclusion", json!("cancelled")),
        ("/jobs/5/steps/0/conclusion", json!("skipped")),
        ("/jobs/5/steps/7/conclusion", json!("skipped")),
    ] {
        let mut actual = valid.clone();
        *actual.pointer_mut(pointer).unwrap() = value;
        case.jobs.insert(101, actual);
        assert!(
            succeeded(&case.runs["workflow_runs"][1], &case.jobs[&101], Job::Rust).is_err(),
            "{pointer}"
        );
    }
    let run = &case.runs["workflow_runs"][1];
    let mut no_image = valid.clone();
    for i in [6, 7] {
        no_image["jobs"][6]["steps"][i]["conclusion"] = json!("skipped");
    }
    assert!(succeeded(run, &no_image, Job::Rust)?.is_some());
    no_image["jobs"][6]["steps"].as_array_mut().unwrap().pop();
    assert!(succeeded(run, &no_image, Job::Rust).is_err());
    for job in [Job::Resource, Job::Integration] {
        let mut missing = valid.clone();
        let row = missing["jobs"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["name"] == job.name())
            .unwrap();
        let init = row["steps"].as_array_mut().unwrap().remove(0);
        assert_eq!(init["name"], "Initialize containers");
        assert!(succeeded(run, &missing, job).is_err());
    }
    let mut actual = valid;
    let mut step = actual["jobs"][1]["steps"][9].clone();
    step["number"] = json!(11);
    actual["jobs"][1]["steps"]
        .as_array_mut()
        .unwrap()
        .push(step);
    case.jobs.insert(101, actual);
    assert!(case.resolve(Job::Rust).is_err());
    Ok(())
}

#[test]
fn trusted_baseline_uses_current_workflow_job_ids_and_assertions() {
    let workflow = include_str!("../../../../.github/workflows/ci.yml").replace("\r\n", "\n");
    for job in JOBS {
        let section = workflow
            .split_once(&format!("\n  {}:\n", job.id()))
            .unwrap()
            .1;
        let body = section
            .lines()
            .take_while(|line| {
                line.is_empty() || line.starts_with("    ") || line.trim_start().starts_with('#')
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(body.contains(&format!("    name: {}", job.name())));
        assert!(body.contains(&format!("    runs-on: {}", job.runner())));
        let mut remaining = body.as_str();
        assert_eq!(
            body.contains("    services:"),
            job.steps().starts_with(&["Initialize containers"])
        );
        for step in job.steps() {
            if *step == "Initialize containers" {
                continue;
            }
            remaining = remaining
                .split_once(&format!("      - name: {step}"))
                .unwrap_or_else(|| panic!("{} 缺少 {step}", job.id()))
                .1;
        }
    }
}

#[test]
fn cumulative_scope_rejects_uncovered_current_paths_and_workflow_drift() -> Result<()> {
    let reverted = Fixture::with_final(
        |root| fs::write(root.join(LEAF), "changed\n"),
        |root| {
            fs::write(root.join(LEAF), format!("Initial data for {LEAF}.\n"))?;
            fs::write(root.join("README.md"), "current docs\n")
        },
    )?;
    assert!(reverted.scope().is_err());
    let edited = Fixture::new(|root| fs::write(root.join(WORKFLOW), "updated gates\n"))?;
    assert!(edited.scope().is_err());
    let mixed = Fixture::with_final(
        |root| fs::write(root.join(UNKNOWN), "old change\n"),
        |root| fs::write(root.join(LEAF), "current test\n"),
    )?;
    assert_eq!(mixed.scope()?.kind, scope::Kind::All);
    Ok(())
}

#[test]
fn cumulative_scope_required_rechecks_range_and_only_accepts_complete_fallback() -> Result<()> {
    let case = Fixture::docs()?;
    let scope = case.scope()?;
    let outputs = scope
        .outputs()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect::<BTreeMap<_, _>>();
    let mut exact = outputs.clone();
    assert_eq!(case.scope()?.reconcile(&mut exact)?, scope);
    assert!(exact.is_empty());
    for key in ["scope_base", "scope_digest"] {
        let mut wrong = outputs.clone();
        wrong.insert(key.to_owned(), case.b.clone());
        assert!(case.scope()?.reconcile(&mut wrong).is_err());
        wrong.remove(key);
        assert!(case.scope()?.reconcile(&mut wrong).is_err());
    }
    let mut full = outputs
        .into_keys()
        .map(|key| (key, "full".to_owned()))
        .collect();
    let fallback = scope.reconcile(&mut full)?;
    assert_eq!(fallback.kind, scope::Kind::All);
    assert_eq!(fallback.base, "full");
    let jobs = fallback.jobs(case.temp.path(), Some(&case.b))?;
    assert_eq!(jobs.len(), 4);
    assert!(jobs.contains(&crate::ci::CiJob::ResourceGate));
    assert!(jobs.contains(&crate::ci::CiJob::Integration));
    Ok(())
}

#[test]
fn cumulative_deployment_checks_cancelled_push_and_keeps_pr_and_manual_rules() -> Result<()> {
    use crate::{
        ci::{deployment_required_at, required::deployment_base},
        cli::RequiredEvent,
    };
    let case = Fixture::new(|root| {
        fs::create_dir_all(root.join("deploy"))?;
        fs::write(root.join("deploy/Dockerfile"), "FROM scratch\n")
    })?;
    let scope = case.scope()?;
    let base = deployment_base(RequiredEvent::Push, Some(&case.b), Some(&scope));
    assert_eq!(base, case.a);
    let root = case.temp.path();
    assert!(deployment_required_at(root, base, &case.head)?);
    assert!(!deployment_required_at(root, &case.b, &case.head)?);
    assert_eq!(
        deployment_base(RequiredEvent::PullRequest, Some(&case.b), None),
        case.b
    );
    for event in [RequiredEvent::WorkflowDispatch, RequiredEvent::Push] {
        let full = deployment_base(event, Some(&case.b), None);
        assert_eq!(full, "");
        assert!(deployment_required_at(root, full, &case.head)?);
    }
    let mut outputs = BTreeMap::from([
        ("scope_base".into(), "full".into()),
        ("scope_digest".into(), "full".into()),
    ]);
    let fallback = scope.reconcile(&mut outputs)?;
    assert_eq!(
        deployment_base(RequiredEvent::Push, Some(&case.b), Some(&fallback)),
        ""
    );
    Ok(())
}

#[test]
fn cumulative_deployment_requires_security_source_and_each_applicable_image_step() -> Result<()> {
    use crate::ci::required::verify_deployment;
    let head = "1".repeat(40);
    let outputs = BTreeMap::from([
        ("verified_backend".into(), head.clone()),
        ("supply_chain".into(), "success".into()),
        ("deployment_source".into(), "success".into()),
        ("deployment_required".into(), "true".into()),
        ("deployment_build".into(), "success".into()),
        ("deployment_image".into(), "success".into()),
    ]);
    verify_deployment(&outputs, &head, true)?;
    for key in outputs.keys() {
        let mut changed = outputs.clone();
        changed.remove(key);
        assert!(verify_deployment(&changed, &head, true).is_err());
        for bad in ["skipped", "cancelled", "failure", "false"] {
            changed.insert(key.clone(), bad.into());
            assert!(verify_deployment(&changed, &head, true).is_err());
        }
    }
    let mut skipped = outputs;
    skipped.insert("deployment_required".into(), "false".into());
    assert!(verify_deployment(&skipped, &head, false).is_err());
    for key in ["deployment_build", "deployment_image"] {
        skipped.insert(key.into(), "skipped".into());
    }
    verify_deployment(&skipped, &head, false)?;
    assert!(verify_deployment(&skipped, &head, true).is_err());
    Ok(())
}
