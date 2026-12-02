//! 只为原 h 收口后的请求构造选择 R98 存储，启动仍由正式 START 闸门校验。
use std::path::Path;

use serde_json::{Value, json};

use super::{CloneSide, guards, model, rebound, registered};
use crate::{
    Result,
    recovery::{
        clone::native::lifecycle::state,
        source::evidence::reboot_interruption::authorize_continuation,
    },
};

pub(super) fn select(
    backend: &Path,
    run: &Path,
    ledger: &Value,
    descriptor: &Value,
    source: &mut Value,
    live: bool,
) -> Result<bool> {
    let attempts = state::attempts(ledger)?;
    let Some(authority) = authorize_continuation(backend, run, attempts)? else {
        return Ok(false);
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
    Ok(true)
}
