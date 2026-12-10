//! 只为原 h 收口后的请求构造选择已核定的存储，启动仍由正式 START 闸门校验。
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
    .ok_or("h 后继请求缺少 RustFS 登记")?;
    if current["attempt"] != authority["storage_attempt"]
        || current["restart_result"] != authority["storage"]
    {
        return Err("h 后继请求选择的 RustFS 不属于本次已核定账本".into());
    }
    guards::rebind::live::transition(backend, &json!({"original":previous,"current":current}))?;
    source["storage"]["storage"] = current;
    source["source_rebind"] = rebind;
    Ok(Some(archived_segment(prefix)?))
}

fn archived_segment(prefix: &[Value]) -> Result<&[Value]> {
    // 原 R83 及此前的操作交给原模型，已核定的连续尾段由 ARM 单独消费。
    prefix
        .get(83..)
        .filter(|segment| {
            matches!(segment.len(), 15 | 16)
                || (segment.len() == 17
                    && segment[16]["number"] == 100
                    && segment[16]["stage"] == "storage-target"
                    && segment[16]["mode"] == "restart"
                    && segment[16]["status"] == "passed")
        })
        .ok_or_else(|| "h 接续缺少连续的原封存历史".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_segment_consumes_the_verified_failed_start_before_the_successor() {
        let mut prefix = (1..=98)
            .map(|number| json!({"number":number}))
            .collect::<Vec<_>>();
        let original = archived_segment(&prefix).unwrap();
        assert_eq!(original[0]["number"], 84);
        assert_eq!(original.last().unwrap()["number"], 98);
        let failure = json!({"number":99,"mode":"source-generation-start","status":"failed"});
        prefix.push(failure.clone());
        assert_eq!(archived_segment(&prefix).unwrap().last(), Some(&failure));
        prefix.push(json!({"number":100,"mode":"source-generation-start","status":"passed"}));
        assert!(archived_segment(&prefix).is_err());
    }
}
