//! 原 RustFS 移交后的 Redis 独立接续，在正式执行前核对原账本。
use super::{Context, Runtime};
use crate::Result;
use serde_json::Value;
use std::path::Path;

#[cfg(windows)]
#[path = "restart_redis_handoff/authority.rs"]
mod authority;
#[cfg(windows)]
#[path = "restart_redis_handoff/start.rs"]
mod start;

pub(super) fn run(runtime: &mut dyn Runtime, context: &Context, owner: &Path) -> Result<Value> {
    #[cfg(windows)]
    return start::run(runtime, context, owner);
    #[cfg(not(windows))]
    {
        let _ = (runtime, context, owner);
        Err(super::model::error(
            "h 的移交后 Redis 接续只支持原 Windows 环境",
        ))
    }
}

pub(super) fn status(runtime: &mut dyn Runtime, context: &Context) -> Result<Value> {
    #[cfg(windows)]
    return observe(runtime, context);
    #[cfg(not(windows))]
    {
        let _ = (runtime, context);
        Err(super::model::error(
            "h 的移交后 Redis 接续只支持原 Windows 环境",
        ))
    }
}

#[cfg(windows)]
fn observe(runtime: &mut dyn Runtime, context: &Context) -> Result<Value> {
    context.guard(None)?;
    context.no_unknown()?;
    super::check(
        super::controller(runtime, context)?.is_null(),
        "原夹具账本上仍有服务控制器",
    )?;
    let history = context.history(false)?;
    let moved = &history["retained_redis_successor"];
    let pending = !history["unsettled"].as_array().is_some_and(Vec::is_empty);
    let attempts = super::state::attempts(&context.value["state"])?;
    if attempts.len() >= 31 && authority::storage_successor_present()? {
        return observe_after_storage_restart(runtime, context, moved, pending, attempts);
    }
    let authority = if pending && attempts.len() == 31 {
        authority::read_successor(context, moved)?
    } else {
        authority::read(context)?
    };
    if pending {
        let outcome = start::observe_failed(runtime, context, &authority)?;
        context.guard(None)?;
        return Ok(outcome);
    }
    if attempts.len() == 31
        && !moved.is_null()
        && let Some(outcome) = authority::observe_reboot(runtime, context, &authority, moved)?
    {
        return Ok(outcome);
    }
    if !moved.is_null() {
        if attempts.len() == 30
            && context
                .run
                .join("lifecycle-0030/redis/failed.json")
                .try_exists()?
        {
            let successor = authority::read_successor(context, moved)?;
            let admission = successor.admit(runtime, context)?;
            context.guard(None)?;
            return Ok(serde_json::json!({
                "status":"retained_redis_interruption_observed",
                "owner":context.value["sources"]["state_before"],
                "authority":successor.evidence(),"admission":admission,"remote_writes":0,
            }));
        }
        let services = super::registered(runtime, context, true)?;
        let observed = super::handoff::observe_retired(runtime, &services, false)?;
        authority.check_storage(runtime, context)?;
        context.guard(None)?;
        return Ok(serde_json::json!({
            "status":"retained_redis_running","successor":moved,"services":observed,
            "remote_writes":0,
        }));
    }
    let admission = authority.admit(runtime, context)?;
    context.guard(None)?;
    Ok(serde_json::json!({
        "status":"retained_redis_interruption_observed",
        "owner":context.value["sources"]["state_before"],
        "authority":authority.evidence(),
        "admission":admission,
        "remote_writes":0,
    }))
}

#[cfg(windows)]
fn observe_after_storage_restart(
    runtime: &mut dyn Runtime,
    context: &Context,
    moved: &Value,
    pending: bool,
    attempts: &[Value],
) -> Result<Value> {
    let outcome = match (attempts.len(), pending) {
        (31, false) => {
            let next = authority::read_boot_successor(context, moved)?;
            let admission = next.admit(runtime, context)?;
            serde_json::json!({
                "status":"retained_redis_interruption_observed",
                "owner":context.value["sources"]["state_before"],
                "authority":next.evidence(),"admission":admission,"remote_writes":0,
            })
        }
        (32, true) => {
            let next = authority::read_boot_successor(context, moved)?;
            start::observe_failed(runtime, context, &next)?
        }
        (32, false) => {
            let services = super::registered(runtime, context, true)?;
            let observed = super::handoff::observe_retired(runtime, &services, false)?;
            authority::check_published_storage(runtime, context, moved)?;
            serde_json::json!({
                "status":"retained_redis_running","successor":moved,"services":observed,
                "remote_writes":0,
            })
        }
        _ => return Err("原 h Redis 跨启动状态缺少已登记的相邻阶段".into()),
    };
    context.guard(None)?;
    Ok(outcome)
}
