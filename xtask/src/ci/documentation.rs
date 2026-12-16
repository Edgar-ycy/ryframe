//! 普通说明文字仅在两次独立检出都能核对原提交范围时缩小门禁。
use super::valid_git_sha;
use crate::{Result, check::architecture::docs, process::command_output_quiet};
use std::{env, fs, path::Path};

pub(super) fn verify(root: &Path, event: &str, action: &str, base: Option<&str>) -> Result<bool> {
    let (Some(base), Ok(head)) = (base, env::var("GITHUB_SHA")) else {
        return Ok(false);
    };
    let eligible = match event {
        "push" => env::var("GITHUB_REF").as_deref() == Ok("refs/heads/main"),
        "pull_request" => matches!(action, "opened" | "reopened" | "synchronize" | "edited"),
        _ => false,
    };
    if !eligible || !valid_git_sha(base) || !valid_git_sha(&head) {
        return Ok(false);
    }
    match prose_only(root, base, &head) {
        Ok(true) => {
            command_output_quiet(root, "git", &["diff", "--check", base, &head, "--"])?;
            docs::run(root)?;
            Ok(true)
        }
        Ok(false) => Ok(false),
        Err(_) => {
            eprintln!("无法核实纯说明文字变更，保留常规门禁");
            Ok(false)
        }
    }
}

// Required 从 GitHub 事件原件重取基准，不能用 Plan 的跳过结果证明自身。
pub(super) fn event_base(event: &str) -> Option<String> {
    let raw = fs::read(env::var_os("GITHUB_EVENT_PATH")?).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let path = match event {
        "push" => "/before",
        "pull_request" => "/pull_request/base/sha",
        _ => return None,
    };
    Some(value.pointer(path)?.as_str()?.to_owned())
}

pub(crate) fn prose_only(root: &Path, base: &str, head: &str) -> Result<bool> {
    let git = |args: &[&str]| command_output_quiet(root, "git", args);
    if !valid_git_sha(base) || !valid_git_sha(head) || git(&["rev-parse", "HEAD"])?.trim() != head {
        return Ok(false);
    }
    let raw = git(&[
        "diff",
        "--raw",
        "-z",
        "--no-renames",
        "--no-abbrev",
        base,
        head,
        "--",
    ])?;
    let mut changes = raw.split_terminator('\0');
    let mut count = 0;
    while let Some(record) = changes.next() {
        let Some(path) = changes.next() else {
            return Ok(false);
        };
        let fields = record.split_ascii_whitespace().collect::<Vec<_>>();
        let [":100644", "100644", old, new, "M"] = fields.as_slice() else {
            return Ok(false);
        };
        if matches!(path, "docs/operations.md" | "docs/operations.en.md")
            || !docs::manual_path(path)
            || !valid_git_sha(old)
            || !valid_git_sha(new)
        {
            return Ok(false);
        }
        let previous = git(&["cat-file", "blob", old])?;
        let current = git(&["cat-file", "blob", new])?;
        if !docs::same_examples(&previous, &current) {
            return Ok(false);
        }
        count += 1;
    }
    Ok(count > 0)
}
