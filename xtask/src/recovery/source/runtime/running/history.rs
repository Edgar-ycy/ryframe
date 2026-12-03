//! 完整发布后历史先验证证明任务，再解析唯一有效存储代次；不回放历史动作。
use crate::{
    Result,
    cli::CloneSide,
    recovery::clone::native::{
        cache, json as document,
        resources::{common, storage::registered},
        seed::{arm_input::history::Active, protocol::guards},
    },
};
use serde_json::{Value, json};
use std::path::Path;

#[path = "history/cache.rs"]
pub(crate) mod cache_port;
#[path = "history/completed.rs"]
mod completed;
#[path = "history/export.rs"]
mod export;
#[cfg(windows)]
#[path = "history/h97_request.rs"]
mod h97_request;
#[path = "history/lineage.rs"]
pub(in crate::recovery::source::evidence) mod lineage;
#[path = "history/prelaunch.rs"]
pub(in crate::recovery::source::evidence) mod prelaunch;
#[path = "history/reboot.rs"]
pub(in crate::recovery::source::evidence) mod reboot;
#[path = "history/resolution.rs"]
mod resolution;
pub(in crate::recovery::source::evidence) use resolution::source_rebind;
#[path = "history/segment.rs"]
pub(in crate::recovery::source::evidence) mod segment;
pub(in crate::recovery::source::evidence) use segment::restart_request;
#[path = "history/stops.rs"]
mod stops;

pub(in crate::recovery::source::evidence) fn starts(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
) -> Result<Vec<Value>> {
    #[cfg(windows)]
    if let Some((prefix, start)) =
        crate::recovery::source::evidence::reboot_interruption::continuation_start(run, attempts)?
    {
        let authority =
            crate::recovery::source::evidence::reboot_interruption::authorize_continuation(
                backend, run, prefix,
            )?
            .ok_or("h 的接续 START 缺少第97代封存授权")?;
        if authority["next_start"] != start["number"] {
            return Err("h 接续 START 与原账本授权序号不同".into());
        }
        return Ok(vec![start.clone()]);
    }
    prelaunch::starts(backend, run, attempts)
}

pub(in crate::recovery::source::evidence) fn predecessor(
    backend: &Path,
    run: &Path,
    state: &Value,
) -> Result<Value> {
    predecessor_for_arm(backend, run, state, None)
}

pub(in crate::recovery::source::evidence) fn predecessor_for_arm(
    backend: &Path,
    run: &Path,
    state: &Value,
    arm: Option<&Active<'_>>,
) -> Result<Value> {
    predecessor_bound(backend, run, state, false, arm)
}

pub(in crate::recovery::source::evidence) fn predecessor_live(
    backend: &Path,
    run: &Path,
    state: &Value,
) -> Result<Value> {
    let source = predecessor_bound(backend, run, state, true, None)?;
    guards::rebind::live::quiet(
        backend,
        &json!({"registration":source["registration"],"request":source["request"]}),
    )?;
    Ok(source)
}

fn predecessor_bound(
    backend: &Path,
    run: &Path,
    state: &Value,
    live: bool,
    arm: Option<&Active<'_>>,
) -> Result<Value> {
    let selected = super::facts::model("select-rebind", json!({"attempts":state["attempts"]}))?;
    let result = common::read_bound(backend, &selected["record"]["result"], "来源重绑定结果")?;
    let source = cache::binding::source::load(backend, &result["review_successor"])?;
    if source["directory"] != json!(run) {
        return Err("源运行代次不属于同一原复制账本".into());
    }
    resolve_published_storage(
        backend,
        run,
        state,
        &result["source_registration"],
        source,
        live,
        arm,
    )
}

pub(in crate::recovery::source::evidence) fn resolve_published_storage(
    backend: &Path,
    run: &Path,
    state: &Value,
    descriptor: &Value,
    mut source: Value,
    live: bool,
    arm: Option<&Active<'_>>,
) -> Result<Value> {
    #[cfg(windows)]
    if let Some(closed) = h97_request::select(backend, run, state, descriptor, &mut source, live)? {
        if let Some(arm) = arm {
            resolution::verify_retained_arm(backend, run, state, descriptor, closed, arm)?;
        }
        return Ok(source);
    }
    let history = resolution::inspect(backend, run, state, descriptor, arm)?;
    let selected = model(
        "resolve-plan",
        json!({"attempts":state["attempts"],"later":history["later"]}),
    )?;
    let original = &source["storage"]["storage"];
    let (rebound, receipt, registered) = rebound(
        backend,
        run,
        &selected,
        descriptor,
        original,
        &history["segment"],
    )?;
    let segment = if history["segment"].is_null() {
        Value::Null
    } else {
        json!({"storage":history["segment"]["storage"],"phase":history["segment"]["phase"]})
    };
    let mut args = json!({"original":original,"rebound":rebound,
        "registered":registered,"segment":segment,"live":false,"current":null});
    let effective = model("resolve-storage", args.clone())?;
    if live {
        args["live"] = json!(true);
        args["current"] = effective["effective"].clone();
        model("resolve-storage", args.clone())?;
        args["current"] = json!(registered::current(backend, run, CloneSide::Target)?);
        model("resolve-storage", args)?;
    }
    source["storage"]["storage"] = effective["effective"].clone();
    source["source_rebind"] = receipt;
    Ok(source)
}

fn rebound(
    backend: &Path,
    run: &Path,
    selected: &Value,
    descriptor: &Value,
    original: &Value,
    segment: &Value,
) -> Result<(Value, Value, Value)> {
    let record = &selected["record"];
    if record.is_null() {
        return Ok((Value::Null, Value::Null, Value::Null));
    }
    let number = record["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("重绑定序号无效")?;
    let receipt = &record["result"];
    if common::bound_file(backend, receipt, "重绑定结果")?
        != run.join(format!("results/{number:04}.json"))
    {
        return Err("重绑定结果不属于固定 run attempt".into());
    }
    let value = common::read_bound(backend, receipt, "重绑定结果")?;
    guards::rebind_receipt(&json!({"value":value,"descriptor":descriptor,
        "original":original,"prefix":selected["prefix"]}))?;
    common::bound_file(backend, &value["review_successor"], "重绑定审阅后继")?;
    guards::rebind::live::transition(
        backend,
        &json!({"original":original,"current":value["current_storage"]}),
    )?;
    let registered = if segment.is_null() {
        registered::registered(backend, run, CloneSide::Target, None)?.unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    common::bound_file(backend, receipt, "重绑定结果")?;
    Ok((
        value["current_storage"].clone(),
        receipt.clone(),
        registered,
    ))
}

fn model(action: &str, input: Value) -> Result<Value> {
    let result = guards::rebind::dispatch(&json!({"action":action,"input":input}))?;
    if let Some(reason) = result.get("rejected") {
        return Err(document::text(reason, "重绑定拒绝原因")?.to_owned().into());
    }
    Ok(result)
}
