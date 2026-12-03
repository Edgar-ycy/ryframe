//! 只为原 h 收口后的请求构造选择 R98 存储，启动仍由正式 START 闸门校验。
use std::path::Path;

use serde_json::{Value, json};

use super::{CloneSide, guards, model, rebound, registered};
use crate::{
    Result,
    recovery::{
        clone::native::lifecycle::state,
        source::evidence::reboot_interruption::{authorize_continuation, continuation_start},
    },
};

pub(super) fn select<'a>(
    backend: &Path,
    run: &Path,
    ledger: &'a Value,
    descriptor: &Value,
    source: &mut Value,
    live: bool,
) -> Result<Option<&'a [Value]>> {
    let attempts = state::attempts(ledger)?;
    let prefix = continuation_start(run, attempts)?.map_or(attempts, |(prefix, _)| prefix);
    let Some(authority) = authorize_continuation(backend, run, prefix)? else {
        return Ok(None);
    };
    if descriptor != &authority["registration"] {
        return Err("h 后继请求必须采用原第80步来源登记".into());
    }
    let selected = model(
        "resolve-plan",
        json!({"attempts":attempts,"later":&attempts[80..]}),
    )?;
    let original = &source["storage"]["storage"];
    let (previous, rebind, _) = rebound(
        backend,
        run,
        &selected,
        descriptor,
        original,
        &json!({"phase":"ready"}),
    )?;
    if rebind != authority["rebind"] {
        return Err("h 后继请求必须采用原第83步重绑定".into());
    }
    let current = if live {
        registered::current(backend, run, CloneSide::Target)?
    } else {
        registered::registered(backend, run, CloneSide::Target, None)?
    }
    .ok_or("h 后继请求缺少第98步 RustFS 登记")?;
    if current["attempt"] != 98 || current["restart_result"] != authority["storage"] {
        return Err("h 后继请求选择的 RustFS 不是已登记的第98步".into());
    }
    guards::rebind::live::transition(backend, &json!({"original":previous,"current":current}))?;
    source["storage"]["storage"] = current;
    source["source_rebind"] = rebind;
    // R83 及其之前的操作仍交给原历史模型，只有已封存的 R84–R98 单独消费。
    let closed = prefix.get(83..98).ok_or("h 接续缺少连续的原封存历史")?;
    Ok(Some(closed))
}
