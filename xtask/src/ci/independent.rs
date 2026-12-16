//! 仅接受经审核的独立测试叶子。变更目录、文件模式或测试注册入口均不在此范围。
use super::{documentation, valid_git_sha};
use crate::{Result, process::command_output_quiet};
use std::{env, path::Path};

pub(super) fn checked_head(root: &Path) -> Result<String> {
    let expected = env::var("GITHUB_SHA")?;
    let head = command_output_quiet(root, "git", &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !valid_git_sha(&expected) || head.trim() != expected {
        return Err("Required 实际检出与事件提交不一致".into());
    }
    Ok(expected)
}

pub(super) fn source_head(event: &str, head: &str) -> Result<String> {
    if event != "pull_request" {
        return Ok(head.to_owned());
    }
    let document: serde_json::Value = serde_json::from_slice(&std::fs::read(
        env::var_os("GITHUB_EVENT_PATH").ok_or("缺少 PR 事件文件")?,
    )?)?;
    let source = document
        .pointer("/pull_request/head/sha")
        .and_then(serde_json::Value::as_str)
        .filter(|sha| valid_git_sha(sha))
        .ok_or("缺少 PR 实际提交")?;
    Ok(source.to_owned())
}

pub(super) fn independent(root: &Path, event: &str, action: &str, base: Option<&str>) -> bool {
    let Some(base) = base else { return false };
    let eligible = match event {
        "push" => env::var("GITHUB_REF").as_deref() == Ok("refs/heads/main") && action.is_empty(),
        "pull_request" => {
            matches!(action, "opened" | "synchronize" | "reopened" | "edited")
                && env::var("GITHUB_BASE_REF").as_deref() == Ok("main")
        }
        _ => false,
    };
    if !eligible
        || !valid_git_sha(base)
        || documentation::event_base(event).as_deref() != Some(base)
    {
        return false;
    }
    let Ok(head) = checked_head(root) else {
        return false;
    };
    let Ok(source) = source_head(event, &head) else {
        return false;
    };
    if event == "pull_request" {
        // PR 计划与 Required 检出合并提交，Rust、资源和集成作业检出贡献者分支。
        let Ok(parents) = command_output_quiet(root, "git", &["show", "-s", "--format=%P", &head])
        else {
            return false;
        };
        if parents.trim() != format!("{base} {source}")
            || !compare(root, base, &source).unwrap_or(false)
        {
            return false;
        }
    }
    compare(root, base, &head).unwrap_or(false)
}

pub(crate) fn compare(root: &Path, base: &str, head: &str) -> Result<bool> {
    let git = |args: &[&str]| command_output_quiet(root, "git", args);
    if !valid_git_sha(base)
        || !valid_git_sha(head)
        || base == head
        || git(&["rev-parse", "--is-shallow-repository"])?.trim() != "false"
        || git(&["merge-base", base, head])?.trim() != base
    {
        return Ok(false);
    }
    let raw = git(&[
        "diff",
        "--raw",
        "-z",
        "--no-abbrev",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=none",
        base,
        head,
        "--",
    ])?;
    Ok(only_tests(&raw))
}

fn only_tests(raw: &str) -> bool {
    if !raw.ends_with('\0') {
        return false;
    }
    let mut records = raw.split_terminator('\0');
    let mut lang = None;
    while let Some(record) = records.next() {
        let Some(path) = records.next() else {
            return false;
        };
        let fields = record.split_ascii_whitespace().collect::<Vec<_>>();
        let [":100644", "100644", old, new, "M"] = fields.as_slice() else {
            return false;
        };
        if !valid_git_sha(old) || !valid_git_sha(new) || old == new {
            return false;
        }
        // Rust 两项由 internal.rs 直接登记，Python 项由 unittest discover -p test_*.py 发现。
        let rust = match path {
            "xtask/tests/internal/child_environment.rs" | "xtask/tests/internal/doctor.rs" => true,
            "tools/python/test_build_source.py" => false,
            _ => return false,
        };
        if lang.replace(rust).is_some_and(|prev| prev != rust) {
            return false;
        }
    }
    lang.is_some()
}

#[test]
fn independent_tests_require_exact_tracked_leaf_modifications() {
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let record = |path: &str| format!(":100644 100644 {a} {b} M\0{path}\0");
    let rust = record("xtask/tests/internal/doctor.rs");
    let python = record("tools/python/test_build_source.py");
    assert!(only_tests(&python));
    assert!(only_tests(&rust));
    assert!(only_tests(&format!(
        "{rust}{}",
        record("xtask/tests/internal/child_environment.rs")
    )));
    for bad in [
        "".to_owned(),
        format!("{python}{rust}"),
        rust.replace(" M", " A"),
        rust.replace(":100644", ":120000"),
        rust.replace(&a, &b),
        rust.trim_end_matches('\0').to_owned(),
        format!("{rust}invalid\0"),
    ] {
        assert!(!only_tests(&bad));
    }
    for path in [
        "xtask/tests/internal.rs",
        "xtask/tests/internal/devex_cgroup.rs",
        "xtask/tests/internal/ci.rs",
        "tools/python/test_other.py",
        ".github/workflows/ci.yml",
        "Cargo.lock",
        "crates/example/src/lib.rs",
        "xtask/tests/internal/../internal/doctor.rs",
    ] {
        assert!(!only_tests(&format!("{rust}{}", record(path))));
    }
}
