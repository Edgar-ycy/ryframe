//! 原双角色启动已正常收树并生成完整前后像；持锁复核并封存已有记录。
use super::{existing, frame::Frame, observation};
use crate::{
    Result,
    recovery::{
        clone::native::{
            json as document,
            resources::common,
            seed::protocol::guards::rebind::live,
            target_verify::{
                redis::{self, Client},
                storage::StorageInputs,
            },
        },
        source::evidence::running::history::prelaunch::{self, dual_closed},
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(super) fn applies(run: &Path, prefix: &[Value]) -> bool {
    dual_closed::candidate(prefix)
        || (run.ends_with(Path::new("wkc61111h-p2-r1-continuous-20261111-r1").join("clone-run"))
            && prefix.last().is_some_and(dual_closed::reserved_start))
}

pub(super) fn preflight(
    backend: &Path,
    run: &Path,
    prefix: &[Value],
    number: u64,
    request: &Path,
) -> Result<()> {
    let request = common::binding(request)?;
    let archive = prelaunch::closed(backend, run, prefix)?;
    let original = dual_closed::load(backend, run, prefix, number, &request, &archive)?;
    dual_closed::require_stopped(backend, &original.start, &original.proof)?;
    Ok(())
}

pub(super) fn run(frame: &Frame<'_>, request: &Path) -> Result<Value> {
    let descriptor = common::binding(request)?;
    frame.checkpoint()?;
    let archive = prelaunch::closed(frame.backend, frame.run, &frame.prefix)?;
    let original = dual_closed::load(
        frame.backend,
        frame.run,
        &frame.prefix,
        frame.number,
        &descriptor,
        &archive,
    )?;
    if frame.source() != &original.start["sources"]
        || frame.verifier_stopped()? != json!({"status":"not_started","process":null})
    {
        return Err("双角色封存的协调源码或原验收生产者边界不同".into());
    }
    let facts = existing::unpublished(frame, &original.start, &descriptor)?;
    if common::read_bound(frame.backend, &original.runtime, "双角色封存运行合同")?
        != facts["runtime"]
    {
        return Err("双角色封存的原运行合同变化".into());
    }
    live_checkpoint(frame, &original, &facts)?;
    let receipt = prelaunch::dual_receipt(
        &frame.prefix,
        frame.source(),
        &descriptor,
        &facts["request"],
        &original,
    )?;
    for binding in [
        &descriptor,
        &original.before,
        &original.after,
        &original.runtime,
    ] {
        common::bound_file(frame.backend, binding, "双角色封存固定证据")?;
    }
    live_checkpoint(frame, &original, &facts)?;
    Ok(receipt)
}

fn live_checkpoint(
    frame: &Frame<'_>,
    original: &dual_closed::Original,
    facts: &Value,
) -> Result<()> {
    frame.checkpoint()?;
    dual_closed::require_stopped(frame.backend, &original.start, &original.proof)?;
    let source = &facts["source"];
    let request = &facts["request"];
    let config = Path::new(document::text(
        &facts["runtime"]["api_config_dir"],
        "原 API 配置",
    )?);
    observation::physical(
        frame.backend,
        frame.run,
        request,
        source,
        &facts["selected"],
        config,
    )?;
    live::quiet(
        frame.backend,
        &json!({"registration":source["registration"],"request":source["request"]}),
    )?;
    common::require_closed_runtime_ports(
        document::text(&facts["selected"]["api_url"], "原 API 地址")?,
        document::text(&facts["runtime"]["worker_ready_url"], "原 Worker 地址")?,
    )?;
    redis_identity(frame.backend, facts, &original.image["storage"]["redis"])?;
    frame.checkpoint()
}

fn redis_identity(backend: &Path, facts: &Value, redis: &Value) -> Result<()> {
    let environment: BTreeMap<String, String> =
        serde_json::from_value(facts["environment"]["environment"].clone())
            .map_err(|_| "原配置环境必须为字符串映射")?;
    let inputs = StorageInputs {
        backend,
        request: &facts["source"]["seed_target"],
        environment: &environment,
        observation_dir: Path::new(document::text(&facts["output"], "原观察目录")?),
    };
    let mut client = Client::authenticated(&inputs, redis)?;
    if !redis::info_matches(redis, &client.transaction_command(&["INFO", "server"])?)? {
        return Err("双角色封存的 Redis 实际进程或运行代次不同".into());
    }
    #[cfg(windows)]
    client.recheck_windows_peer()?;
    Ok(())
}
