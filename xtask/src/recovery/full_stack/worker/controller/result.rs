//! 在同一控制器预算内收取原启动结果，不重放启动或停止。
use super::super as worker;
use super::{Operation, Pending, archive_completed, guard, operation, process, tree};
use crate::Result;
use serde_json::Value;
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(super) fn finish(
    backend: &Path,
    directory: &Path,
    runtime: &Value,
    source: &str,
    op: &Operation,
    deadline: Instant,
) -> Result<Value> {
    let role = op.role;
    loop {
        worker::check_result_deadline(role, deadline)?;
        if op.path.join("result.json").exists() {
            let held = guard(
                role,
                directory,
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(10)),
            );
            worker::check_result_deadline(role, deadline)?;
            let guard = held?;
            worker::runtime::load(role, backend, directory)?;
            let current_source = operation::source(directory)?;
            worker::check_result_deadline(role, deadline)?;
            if current_source != source {
                return Err(
                    worker::Rejection(format!("{}等待期间来源发生变化", role.label())).into(),
                );
            }
            let current = Operation::read(role, directory, source)?;
            worker::check_result_deadline(role, deadline)?;
            if current.id()? != op.id()? {
                return Err(
                    worker::Rejection(format!("{}等待期间操作发生变化", role.label())).into(),
                );
            }
            let completed = archive_completed(&current);
            worker::check_result_deadline(role, deadline)?;
            let value = match completed {
                Err(error) if error.is::<Pending>() => {
                    drop(guard);
                    thread::sleep(
                        Duration::from_millis(20)
                            .min(deadline.saturating_duration_since(Instant::now())),
                    );
                    continue;
                }
                result => result?,
            };
            guard.check()?;
            worker::check_result_deadline(role, deadline)?;
            if value["outcome"] != "succeeded" {
                return Err(worker::Rejection(format!(
                    "{}启动失败；已保留原始失败收据和完整成员关闭证明",
                    role.label()
                ))
                .into());
            }
            tree::running(directory, runtime, role, &value["identity"])?;
            worker::check_result_deadline(role, deadline)?;
            process::listener(
                &value["identity"],
                runtime[role.ready()].as_str().ok_or("端点无效")?,
            )?;
            worker::check_result_deadline(role, deadline)?;
            return Ok(value);
        }
        #[cfg(windows)]
        if role != worker::role::Role::Frontend {
            check_start_monitor(directory, runtime, op)?;
        }
        thread::sleep(
            Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

#[cfg(windows)]
fn check_start_monitor(directory: &Path, runtime: &Value, op: &Operation) -> Result<()> {
    let role = op.role;
    let id = op.id()?;
    let path = tree::path(directory, role, id, "stopped");
    if !path.try_exists()? {
        return Ok(());
    }
    let failed = operation::read(&path)?;
    if failed["status"] != "failed" {
        return Ok(());
    }
    let registration = tree::read(directory, runtime, role, true)?.ok_or("缺少启动进程树")?;
    if registration["operation_id"] != id {
        return Err("监督失败记录与当前启动操作不匹配".into());
    }
    let ready = operation::read(&tree::path(directory, role, id, "ready"))?;
    super::api_incident::failed_members(role, &registration, &ready, &failed)?;
    // 只提前报告失败，原锁与收据留给事故核验。已发布的结果仍走原收口流程。
    if op.path.join("result.json").try_exists()? {
        return Ok(());
    }
    Err(worker::Rejection(format!(
        "{}成员监督失败；启动结果未确认，保留控制锁，不自动重放",
        role.label()
    ))
    .into())
}
