//! 只审计原外层控制器的终态证据。接续方仍须取得原进程互斥和写入锁。

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::{json as document, resources::common},
        inputs::source_runtime::RETRY_DIRECTORY,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const DIRECTORY: &str = "20261129-h-source-verify-before-retry-g0097-r1";
const MODE: &str = "source-verify-before-retry";
const INTENT_SHA: &str = "2ef99888f84dca3cfe49ec2ad96d7f4720371da5a3ab7db795d51b8bc34d3ce2";
const PROCESS_SHA: &str = "3c6756012e55c129f2d2b6c8d281b7cb6301b8d3507423c3689b3ac2a5c7d016";
const FILES: [&str; 5] = [
    "intent.json",
    "process.json",
    "exit.json",
    "stdout.log",
    "stderr.log",
];

#[cfg(windows)]
#[path = "retry_observer/interrupted.rs"]
pub(super) mod interrupted;

pub(super) fn verify(start: &Value, generation: &Path, observer: &Path) -> Result<Observation> {
    verify_admission(start, generation, observer, INTENT_SHA, PROCESS_SHA)
}

/// 仅读取原失败的终态收据；当前运行锁和进程的归属由调用方核验。
pub(super) fn read_closed(
    start: &Value,
    generation: &Path,
    observer: &Path,
) -> Result<Observation> {
    verify_receipts(start, generation, observer, INTENT_SHA, PROCESS_SHA)
}

fn verify_admission(
    start: &Value,
    generation: &Path,
    observer: &Path,
    intent_sha: &str,
    process_sha: &str,
) -> Result<Observation> {
    let lock = bound_run(generation, observer)?.join("run.lock");
    require_absent(&lock, "原来源验证运行锁")?;
    let observation = verify_receipts(start, generation, observer, intent_sha, process_sha)?;
    observation.verify_originals()?;
    require_absent(&lock, "原来源验证运行锁")?;
    Ok(observation)
}

fn bound_run<'a>(generation: &'a Path, observer: &Path) -> Result<&'a Path> {
    if generation.file_name().is_none_or(|name| name != "g0097") {
        return Err("来源验证外层证据未绑定已登记的代次".into());
    }
    validate_absolute_path(observer, LocalTestPathKind::ExistingDirectory)?;
    if observer.file_name().is_none_or(|name| name != DIRECTORY) {
        return Err("来源验证外层证据目录与原登记不同".into());
    }
    generation
        .parent()
        .ok_or_else(|| "来源验证接续缺少原运行目录".into())
}

pub(super) struct Observation {
    observer: PathBuf,
    pid: u32,
    receipts: Receipts,
}

impl Observation {
    pub(super) fn files(&self) -> &Value {
        &self.receipts.files
    }

    /// 后续取得原互斥后，可再次核对原件和旧进程。当前锁由调用方核验归属。
    pub(super) fn verify_originals(&self) -> Result<()> {
        self.verify_files()?;
        if common::process_identity(self.pid)?.is_some() {
            return Err("原控制器 PID 尚未退场或已被复用".into());
        }
        Ok(())
    }

