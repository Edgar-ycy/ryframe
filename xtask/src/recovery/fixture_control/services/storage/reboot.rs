//! 原服务账本只读。独立后继只接受本次双侧锁收口、固定服务原件和一次启动。
//! 终态只能证明前驱退出，启动须由外层控制器另行授权并持有父子锁。
use super::{binding::export_successor, check, common, document};
use crate::{
    Result,
    recovery::clone::native::lifecycle::{identity, lock, state},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in crate::recovery::fixture_control::services) const KIND: &str =
    "fixture-reboot-storage-successor";
pub(in crate::recovery::fixture_control::services) const CHILD: &str = "reboot-successor-0001";

fn parent(child: &Path) -> Result<&Path> {
    let run = child.parent().ok_or("重启后继没有父账本")?;
    check(
        cfg!(windows)
            && child == run.join(CHILD)
            && run.file_name().is_some_and(|name| name == "service-run"),
        "服务后继必须使用本次 Windows 唯一的并列子账本",
    )?;
    Ok(run)
}

fn terminal_side<'a>(terminal: &'a Value, scope: &str) -> Result<&'a Value> {
    let side = match scope {
        "services-fixture-seed-v1p14r4" => "restore",
        "services-fixture-candidate-v1p16r4" => "measurement",
        _ => return Err("不属于本次中断的两份原服务清单".into()),
    };
    let proof = &terminal["evidence"][side];
    check(
        terminal["format_version"] == 1
            && terminal["kind"] == "measurement-interruption-lock-closure"
            && terminal["status"] == "locks_released"
            && terminal["remote_writes_reconciled"] == false
            && terminal["restart_authorized"] == false
            && terminal["evidence"]["prefix"].is_object()
            && proof["scope_id"] == scope
            && proof["remote_writes"] == 0
            && proof["restart_authorized"] == false,
        "服务后继缺少双侧锁收口、原续传前缀或独立终态",
    )?;
    Ok(proof)
}

pub(in crate::recovery::fixture_control::services) struct Original {
    pub(in crate::recovery::fixture_control::services) directory: PathBuf,
    pub(in crate::recovery::fixture_control::services) service: Value,
    terminal: Value,
    state: Value,
    manifest: Value,
    files: Vec<PathBuf>,
}

impl Original {
    pub(in crate::recovery::fixture_control::services) fn read(
        backend: &Path,
        run: &Path,
    ) -> Result<Self> {
        common::local_directory(backend, run, "原服务账本")?;
        let manifest = state::manifest_binding(run)?;
        let service = common::read_bound(backend, &manifest, "原服务清单")?;
        super::super::history::validate_manifest(&service)?;
        let scope = document::text(&service["scope_id"], "原服务范围")?;
        let path = backend
            .join(".local-tests")
            .join("p16r4")
            .join("interruption-close-0001.json");
        let terminal = common::binding(&common::common_file(backend, &path, "本次双侧锁收口")?)?;
        let receipt = common::read_bound(backend, &terminal, "原中断收口")?;
        let proof = terminal_side(&receipt, scope)?;
        let (directory, mut files) = history(backend, run, proof)?;
        let state = common::binding(&run.join("state.json"))?;
        check(
            manifest["sha256"] == proof["service_manifest_sha256"]
                && files.contains(&run.join("manifest.json"))
                && files.contains(&run.join("state.json")),
            "中断收口与原服务清单或状态不符",
        )?;
        files.push(path);
        Ok(Self {
            directory,
            service,
            terminal,
            state,
            manifest,
            files,
        })
    }

    pub(in crate::recovery::fixture_control::services) fn validate(
        &self,
        manifest: &Value,
    ) -> Result<()> {
        let tool = &manifest["tool"];
        let path = Path::new(document::text(&tool["path"], "新代控制器工具")?);
        check(
            *manifest
                == json!({
                    "format_version":1,"kind":KIND,"scope_id":self.service["scope_id"],
                    "review":self.service["review"],"bootstrap":self.service["bootstrap"],
                    "service_manifest":self.manifest,"service_state":self.state,
                    "terminal":self.terminal,"tool":tool
                })
                && path.is_absolute()
                && !super::digest::linked_path(path)?.contains(&true)
                && common::binding(path)? == *tool,
            "存储后继清单未精确绑定原清单、终态或新控制器",
        )
    }

    #[cfg(windows)]
    pub(in crate::recovery::fixture_control::services) fn files(&self) -> &[PathBuf] {
        &self.files
    }
}

