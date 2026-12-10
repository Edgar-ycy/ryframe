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
#[path = "reboot_interruption/prelaunch_99.rs"]
mod prelaunch_99;

#[cfg(windows)]
pub(in crate::recovery::source::evidence) fn authorize_continuation(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
) -> Result<Option<Value>> {
    if run != Path::new(ledger::RUN) {
        return Ok(None);
    }
    let (original, next) = match attempts {
        [original @ .., failed] if original.len() == 98 && prelaunch_99::failed_start(failed) => {
            prelaunch_99::verify(backend, run, failed)?;
            (original, 100)
        }
        _ => (attempts, 99),
    };
    let Some(mut authority) = continuation::authorize(backend, run, original)? else {
        return Ok(None);
    };
    authority["next_start"] = serde_json::json!(next);
    Ok(Some(authority))
}
#[cfg(windows)]
#[path = "reboot_interruption/windows.rs"]
mod windows;

pub(in crate::recovery::source::evidence) fn is_continuation_runtime(facts: &Value) -> bool {
    #[cfg(windows)]
    return matches!(
        (
            facts["number"].as_u64(),
            facts["receipt"]["generation_id"].as_str()
        ),
        (Some(99), Some("g0099")) | (Some(100), Some("g0100"))
    ) && facts["directory"].as_str().map(Path::new) == Some(Path::new(ledger::RUN));
    #[cfg(not(windows))]
    {
        let _ = facts;
        false
    }
}

/// 从原账本选择唯一接续 START，调用方核验其中第99次的失败封口。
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
    let Some((first, later)) = tail.split_first() else {
        return Ok(None);
    };
    check_start(first, 99)?;
    let (prefix, start, later) = if prelaunch_99::failed_start(first) {
        let Some((next, remaining)) = later.split_first() else {
            return Ok(None);
        };
        check_start(next, 100)?;
        (&attempts[..99], next, remaining)
    } else {
        (prefix, first, later)
    };
    if later
        .iter()
        .any(|row| row["mode"] == "source-generation-start")
    {
        return Err("第97代原账本只接受唯一有效接续 START".into());
    }
    Ok(Some((prefix, start)))
}

#[cfg(windows)]
fn check_start(row: &Value, number: u64) -> Result<()> {
    if row["number"] != number
        || row["stage"] != "seed-runtime"
        || row["mode"] != "source-generation-start"
    {
        return Err("原 h 接续 START 必须是唯一相邻步骤".into());
    }
    Ok(())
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
        facts["receipt"]["generation_id"] = json!("g0100");
        assert!(is_continuation_runtime(&facts));
        facts["number"] = json!(101);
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

    #[test]
    fn h97_selects_100_only_after_the_known_prelaunch_failure() {
        let run = Path::new(ledger::RUN);
        let mut attempts = vec![Value::Null; 98];
        let failed = json!({"number":99,"stage":"seed-runtime","mode":"source-generation-start",
            "status":"failed","error_type":"StageError","result":null,
            "finished_at":"2026-12-03T16:35:05.346806+00:00"});
        attempts.push(failed.clone());
        assert!(continuation_start(run, &attempts).unwrap().is_none());
        let start = json!({"number":100,"stage":"seed-runtime","mode":"source-generation-start",
            "status":"running"});
        attempts.push(start.clone());
        let (prefix, selected) = continuation_start(run, &attempts).unwrap().unwrap();
        assert_eq!(prefix, &attempts[..99]);
        assert_eq!(selected, &start);

        for (field, value) in [
            ("error_type", json!("UnknownWrite")),
            ("result", json!({"operation":"unknown"})),
            ("finished_at", json!("2026-12-04T00:35:05.346806+08:00")),
            ("finished_at", json!("2026-12-03T16:35:06.346806+00:00")),
        ] {
            attempts[98][field] = value;
            assert!(continuation_start(run, &attempts).is_err());
            attempts[98] = failed.clone();
        }
        attempts
            .push(json!({"number":101,"stage":"seed-runtime","mode":"source-generation-start"}));
        assert!(continuation_start(run, &attempts).is_err());
    }
}