    pub(super) fn verify_files(&self) -> Result<()> {
        if receipt_bindings(&self.observer)? != self.receipts {
            return Err("来源验证外层收据在复核期间发生变化".into());
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct Receipts {
    files: Value,
    directory: (u64, u64),
    identities: [(u64, u64); FILES.len()],
}

fn verify_receipts(
    start: &Value,
    generation: &Path,
    observer: &Path,
    intent_sha: &str,
    process_sha: &str,
) -> Result<Observation> {
    bound_run(generation, observer)?;
    let output = generation.join(RETRY_DIRECTORY).join("source-runtime.json");
    require_absent(&output, "原来源验证发布")?;

    let receipts = receipt_bindings(observer)?;
    if receipts.files["intent.json"]["sha256"] != intent_sha
        || receipts.files["process.json"]["sha256"] != process_sha
    {
        return Err("来源验证外层启动登记或进程登记摘要发生变化".into());
    }
    let intent = document::read(&observer.join("intent.json"))?;
    let process = document::read(&observer.join("process.json"))?;
    let exit = document::read(&observer.join("exit.json"))?;
    let pid = verify_termination(start, &output, &receipts.files, &intent, &process, &exit)?;
    let observation = Observation {
        observer: observer.to_path_buf(),
        pid,
        receipts,
    };
    observation.verify_files()?;
    require_absent(&output, "原来源验证发布")?;
    Ok(observation)
}

fn receipt_bindings(observer: &Path) -> Result<Receipts> {
    validate_absolute_path(observer, LocalTestPathKind::ExistingDirectory)?;
    let members = fs::read_dir(observer)?
        .take(FILES.len() + 1)
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    if members.len() != FILES.len()
        || FILES
            .iter()
            .any(|name| !members.contains(std::ffi::OsStr::new(name)))
    {
        return Err("来源验证外层目录缺少终态文件或存在未登记成员".into());
    }
    let directory = common::device_inode_for(observer, &fs::symlink_metadata(observer)?)?;
    let mut files = json!({});
    let mut identities = [(0, 0); FILES.len()];
    for (index, name) in FILES.into_iter().enumerate() {
        let path = observer.join(name);
        validate_absolute_path(&path, LocalTestPathKind::ExistingFile)?;
        let identity = receipt_identity(&path)?;
        files[name] = common::binding(&path)?;
        if receipt_identity(&path)? != identity {
            return Err("来源验证外层收据在读取期间被替换".into());
        }
        identities[index] = identity;
    }
    Ok(Receipts {
        files,
        directory,
        identities,
    })
}

fn receipt_identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if common::link_count_for(path, &metadata)? != 1 {
        return Err("来源验证外层收据必须是单链接普通文件".into());
    }
    common::device_inode_for(path, &metadata)
}

fn verify_termination(
    start: &Value,
    output: &Path,
    files: &Value,
    intent: &Value,
    process: &Value,
    exit: &Value,
) -> Result<u32> {
    document::exact(
        exit,
        &[
            "pid",
            "code",
            "finished",
            "released",
            "stdout_sha256",
            "stderr_sha256",
            "result_sha256",
        ],
        "来源验证外层退出收据",
    )?;
    let start_path = Path::new(document::text(&start["path"], "同代 START 路径")?);
    let original_start = Path::new(document::text(&intent["original_start"], "外层原 START")?);
    let intent_output = Path::new(document::text(&intent["output"], "外层原意图输出")?);
    let process_output = Path::new(document::text(&process["output"], "外层原进程输出")?);
    let created = parse_time(&process["created_utc"], "原控制器创建时间")?;
    let finished = parse_time(&exit["finished"], "原控制器退出时间")?;
    let pid = process["pid"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|pid| *pid != 0)
        .ok_or("原控制器 PID 无效")?;

    if original_start != start_path
        || intent_output != output
        || process_output != output
        || intent["operation"] != MODE
        || process["mode"] != MODE
        || !same_digest(&intent["tool_sha256"], &process["tool_sha256"])
        || exit["pid"].as_u64() != Some(u64::from(pid))
        || finished <= created
        || exit["code"] != 1
        || exit["released"] != true
        || !exit["result_sha256"].is_null()
        || !same_digest(&exit["stdout_sha256"], &files["stdout.log"]["sha256"])
        || !same_digest(&exit["stderr_sha256"], &files["stderr.log"]["sha256"])
    {
        return Err("外层退出收据未证明原进程在发布前失败并释放运行锁".into());
    }
    Ok(pid)
}

fn parse_time(value: &Value, label: &str) -> Result<OffsetDateTime> {
    Ok(OffsetDateTime::parse(
        document::text(value, label)?,
        &Rfc3339,
    )?)
}

fn same_digest(left: &Value, right: &Value) -> bool {
    left.as_str()
        .zip(right.as_str())
        .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn require_absent(path: &Path, label: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(format!("{label}仍存在").into()),
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/source/runtime/retry_observer.rs"]
mod tests;
