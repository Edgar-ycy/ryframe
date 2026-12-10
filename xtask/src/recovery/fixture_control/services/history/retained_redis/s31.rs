//! 只接受原 S30 失败后在同一 Windows 启动下登记的唯一 Redis 后继。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    S30, binding, bound_at, check, exact, read_successor, state, successor_at,
    verify_marker_authority, verify_marker_confirmation, verify_outer_shape, verify_redis,
};
use crate::Result;

pub(super) const ATTEMPT: u64 = 31;
const PREVIOUS: &str = "080d1e20a485086aac8d47be7d6575f1b5acff4bee814ca7e2c3a12fd6a35e2d";
const FAILURE: &str = "74af163f6bc74ae8909e6b2e744d0bc7998563859b4acf90c5a1cdc2b7b89b26";

#[cfg(windows)]
pub(in crate::recovery) fn s30_interruption(run: &Path, previous: &Value) -> Result<Value> {
    let (_, original) = previous_s30(run, previous)?;
    interruption(run, previous, &original)
}

pub(super) fn read(run: &Path, outer: &Value) -> Result<Value> {
    verify_outer_shape(run, outer)?;
    let previous = &outer["predecessor"];
    let (published, original) = previous_s30(run, previous)?;
    check(
        outer["handoff"] == published["handoff"],
        "S31 没有保留 S30 的原 RustFS 移交",
    )?;
    let root = run.join("lifecycle-0031");
    let successor = successor_at(run, &root, outer, ATTEMPT)?;
    let current = verify_redis(
        run,
        &root.join("redis"),
        &successor["redis"],
        &run.join("lifecycle-0030").join("redis"),
        &original.record["redis"],
    )?;
    let authority = bound_at(
        run,
        &successor["authority"],
        &root.join("retained-redis-authority.json"),
    )?;
    verify_marker_authority(&authority, &original.contract)?;
    check(
        authority["inputs"] == interruption(run, previous, &original)?,
        "S31 授权没有绑定唯一原 S30 中断及授权输入",
    )?;
    verify_admission(&original, &authority["admission"])?;
    verify_marker_confirmation(
        run,
        &root,
        &successor,
        &current,
        &original.contract,
        &outer["remote_writes"],
    )?;
    Ok(current)
}

fn previous_s30(run: &Path, previous: &Value) -> Result<(Value, S30)> {
    check(previous["sha256"] == PREVIOUS, "S31 只接受原 S30 成功收据")?;
    let outer = bound_at(run, previous, &state::result_path(run, super::ATTEMPT))?;
    let original = read_successor(run, &outer)?;
    Ok((outer, original))
}

fn interruption(run: &Path, previous: &Value, original: &S30) -> Result<Value> {
    let path = run.join("lifecycle-0030").join("redis").join("failed.json");
    let failure = binding(&path)?;
    check(
        failure["sha256"] == FAILURE,
        "S31 只接受原 S30 的未完成清理失败原件",
    )?;
    verify_failure(&bound_at(run, &failure, &path)?, &original.runtime)?;
    Ok(json!({
        "format_version":1,
        "kind":"h-retained-redis-s30-interruption",
        "original_authority":original.authority["inputs"],
        "previous":previous,
        "failure":failure,
    }))
}

fn verify_failure(value: &Value, runtime: &Value) -> Result<()> {
    exact(
        value,
        &[
            "launch",
            "supervisor",
            "spawn_attempted",
            "cleanup_completed",
        ],
    )?;
    check(
        value["spawn_attempted"] == true
            && value["cleanup_completed"] == false
            && value["launch"] == runtime["launch"]
            && value["supervisor"] == runtime["supervisor"],
        "S31 的失败原件未证明同一已启动 S30 清理未完成",
    )
}

fn verify_admission(original: &S30, admission: &Value) -> Result<()> {
    #[cfg(windows)]
    return verify_s31_admission(
        &original.authority["admission"]["boot_after"],
        &[
            original.runtime["supervisor"].clone(),
            original.runtime["process"].clone(),
        ],
        admission,
    );
    #[cfg(not(windows))]
    {
        let _ = (original, admission);
        Err("S31 只接受已登记 Windows 内核启动证明".into())
    }
}

