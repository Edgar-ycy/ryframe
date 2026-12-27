use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    process::Command,
    sync::{Mutex, OnceLock},
};

use serde::Serialize;
use time::OffsetDateTime;

use crate::process::{install_step_observer, rustc_cache_label};

use super::context::resolve_target_dir;

#[derive(Debug, Serialize)]
struct VerifyStep {
    command: String,
    duration_seconds: f64,
    status: &'static str,
}

#[derive(Debug, Serialize)]
struct TargetState {
    backend: String,
    backend_warm: bool,
    resource: String,
    resource_warm: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct SccacheCounters {
    compile_requests: u64,
    cache_hits: u64,
    cache_misses: u64,
}

#[derive(Debug, Serialize)]
struct SccacheDelta {
    compile_requests: u64,
    cache_hits: u64,
    cache_misses: u64,
    hit_rate: Option<f64>,
}

#[derive(Debug, Serialize)]
struct VerifyRun {
    version: u8,
    started_at: String,
    backend_commit: Option<String>,
    scope: String,
    mode: String,
    backend_dirty: Option<bool>,
    frontend_dirty: Option<bool>,
    rustc_cache: String,
    sccache_before: Option<SccacheCounters>,
    sccache_after: Option<SccacheCounters>,
    sccache_delta: Option<SccacheDelta>,
    targets: TargetState,
    steps: Vec<VerifyStep>,
    total_seconds: f64,
    status: &'static str,
}

struct ActiveVerify {
    root: std::path::PathBuf,
    sccache_before: Option<SccacheCounters>,
    run: VerifyRun,
}

static ACTIVE_VERIFY: OnceLock<Mutex<Option<ActiveVerify>>> = OnceLock::new();

pub(crate) fn begin(
    root: &Path,
    frontend: Option<&Path>,
    scope: &str,
    mode: &str,
    backend_target: &str,
    resource_target: &str,
) {
    install_step_observer(record_step);
    let rustc_cache = rustc_cache_label();
    let sccache_before = (rustc_cache == "sccache")
        .then(read_sccache_counters)
        .flatten();
    let active = ActiveVerify {
        root: root.to_path_buf(),
        sccache_before,
        run: VerifyRun {
            version: 2,
            started_at: crate::utc_timestamp::rfc3339(OffsetDateTime::now_utc()),
            backend_commit: git_text(root, &["rev-parse", "HEAD"]),
            scope: scope.to_owned(),
            mode: mode.to_owned(),
            backend_dirty: git_dirty(root),
            frontend_dirty: frontend.and_then(git_dirty),
            rustc_cache: rustc_cache.to_owned(),
            sccache_before,
            sccache_after: None,
            sccache_delta: None,
            targets: target_state(root, backend_target, resource_target),
            steps: Vec::new(),
            total_seconds: 0.0,
            status: "running",
        },
    };
    if let Ok(mut slot) = ACTIVE_VERIFY.get_or_init(Default::default).lock() {
        *slot = Some(active);
    } else {
        eprintln!("无法初始化 verify 指标记录；检查继续执行。");
    }
}

pub(crate) fn update_targets(root: &Path, backend_target: &str, resource_target: &str) {
    let Some(mutex) = ACTIVE_VERIFY.get() else {
        return;
    };
    let Ok(mut slot) = mutex.lock() else {
        return;
    };
    if let Some(active) = slot.as_mut() {
        active.run.targets = target_state(root, backend_target, resource_target);
    }
}

fn target_state(root: &Path, backend_target: &str, resource_target: &str) -> TargetState {
    TargetState {
        backend: backend_target.to_owned(),
        backend_warm: directory_has_entries(&resolve_target_dir(root, backend_target)),
        resource: resource_target.to_owned(),
        resource_warm: directory_has_entries(&resolve_target_dir(root, resource_target)),
    }
}

pub(crate) fn record_step(command: String, duration_seconds: f64, succeeded: bool) {
    let Some(mutex) = ACTIVE_VERIFY.get() else {
        return;
    };
    let Ok(mut slot) = mutex.lock() else {
        return;
    };
    let Some(active) = slot.as_mut() else {
        return;
    };
    active.run.steps.push(VerifyStep {
        command,
        duration_seconds,
        status: if succeeded { "passed" } else { "failed" },
    });
}

pub(crate) fn finish(mode: &str, total_seconds: f64, succeeded: bool) {
    let Some(mutex) = ACTIVE_VERIFY.get() else {
        return;
    };
    let active = mutex.lock().ok().and_then(|mut slot| slot.take());
    let Some(mut active) = active else {
        return;
    };
    active.run.mode = mode.to_owned();
    active.run.total_seconds = total_seconds;
    active.run.status = if succeeded { "passed" } else { "failed" };
    if active.run.rustc_cache == "sccache" {
        active.run.sccache_after = read_sccache_counters();
        active.run.sccache_delta = active
            .run
            .sccache_after
            .and_then(|after| sccache_delta(active.sccache_before, after));
    }
    if let Err(error) = append_metrics(&active.root, &active.run) {
        eprintln!("写入 verify 指标失败：{error}；检查结果不受影响。");
    }
}

fn append_metrics(root: &Path, run: &VerifyRun) -> Result<(), String> {
    let directory = root.join("target/verify");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("无法创建 {}：{error}", directory.display()))?;
    let path = directory.join("metrics.jsonl");
    let mut output = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| format!("无法打开 {}：{error}", path.display()))?;
    serde_json::to_writer(&mut output, run)
        .map_err(|error| format!("无法序列化 {}：{error}", path.display()))?;
    output
        .write_all(b"\n")
        .map_err(|error| format!("无法写入 {}：{error}", path.display()))
}

fn directory_has_entries(path: &Path) -> bool {
    path.is_dir()
        && fs::read_dir(path)
            .ok()
            .and_then(|mut entries| entries.next())
            .is_some()
}

fn git_text(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git_dirty(root: &Path) -> Option<bool> {
    git_text(root, &["status", "--porcelain", "--untracked-files=all"])
        .map(|status| !status.is_empty())
}

fn read_sccache_counters() -> Option<SccacheCounters> {
    let output = Command::new("sccache")
        .args(["--show-stats", "--stats-format", "json"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let stats = document.get("stats")?;
    Some(SccacheCounters {
        compile_requests: stats.get("compile_requests")?.as_u64()?,
        cache_hits: sum_counts(stats.get("cache_hits")?.get("counts")?),
        cache_misses: sum_counts(stats.get("cache_misses")?.get("counts")?),
    })
}

fn sum_counts(value: &serde_json::Value) -> u64 {
    value
        .as_object()
        .into_iter()
        .flat_map(|counts| counts.values())
        .filter_map(serde_json::Value::as_u64)
        .sum()
}

fn sccache_delta(before: Option<SccacheCounters>, after: SccacheCounters) -> Option<SccacheDelta> {
    let before = before?;
    let cache_hits = after.cache_hits.saturating_sub(before.cache_hits);
    let cache_misses = after.cache_misses.saturating_sub(before.cache_misses);
    let cacheable = cache_hits.saturating_add(cache_misses);
    Some(SccacheDelta {
        compile_requests: after
            .compile_requests
            .saturating_sub(before.compile_requests),
        cache_hits,
        cache_misses,
        hit_rate: if cacheable > 0 {
            Some(cache_hits as f64 / cacheable as f64)
        } else {
            None
        },
    })
}
