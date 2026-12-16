//! 主线的冻结边界来自完整第一父历史，不以某个 Actions 作业是否成功为条件。
use super::{ancestor, git, valid_git_sha};
use crate::{Result, migration, process::command_output_impl};
use ryframe_config::{stable_version, workspace_version};
use std::{collections::BTreeSet, path::Path};

const PATHS: [&str; 5] = [
    "catalog/migrations.lock.toml",
    "crates/ryframe-db/src/migration",
    "crates/ryframe-tenant-db/src/migration",
    "crates/ryframe-db/src/generated",
    "crates/ryframe-tenant-db/src/generated",
];

/// 原事件 before 仍由预检核对。Actions 历史无法取证时 additional 为空，Git 核对仍必需。
pub(super) fn verify(root: &Path, head: &str, additional: BTreeSet<&str>) -> Result<()> {
    let revisions = bases(root, head, additional)?;
    for revision in revisions {
        println!("补充核对冻结迁移基准 {revision}");
        migration::run_check(root, true, &revision)
            .map_err(|error| format!("冻结迁移基准 {revision} 校验失败：{error}"))?;
    }
    check_head(root, head)
}

fn check_head(root: &Path, head: &str) -> Result<()> {
    if !root.join(".git").try_exists()?
        || !valid_git_sha(head)
        || git(root, &["rev-parse", "--verify", "HEAD^{commit}"])?.trim() != head
    {
        return Err("冻结迁移检查必须与当前精确检出一致".into());
    }
    Ok(())
}

fn bases(root: &Path, head: &str, additional: BTreeSet<&str>) -> Result<Vec<String>> {
    check_head(root, head)?;
    if git(root, &["rev-parse", "--is-shallow-repository"])?.trim() != "false"
        || !git(
            root,
            &["for-each-ref", "--format=%(refname)", "refs/replace/"],
        )?
        .is_empty()
    {
        return Err("冻结迁移必须使用完整、未替换的 Git 历史".into());
    }
    let mut candidates = Vec::new();
    if let Some(first) = stable_boundary(root, head)? {
        // 第一次稳定提交仍须证明没有同时改写上一版已登记的条目。
        let parents = git(root, &["show", "-s", "--format=%P", &first])?;
        if let Some(parent) = parents.split_whitespace().next() {
            if !valid_git_sha(parent) {
                return Err("无法确认进入稳定阶段前的第一父提交".into());
            }
            candidates.push((parent.to_owned(), false));
        }
        let range = format!("{first}..{head}");
        candidates.push((first, true));
        for revision in revisions(root, &range, &PATHS)? {
            candidates.push((revision, true));
        }
    }
    for prior in additional {
        ancestor(root, prior, head)?;
        candidates.push((prior.to_owned(), false));
    }
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    for (revision, stable) in candidates {
        let state = identity(root, &revision, stable)?;
        if seen.insert(state) {
            selected.push(revision);
        }
    }
    Ok(selected)
}

fn revisions(root: &Path, range: &str, paths: &[&str]) -> Result<Vec<String>> {
    let mut args = vec![
        "rev-list",
        "--first-parent",
        "--full-history",
        "--reverse",
        range,
        "--",
    ];
    args.extend_from_slice(paths);
    let rows = git(root, &args)?;
    rows.lines()
        .map(|sha| {
            if valid_git_sha(sha) {
                Ok(sha.to_owned())
            } else {
                Err("冻结阶段 Git 提交标识无效".into())
            }
        })
        .collect()
}

fn stable_boundary(root: &Path, head: &str) -> Result<Option<String>> {
    let commits = revisions(root, head, &["Cargo.toml"])?;
    if commits.is_empty() {
        return Err("完整第一父历史中缺少 Cargo.toml".into());
    }
    let input = commits
        .iter()
        .map(|sha| format!("{sha}:Cargo.toml\n"))
        .collect::<String>();
    let output = command_output_impl(
        root,
        "git",
        &["--no-replace-objects", "cat-file", "--batch"],
        &[],
        (false, false),
        Some(input.as_bytes()),
    )
    .map_err(|_| "无法批量读取冻结阶段的历史 Cargo.toml")?;
    boundary_from_batch(commits, &output)
}

fn boundary_from_batch(commits: Vec<String>, mut stream: &str) -> Result<Option<String>> {
    let mut first = None;
    for revision in commits {
        let (header, rest) = stream.split_once('\n').ok_or("历史清单批次缺少对象头")?;
        let mut fields = header.split(' ');
        if !fields.next().is_some_and(valid_git_sha) || fields.next() != Some("blob") {
            return Err(format!("{revision} 的 Cargo.toml 对象缺失或类型无效").into());
        }
        let length = fields
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|_| fields.next().is_none())
            .ok_or("历史清单对象长度无效")?;
        let (manifest, tail) = rest.split_at_checked(length).ok_or("历史清单内容被截断")?;
        stream = tail.strip_prefix('\n').ok_or("历史清单批次分隔符缺失")?;
        let version = workspace_version(manifest)
            .map_err(|_| format!("无法解析 {revision} 的 Workspace 版本"))?;
        if stable_version(&version)? {
            first.get_or_insert(revision);
        } else if first.is_some() {
            return Err(format!("{revision} 在稳定阶段后降回开发版").into());
        }
    }
    if !stream.is_empty() {
        return Err("历史清单批次包含未请求的额外对象".into());
    }
    Ok(first)
}

fn identity(root: &Path, revision: &str, stable: bool) -> Result<String> {
    let mut args = vec!["ls-tree", "-z", revision, "--"];
    args.extend_from_slice(&PATHS);
    let state = git(root, &args)?;
    let mut found = BTreeSet::new();
    for record in state.split_terminator('\0') {
        let (meta, path) = record.split_once('\t').ok_or("冻结对象记录无效")?;
        let kind = if path == PATHS[0] {
            "100644 blob "
        } else {
            "040000 tree "
        };
        if !PATHS.contains(&path)
            || !found.insert(path)
            || !meta.strip_prefix(kind).is_some_and(valid_git_sha)
        {
            return Err(format!("{revision} 的冻结清单或目录身份不正确").into());
        }
    }
    // 稳定前允许尚未引入 lock，由原迁移核验器核对首次冻结条件。
    if stable && found.len() != PATHS.len() {
        return Err(format!("{revision} 缺少稳定阶段的冻结清单或迁移目录").into());
    }
    Ok(state)
}

#[cfg(test)]
#[path = "../../../tests/unit/ci/trusted_baseline/frozen.rs"]
mod tests;