#[cfg(windows)]
pub(in crate::recovery) fn verify_s31_admission(
    old_boot: &Value,
    original: &[Value; 2],
    admission: &Value,
) -> Result<()> {
    use super::{text, validate_process_identity, verify_boot};
    use crate::recovery::source::evidence::verify_host_boot_proof;

    exact(admission, &["boot_before", "boot_after", "current_members"])?;
    check(
        admission["current_members"] == json!([null, null]),
        "S31 要求原 S30 两个登记 PID 均确认不存在",
    )?;
    let before = &admission["boot_before"];
    let after = &admission["boot_after"];
    verify_boot(old_boot, before)?;
    verify_boot(old_boot, after)?;
    verify_boot(before, after)?;
    let boot = verify_host_boot_proof(old_boot)?
        .max(verify_host_boot_proof(before)?)
        .max(verify_host_boot_proof(after)?);
    let observed = after["observed_ticks"]
        .as_u64()
        .ok_or("S31 缺少主机采集刻度")?;
    for member in original {
        validate_process_identity(member)?;
        let started = text(member, "started")?.parse::<u64>()?;
        check(
            started > boot && started <= observed,
            "S30 原成员创建刻度不在 S31 的同一开机观察窗口",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s31_refuses_any_predecessor_other_than_the_original_s30() {
        let run = tempfile::tempdir().unwrap();
        let path = state::result_path(run.path(), super::super::ATTEMPT);
        let wrong = json!({"path":path,"bytes":1,"sha256":"a".repeat(64)});
        assert_eq!(
            previous_s30(run.path(), &wrong).err().unwrap().to_string(),
            "S31 只接受原 S30 成功收据"
        );
        let foreign = json!({"path":run.path().join("foreign.json"),"bytes":1,"sha256":PREVIOUS});
        assert!(previous_s30(run.path(), &foreign).is_err());
    }

    #[test]
    fn s31_requires_unfinished_cleanup_of_the_same_s30_launch_and_supervisor() {
        let runtime = json!({
            "launch":{"path":"original","bytes":1,"sha256":"a".repeat(64)},
            "supervisor":{"pid":12,"started":"1234","executable":"original"}
        });
        let failure = json!({
            "launch":runtime["launch"],"supervisor":runtime["supervisor"],
            "spawn_attempted":true,"cleanup_completed":false
        });
        verify_failure(&failure, &runtime).unwrap();
        for (field, replacement) in [
            ("launch", json!({"path":"foreign"})),
            ("supervisor", json!({"pid":13})),
            ("spawn_attempted", json!(false)),
            ("cleanup_completed", json!(true)),
            ("cleanup_completed", json!("false")),
            ("exited", json!(true)),
        ] {
            let mut changed = failure.clone();
            changed[field] = replacement;
            assert!(verify_failure(&changed, &runtime).is_err(), "{field}");
        }
    }

    #[cfg(windows)]
    fn boot_record(boot: u64, uptime: u64) -> Value {
        let seconds = i64::try_from(boot / 10_000_000).unwrap() - 11_644_473_600;
        let nanos = u32::try_from((boot % 10_000_000 / 10) * 1_000).unwrap();
        let encoded =
            crate::utc_timestamp::rfc3339_seconds_or_micros_from_order_key((seconds, nanos))
                .unwrap();
        json!({
            "format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
            "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
            "boot_ticks":boot,"boot_time":encoded
        })
    }

    #[cfg(windows)]
    #[test]
    fn s31_admission_requires_two_absent_members_created_on_the_same_boot() {
        let boot = 130_000_000_000_000_019;
        let old = boot_record(boot, 1_000_000_000);
        let original = [
            json!({"pid":12,"started":(boot+2_000_000_000).to_string(),"executable":"C:/supervisor.exe"}),
            json!({"pid":13,"started":(boot+2_000_000_010).to_string(),"executable":"C:/redis.exe"}),
        ];
        let proof = json!({
            "boot_before":boot_record(boot+100, 5_000_000_000),
            "boot_after":boot_record(boot+200, 6_000_000_000),
            "current_members":[null,null]
        });
        verify_s31_admission(&old, &original, &proof).unwrap();
        for recorded in [
            json!([original[0], null]),
            json!([null, original[1]]),
            json!([null]),
            json!([null, null, null]),
        ] {
            let mut changed = proof.clone();
            changed["current_members"] = recorded;
            assert!(verify_s31_admission(&old, &original, &changed).is_err());
        }
        for field in ["boot_before", "boot_after"] {
            let mut changed = proof.clone();
            changed[field] = boot_record(boot + 600_000_001, 7_000_000_000);
            assert!(verify_s31_admission(&old, &original, &changed).is_err());
        }
        let mut divergent_pair = proof.clone();
        divergent_pair["boot_before"] = boot_record(boot - 600_000_000, 5_000_000_000);
        divergent_pair["boot_after"] = boot_record(boot + 600_000_000, 6_000_000_000);
        assert!(verify_s31_admission(&old, &original, &divergent_pair).is_err());
        for started in [boot, boot + 200, boot + 6_000_000_201] {
            let mut changed = original.clone();
            changed[1]["started"] = json!(started.to_string());
            assert!(verify_s31_admission(&old, &changed, &proof).is_err());
        }
    }
}
