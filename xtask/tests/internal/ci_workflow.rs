//! 工作流接线回归；供应链、Required 和任务规划规则继续由既有 Rust 测试负责。
use crate::check::supply_chain::yaml::{self, YamlValue};
use std::fs;

#[path = "ci_workflow_artifacts.rs"]
mod artifacts;
#[path = "ci_workflow_gates.rs"]
mod gates;

const PLAN_TOOL: &str = "./target/xtask-run/debug/xtask";

fn fixture_configuration(job: &YamlValue) -> (usize, toml::Value) {
    let (index, step) = command(job, "cargo xtask check ci full-stack-config");
    let selected = argument(step, "--template");
    let relative = selected.strip_prefix("$GITHUB_WORKSPACE/backend/").unwrap();
    let bytes = fs::read_to_string(crate::workspace::root_dir().join(relative)).unwrap();
    (index, toml::from_str(&bytes).unwrap())
}

// 提取声明的命令参数；不解释 Shell 或执行 GitHub 表达式。
pub(super) fn argument(step: &YamlValue, flag: &str) -> String {
    let pattern = format!(
        r#"(?:^|\s){}(?:\s+|=)(?:"([^"]+)"|'([^']+)'|(\S+))"#,
        regex::escape(flag)
    );
    let re = regex::Regex::new(&pattern).unwrap();
    let direct = text(step, "run")
        .lines()
        .filter(|line| matches!(line.split_whitespace().next(), Some("cargo" | "corepack")))
        .collect::<Vec<_>>();
    assert_eq!(
        direct.len(),
        1,
        "目标步骤必须是唯一直接 cargo/corepack 调用"
    );
    let matched = re.captures(direct[0]).unwrap();
    (1..=3)
        .find_map(|i| matched.get(i))
        .unwrap()
        .as_str()
        .to_owned()
}
pub(super) fn workflow(name: &str) -> YamlValue {
    yaml::parse(
        &fs::read_to_string(
            crate::workspace::root_dir()
                .join(".github/workflows")
                .join(name),
        )
        .unwrap(),
    )
    .unwrap()
}

pub(super) fn job<'a>(workflow: &'a YamlValue, name: &str) -> &'a YamlValue {
    workflow.get("jobs").unwrap().get(name).unwrap()
}

fn steps(job: &YamlValue) -> &[YamlValue] {
    job.get("steps").unwrap().as_sequence().unwrap()
}

pub(super) fn text<'a>(value: &'a YamlValue, key: &str) -> &'a str {
    value.get(key).unwrap().as_str().unwrap()
}

fn uses(step: &YamlValue, action: &str) -> bool {
    step.get("uses")
        .and_then(YamlValue::as_str)
        .is_some_and(|value| value.starts_with(action))
}

pub(super) fn command<'a>(job: &'a YamlValue, prefix: &str) -> (usize, &'a YamlValue) {
    steps(job)
        .iter()
        .enumerate()
        .find(|(_, step)| {
            step.get("run")
                .and_then(YamlValue::as_str)
                .is_some_and(|run| {
                    run.lines().any(|line| {
                        line.split_whitespace()
                            .take(prefix.split_whitespace().count())
                            .eq(prefix.split_whitespace())
                    })
                })
        })
        .unwrap_or_else(|| panic!("缺少工作流执行步骤：{prefix}"))
}

