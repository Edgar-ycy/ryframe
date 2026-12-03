//! Windows 重启后只闭合 h 第 97 代的来源验证控制区间。
use std::path::Path;

use serde_json::Value;

use crate::{Result, cli::SeedSourceOptions};

#[cfg(windows)]
#[path = "reboot_interruption/continuation.rs"]
mod continuation;
#[cfg(windows)]
#[path = "reboot_interruption/ledger.rs"]
mod ledger;

#[cfg(windows)]
pub(in crate::recovery::source::evidence) fn authorize_continuation(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
) -> Result<Option<Value>> {
    continuation::authorize(backend, run, attempts)
}
#[cfg(windows)]
#[path = "reboot_interruption/windows.rs"]
mod windows;

pub(in crate::recovery::source::evidence) fn is_continuation_runtime(facts: &Value) -> bool {
    #[cfg(windows)]
    return facts["number"] == 99
        && facts["receipt"]["generation_id"] == "g0099"
        && facts["directory"].as_str().map(Path::new) == Some(Path::new(ledger::RUN));
    #[cfg(not(windows))]
    {
        let _ = facts;
        false
    }
}

/// 只在第99次确为唯一接续 START 时，从完整账本选择已归档的前98项。
#[cfg(windows)]
pub(in crate::recovery::source::evidence) fn continuation_start<'a>(
    run: &Path,
    attempts: &'a [Value],
) -> Result<Option<(&'a [Value], &'a Value)>> {
    if run != Path::new(ledger::RUN) {
        return Ok(None);
    }
    let Some((prefix, tail)) = attempts.split_at_checked(98) else {
        return Ok(None);
    };
    let Some((start, later)) = tail.split_first() else {
        return Ok(None);
    };
    if start["number"] != 99
        || start["stage"] != "seed-runtime"
        || start["mode"] != "source-generation-start"
        || later
            .iter()
            .any(|row| row["mode"] == "source-generation-start")
    {
        return Err("第97代原账本只接受唯一第99次接续 START".into());
    }
    Ok(Some((prefix, start)))
}

pub(in crate::recovery) fn run(backend: &Path, options: &SeedSourceOptions) -> Result<Value> {
    #[cfg(windows)]
    return windows::run(backend, options);
    #[cfg(not(windows))]
    {
        let _ = (backend, options);
        Err("h 第 97 代重启收口仅支持原 Windows 环境".into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn h97_authorization_evidence_requires_the_original_ledger_and_generation() {
        let mut facts = json!({"number":99,"directory":ledger::RUN,
            "receipt":{"generation_id":"g0099"}});
        assert!(is_continuation_runtime(&facts));
        facts["receipt"]["generation_id"] = json!("g0097");
        assert!(!is_continuation_runtime(&facts));
        facts["receipt"]["generation_id"] = json!("g0099");
        facts["directory"] = json!("D:/unrelated/clone-run");
        assert!(!is_continuation_runtime(&facts));
        facts["directory"] = json!(ledger::RUN);
        facts["number"] = json!(100);
        assert!(!is_continuation_runtime(&facts));
    }

    #[test]
    fn h97_selects_only_one_adjacent_successor_start() {
        let run = Path::new(ledger::RUN);
        let mut attempts = vec![Value::Null; 98];
        assert!(continuation_start(run, &attempts).unwrap().is_none());

        let start = json!({"number":99,"stage":"seed-runtime","mode":"source-generation-start"});
        attempts.push(start.clone());
        let (prefix, selected) = continuation_start(run, &attempts).unwrap().unwrap();
        assert_eq!(prefix, &attempts[..98]);
        assert_eq!(selected, &start);
        assert!(
            continuation_start(Path::new("unrelated"), &attempts)
                .unwrap()
                .is_none()
        );

        attempts[98]["number"] = json!(100);
        assert!(continuation_start(run, &attempts).is_err());
        attempts[98] = start;
        attempts.push(json!({"number":100,"stage":"seed-runtime","mode":"source-generation-stop"}));
        assert!(continuation_start(run, &attempts).unwrap().is_some());
        attempts[99]["mode"] = json!("source-generation-start");
        assert!(continuation_start(run, &attempts).is_err());
    }
}
