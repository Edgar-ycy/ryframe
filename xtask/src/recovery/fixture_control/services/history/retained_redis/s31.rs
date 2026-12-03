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
#[path = "s31_tests.rs"]
mod tests;