#[cfg(windows)]
fn history(backend: &Path, run: &Path, proof: &Value) -> Result<(PathBuf, Vec<PathBuf>)> {
    crate::recovery::fixture_control::successor::reboot_terminal::historical_inputs(
        backend, run, proof,
    )
}

#[cfg(not(windows))]
fn history(_: &Path, _: &Path, _: &Value) -> Result<(PathBuf, Vec<PathBuf>)> {
    Err("服务中断接续仅允许原 Windows 协调根".into())
}

pub(in crate::recovery::fixture_control::services) fn sources(
    child: &Path,
    manifest: &Value,
) -> Result<Value> {
    Ok(json!({
        "request":common::binding(&child.join("rustfs").join("request.json"))?,
        "redis_request":common::binding(&child.join("redis").join("request.json"))?,
        "service_manifest":manifest["service_manifest"],"service_state":manifest["service_state"],
        "review":manifest["review"],"bootstrap":manifest["bootstrap"],
        "terminal":manifest["terminal"],"tool":manifest["tool"]
    }))
}

fn check_attempt(attempt: &Value, expected: &Value) -> Result<()> {
    check(
        attempt["number"] == 1
            && attempt["stage"] == "storage-target"
            && attempt["mode"] == "reboot-successor"
            && attempt["sources"] == *expected
            && matches!(
                attempt["status"].as_str(),
                Some("running" | "passed" | "failed")
            ),
        "存储后继仅接受唯一服务启动阶段和两份受管请求",
    )
}

pub(super) fn originals(
    backend: &Path,
    child: &Path,
    manifest: &Value,
    attempt: &Value,
    request: &Value,
) -> Result<Vec<PathBuf>> {
    let run = parent(child)?;
    let mut original = Original::read(backend, run)?;
    original.validate(manifest)?;
    let ledger = state::load(child, true)?;
    check_attempt(attempt, &sources(child, manifest)?)?;
    check(
        state::attempts(&ledger)? == std::slice::from_ref(attempt)
            && ledger["manifest"] == state::manifest_binding(child)?
            && document::read(&child.join("manifest.json"))? == *manifest
            && document::read(&original.directory.join("rustfs").join("request.json"))? == *request
            && document::read(&child.join("rustfs").join("request.json"))? == *request,
        "RustFS 接续未绑定唯一原请求、阶段或后继账本",
    )?;
    if attempt["status"] == "running" {
        check(
            manifest["tool"] == common::binding(&std::env::current_exe()?)?,
            "启动控制器不是本次已签控制器映像",
        )?;
    }
    let cache = child.join("redis").join("request.json");
    let mut expected = document::read(&original.directory.join("redis").join("request.json"))?;
    let previous = document::read(&original.directory.join("redis").join("runtime.json"))?;
    expected["previous_identity"] = previous["process"].clone();
    expected["previous_run_id"] = previous["redis"]["run_id"].clone();
    check(
        document::read(&cache)? == expected,
        "并列缓存请求改变原隔离目标或未绑定前驱",
    )?;
    original.files.push(cache);
    actor_files(original.files)
}

// 事故库存和 Plan::hold 仍逐一绑定空日志。actor 收据只接受非空描述符，
// 不能把 0 字节的原日志按常规请求绑定后再在收口时当成非法文件。
fn actor_files(files: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    let mut selected = Vec::new();
    for path in files {
        let meta = std::fs::symlink_metadata(&path)?;
        check(
            meta.is_file() && !super::digest::linked(&meta),
            "中断原件不是普通文件",
        )?;
        if meta.len() > 0 {
            selected.push(path);
        } else {
            check(
                matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some(
                        "stdout.log"
                            | "stderr.log"
                            | "redis.stdout.log"
                            | "redis.stderr.log"
                            | "run-control.guard"
                    )
                ),
                "中断原件含未登记的空文件",
            )?;
        }
    }
    Ok(selected)
}

pub(super) fn owner_binding(child: &Path, owner: &Value) -> Result<Value> {
    identity::validate(owner, child)?;
    export_successor::parent_binding(child, parent(child)?, owner)
}

pub(in crate::recovery::fixture_control::services) fn locked(
    child: &Path,
    owner: &Value,
) -> Result<PathBuf> {
    let run = parent(child)?;
    let (binding, current) = lock::owner_observation(run)?.ok_or("原存储父锁缺失")?;
    check(
        current["identity"] == owner["identity"] && binding == owner_binding(child, owner)?,
        "原服务父锁与后继锁不属于同一精确控制器",
    )?;
    Ok(run.join("run.lock").join("owner.json"))
}

#[cfg(all(test, windows))]
#[path = "../../../../../tests/unit/recovery/fixture_control/services/storage/reboot.rs"]
mod tests;