// 仅提取现行绑定中的 GitHub 表达式数据；不解释 Shell，单双引号和空白不构成契约。
fn github_value(step: &YamlValue, binding: &str) -> String {
    let pattern = format!(r#"(?s){binding}[\s'"]*(\$\{{\{{.*?\}}\}})"#);
    let expression = regex::Regex::new(&pattern)
        .unwrap()
        .captures(text(step, "run"))
        .unwrap()[1]
        .to_owned();
    expression.split_whitespace().collect()
}

#[test]
fn frontend_gates_bind_the_checked_out_commit() {
    let ci = workflow("ci.yml");
    for (name, gate, path) in [
        ("rust-gate", "rust-gate", "frontend"),
        ("resource-gate", "resource-gate", "frontend"),
        ("windows-smoke", "rust-gate", "ryframe-vue3"),
    ] {
        let job = job(&ci, name);
        let (gate_index, gate) = command(job, &format!("cargo xtask check ci {gate}"));
        let checkout = steps(job)[..gate_index]
            .iter()
            .find(|step| {
                uses(step, "actions/checkout@")
                    && step.get("id").and_then(YamlValue::as_str) == Some("frontend-checkout")
            })
            .unwrap();
        assert_eq!(text(checkout.get("with").unwrap(), "path"), path);
        assert_eq!(argument(gate, "--frontend-dir"), format!("../{path}"));
        assert_eq!(
            github_value(gate, r"--frontend-ref(?:\s+|=)"),
            if name == "windows-smoke" {
                "${{needs.plan.outputs.preflight_frontend_commit}}"
            } else {
                "${{steps.frontend-checkout.outputs.commit}}"
            }
        );
    }
}

fn assert_plan_execution_context(ci: &YamlValue, plan: &YamlValue) {
    assert_eq!(text(plan, "runs-on"), "ubuntu-24.04");
    let direct_calls = ci
        .get("jobs")
        .unwrap()
        .as_mapping()
        .unwrap()
        .iter()
        .flat_map(|(_, job)| steps(job))
        .filter_map(|step| step.get("run").and_then(YamlValue::as_str))
        .map(|run| run.matches(PLAN_TOOL).count())
        .sum::<usize>();
    assert_eq!(direct_calls, 4, "仅 Plan 的四个步骤可复用当前二进制");
    let defaults = plan.get("defaults").unwrap().get("run").unwrap();
    assert_eq!(text(defaults, "working-directory"), "backend");
    assert!(defaults.get("shell").is_none());
}

#[test]
fn plan_reuses_only_its_own_xtask_between_sibling_checkouts() {
    let ci = workflow("ci.yml");
    let plan = job(&ci, "plan");
    assert_plan_execution_context(&ci, plan);
    // 固定完整步骤序列，禁止在构建与复用之间插入其他命令或恢复缓存。
    let [
        backend,
        install,
        compile,
        build,
        language,
        select,
        frontend,
        fmt,
        lint,
        checks,
    ] = steps(plan)
    else {
        panic!("Plan 必须在同一检出中构建一次并复用四次");
    };
    for (index, step) in steps(plan).iter().enumerate() {
        assert!(step.get("working-directory").is_none());
        assert!(step.get("continue-on-error").is_none());
        if index < 5 {
            assert!(step.get("if").is_none());
        } else {
            assert_eq!(
                text(step, "if"),
                "${{ steps.plan.outputs.preflight == 'true' }}"
            );
        }
    }
    for (step, action) in [
        (backend, "actions/checkout@"),
        (install, "dtolnay/rust-toolchain@"),
        (frontend, "actions/checkout@"),
        (fmt, "dtolnay/rust-toolchain@"),
        (lint, "docker://rhysd/actionlint@sha256:"),
    ] {
        assert!(uses(step, action));
        assert!(step.get("run").is_none());
    }
    assert_eq!(text(backend.get("with").unwrap(), "path"), "backend");
    for (step, id, field) in [
        (language, "language", "language_check"),
        (lint, "actionlint", "workflow_check"),
        (checks, "checks", "preflight_check"),
    ] {
        assert_eq!(text(step, "id"), id);
        assert_eq!(
            text(plan.get("outputs").unwrap(), field),
            format!("${{{{ steps.{id}.outcome }}}}")
        );
    }
    assert_eq!(text(frontend, "id"), "preflight-frontend-checkout");
    let checkout = frontend.get("with").unwrap();
    assert_eq!(text(checkout, "path"), "frontend");
    assert_eq!(
        text(checkout, "repository"),
        "${{ steps.preflight-frontend-ref.outputs.repository }}"
    );
    assert_eq!(
        text(checkout, "ref"),
        "${{ steps.preflight-frontend-ref.outputs.ref }}"
    );
    assert_eq!(
        text(compile, "run"),
        "cargo build --locked --target-dir target/xtask-run -p xtask --bin xtask"
    );
    assert!(compile.get("env").is_none());
    assert_eq!(text(build, "id"), "plan");
    assert_eq!(text(select, "id"), "preflight-frontend-ref");
    assert_eq!(text(select, "shell"), "bash");
    let source_env = select.get("env").unwrap();
    assert_eq!(text(source_env, "EVENT_NAME"), "${{ github.event_name }}");
    assert_eq!(
        text(source_env, "BASE_SHA"),
        "${{ github.event.pull_request.base.sha }}"
    );
    for step in [build, language, checks] {
        assert!(step.get("shell").is_none());
    }
    let base = r#"--base-sha "${{ github.event.pull_request.base.sha || (github.ref_type == 'branch' && github.event.before) || '' }}""#;
    let source = r#"--event-name "$EVENT_NAME" --event "$GITHUB_EVENT_PATH" --base-sha "$BASE_SHA" --prefer-marker --release-ref "$GITHUB_REF""#;
    for (step, expected) in [
        (
            build,
            format!(
                "export -n GITHUB_TOKEN\n{PLAN_TOOL} check ci plan {base} <<<\"$GITHUB_TOKEN\""
            ),
        ),
        (
            language,
            format!("{PLAN_TOOL} check language --min-rust-percent 80"),
        ),
        (
            select,
            format!("{PLAN_TOOL} check ci frontend-source {source}"),
        ),
        (
            checks,
            format!(
                "{PLAN_TOOL} check ci preflight --part checks --frontend-dir ../frontend {base}"
            ),
        ),
    ] {
        assert!(step.get("uses").is_none());
        assert_eq!(text(step, "run"), expected);
    }
}

#[test]
fn ci_preflight_python_uses_the_plan_checkout_and_runs_only_the_python_part() {
    let ci = workflow("ci.yml");
    let plan = job(&ci, "plan");
    let python = job(&ci, "preflight-python");
    assert_eq!(text(python, "needs"), "plan");
    assert_eq!(
        text(python, "if").split_whitespace().collect::<String>(),
        concat!(
            "${{needs.plan.result=='success'&&needs.plan.outputs.preflight=='true'",
            "&&needs.plan.outputs.preflight_frontend_repository!=''",
            "&&needs.plan.outputs.preflight_frontend_commit!=''}}"
        )
    );
    assert_eq!(text(python, "runs-on"), text(plan, "runs-on"));
    assert!(
        steps(plan)
            .iter()
            .all(|step| !uses(step, "actions/setup-python@"))
    );
    let outputs = plan.get("outputs").unwrap();
    assert_eq!(
        text(outputs, "preflight_frontend_repository"),
        "${{ steps.preflight-frontend-ref.outputs.repository }}"
    );
    assert_eq!(
        text(outputs, "preflight_frontend_commit"),
        "${{ steps.preflight-frontend-checkout.outputs.commit }}"
    );
    let plan_checkout = steps(plan)
        .iter()
        .find(|step| uses(step, "actions/checkout@"))
        .unwrap();
    assert!(plan_checkout.get("with").unwrap().get("ref").is_none());
    let (python_index, execution) = command(python, "cargo xtask check ci preflight");
    let [backend, frontend]: [&YamlValue; 2] = steps(python)[..python_index]
        .iter()
        .filter(|step| uses(step, "actions/checkout@"))
        .map(|step| step.get("with").unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(text(backend, "path"), "backend");
    assert_eq!(
        text(backend, "ref"),
        "${{ needs.plan.outputs.backend_commit }}"
    );
    assert_eq!(text(frontend, "path"), "frontend");
    assert_eq!(
        text(frontend, "repository"),
        "${{ needs.plan.outputs.preflight_frontend_repository }}"
    );
    assert_eq!(
        text(frontend, "ref"),
        "${{ needs.plan.outputs.preflight_frontend_commit }}"
    );
    let setup = steps(python)[..python_index]
        .iter()
        .find(|step| uses(step, "actions/setup-python@"))
        .unwrap();
    assert_eq!(text(setup.get("with").unwrap(), "python-version"), "3.12");
    assert_eq!(argument(execution, "--frontend-dir"), "../frontend");
    assert_eq!(argument(execution, "--part"), "python");
    command(
        plan,
        &format!("{PLAN_TOOL} check ci preflight --part checks"),
    );
}

#[test]
fn commit_range_expressions_do_not_use_tag_before_as_a_commit_baseline() {
    let ci = workflow("ci.yml");
    let expected = "${{github.event.pull_request.base.sha||(github.ref_type=='branch'&&github.event.before)||''}}";
    let (_, plan) = command(job(&ci, "plan"), &format!("{PLAN_TOOL} check ci plan"));
    assert_eq!(github_value(plan, r"--base-sha(?:\s+|=)"), expected);
    let (_, checks) = command(job(&ci, "plan"), &format!("{PLAN_TOOL} check ci preflight"));
    assert_eq!(github_value(checks, r"--base-sha(?:\s+|=)"), expected);
    let (_, python) = command(
        job(&ci, "preflight-python"),
        "cargo xtask check ci preflight",
    );
    assert_eq!(github_value(python, r"--base-sha(?:\s+|=)"), expected);
    let (_, resource) = command(
        job(&ci, "resource-gate"),
        "cargo xtask check ci resource-gate",
    );
    assert_eq!(github_value(resource, r"(?m)^\s*base\s*="), expected);
    for phase in ["source", "image"] {
        let (_, step) = command(
            job(&ci, "security-audit"),
            &format!("cargo xtask check ci security deployment {phase}"),
        );
        assert_eq!(
            text(step.get("env").unwrap(), "DEPLOYMENT_BASE_SHA")
                .split_whitespace()
                .collect::<String>(),
            "${{github.event_name=='push'&&github.ref=='refs/heads/main'&&needs.plan.outputs.scope_base!='full'&&needs.plan.outputs.scope_base||github.event.pull_request.base.sha||''}}"
        );
    }
}

#[test]
fn workflow_rust_installations_use_the_workspace_toolchain() {
    let root = crate::workspace::root_dir();
    let manifest = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let toolchain: toml::Value = toml::from_str(&manifest).unwrap();
    let expected = toolchain["toolchain"]["channel"].as_str().unwrap();
    for file in ["ci.yml", "extended-ci.yml", "release.yml"] {
        let workflow = workflow(file);
        let mut installations = workflow
            .get("jobs")
            .unwrap()
            .as_mapping()
            .unwrap()
            .iter()
            .flat_map(|(_, job)| steps(job))
            .filter(|step| uses(step, "dtolnay/rust-toolchain@"))
            .peekable();
        assert!(installations.peek().is_some(), "{file} 缺少 Rust 安装步骤");
        for step in installations {
            assert_eq!(
                text(step.get("with").unwrap(), "toolchain"),
                expected,
                "{file} 的 Rust 安装版本必须与工作区一致"
            );
        }
    }
}

#[test]
fn frontend_selection_precedes_checkout_and_the_consumer_uses_exact_source_inputs() {
    for file in ["ci.yml", "extended-ci.yml"] {
        let workflow = workflow(file);
        for (_, job) in workflow.get("jobs").unwrap().as_mapping().unwrap() {
            for (selection, selector) in steps(job).iter().enumerate().filter(|(_, step)| {
                step.get("run")
                    .and_then(YamlValue::as_str)
                    .is_some_and(|run| {
                        run.split_whitespace().take(5).eq([
                            "cargo",
                            "xtask",
                            "check",
                            "ci",
                            "frontend-source",
                        ]) || run.split_whitespace().take(4).eq([
                            PLAN_TOOL,
                            "check",
                            "ci",
                            "frontend-source",
                        ])
                    })
            }) {
                assert!(
                    steps(job)[..selection]
                        .iter()
                        .any(|step| uses(step, "dtolnay/rust-toolchain@"))
                );
                let id = text(selector, "id");
                if id == "windows-frontend-ref" {
                    let later = &steps(job)[selection + 1..];
                    let checkout = later
                        .iter()
                        .find(|step| uses(step, "actions/checkout@"))
                        .unwrap();
                    assert_eq!(
                        text(checkout.get("with").unwrap(), "ref"),
                        "${{ needs.plan.outputs.preflight_frontend_commit }}"
                    );
                    let (_, gate) = command(job, "cargo xtask check ci rust-gate");
                    assert!(text(gate, "if").contains("steps.windows-frontend-ref.outputs.ref == needs.plan.outputs.preflight_frontend_commit"));
                    continue;
                }
                let checkout = steps(job)[selection + 1..]
                    .iter()
                    .find(|step| uses(step, "actions/checkout@"))
                    .unwrap()
                    .get("with")
                    .unwrap();
                if matches!(id, "preflight-frontend-ref" | "extended-frontend-ref") {
                    for key in ["ref", "repository"] {
                        assert_eq!(
                            text(checkout, key),
                            format!("${{{{ steps.{id}.outputs.{key} }}}}")
                        );
                    }
                } else {
                    let prefix = if file == "ci.yml" { "preflight_" } else { "" };
                    for (key, field) in [("ref", "commit"), ("repository", "repository")] {
                        assert_eq!(
                            text(checkout, key),
                            format!("${{{{ needs.plan.outputs.{prefix}frontend_{field} }}}}")
                        );
                    }
                }
            }
        }
    }
    let ci = workflow("ci.yml");
    command(
        job(&ci, "plan"),
        &format!("{PLAN_TOOL} check ci frontend-source"),
    );
    for name in ["rust-gate", "resource-gate", "windows-smoke"] {
        command(job(&ci, name), "cargo xtask check ci frontend-source");
    }
    let (_, consumer) = command(
        job(&ci, "resource-gate"),
        "cargo xtask check ci consumer-contract",
    );
    for (option, expected) in [
        (
            r"--frontend-ref(?:\s+|=)",
            "${{steps.frontend-checkout.outputs.commit}}",
        ),
        (
            r"--backend-head(?:\s+|=)",
            "${{github.event.pull_request.head.sha}}",
        ),
        (r"--backend-repository(?:\s+|=)", "${{github.repository}}"),
    ] {
        assert_eq!(github_value(consumer, option), expected);
    }
    assert!(
        !steps(job(&ci, "plan"))
            .iter()
            .any(|step| uses(step, "actions/setup-node@"))
    );
}

#[test]
fn main_push_collects_scope_only_in_independent_read_only_steps() {
    let ci = workflow("ci.yml");
    for (id, step_name) in [("plan", "计算动态门禁计划"), ("required", "汇总必须门禁")]
    {
        let task = job(&ci, id);
        let permissions = task.get("permissions").unwrap();
        assert_eq!(permissions.as_mapping().unwrap().len(), 2);
        for key in ["contents", "actions"] {
            assert_eq!(text(permissions, key), "read");
        }
        assert!(
            task.get("env")
                .and_then(|v| v.get("GITHUB_TOKEN"))
                .is_none()
        );
        for step in steps(task) {
            if uses(step, "actions/checkout@") {
                assert_eq!(
                    step.get("with").unwrap().get("persist-credentials"),
                    Some(&YamlValue::Bool(false))
                );
            }
            let token = step
                .get("env")
                .and_then(|v| v.get("GITHUB_TOKEN"))
                .and_then(YamlValue::as_str);
            let expected = step.get("name").and_then(YamlValue::as_str) == Some(step_name);
            assert_eq!(token,expected.then_some("${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && github.repository == 'Edgar-ycy/ryframe' && github.token || '' }}"));
        }
    }
    let outputs = job(&ci, "plan").get("outputs").unwrap();
    for field in ["scope_base", "scope_digest"] {
        assert_eq!(
            text(outputs, field),
            format!("${{{{ steps.plan.outputs.{field} }}}}")
        );
    }
    let (_, step) = command(
        job(&ci, "resource-gate"),
        "cargo xtask check ci resource-gate",
    );
    let run = text(step, "run");
    assert!(run.contains(
        r#"targeted=(--targeted)
if [[ "$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/heads/main ]]; then
  cumulative="${{ needs.plan.outputs.scope_base }}"
  if [[ "$cumulative" =~ ^[0-9a-f]{40}$ ]]; then
    base="$cumulative"
  else
    targeted=()
  fi
fi"#
    ));
    assert!(run.contains(r#""${targeted[@]}" --jobs 12 --test-jobs 8"#));
}

#[test]
fn required_receives_actual_security_and_deployment_outcomes() {
    let ci = workflow("ci.yml");
    let security = job(&ci, "security-audit");
    let outputs = security.get("outputs").unwrap();
    assert_eq!(
        text(outputs, "verified_backend"),
        "${{ steps.backend-checkout.outputs.commit || 'unverified' }}"
    );
    assert_eq!(
        text(outputs, "deployment_required"),
        "${{ steps.deployment.outputs.required || 'missing' }}"
    );
    assert_eq!(text(&steps(security)[0], "id"), "backend-checkout");
    for (key, id, prefix, image) in [
        (
            "supply_chain",
            "supply-chain",
            "cargo xtask check ci security source",
            false,
        ),
        (
            "deployment_source",
            "deployment",
            "cargo xtask check ci security deployment source",
            false,
        ),
        ("deployment_build", "build-image", "docker build", true),
        (
            "deployment_image",
            "verify-image",
            "cargo xtask check ci security deployment image",
            true,
        ),
    ] {
        let (_, step) = command(security, prefix);
        assert_eq!(text(step, "id"), id);
        assert!(step.get("continue-on-error").is_none());
        assert_eq!(
            step.get("if").and_then(YamlValue::as_str),
            image.then_some("steps.deployment.outputs.required == 'true'")
        );
        assert_eq!(
            text(outputs, key),
            format!("${{{{ steps.{id}.outcome || 'missing' }}}}")
        );
    }
}
