//! 核验原 Redis 成员已被 Windows 重启结束，区分重启后的不同创建身份。
use std::path::Path;

use serde_json::Value;

use super::{check, exact, text, validate_process_identity, verify_boot};
use crate::{
    Result,
    recovery::source::evidence::{reboot_process_exited, verify_host_boot_proof},
};

pub(in crate::recovery::fixture_control::services) fn verify(
    original_boot: &Value,
    before: &Value,
    after: &Value,
    original: &[Value; 2],
    current: &[Value; 2],
) -> Result<()> {
    verify_boot(original_boot, before)?;
    verify_boot(original_boot, after)?;
    verify_boot(before, after)?;
    let boot = verify_host_boot_proof(before)?.max(verify_host_boot_proof(after)?);
    let observed = after["observed_ticks"].as_u64().ok_or("缺少内核采集刻度")?;
    check(
        reboot_process_exited(&original[0], boot)? && reboot_process_exited(&original[1], boot)?,
        "原 Redis 成员退出无法由本次 Windows 重启证明",
    )?;
    for (old, live) in original.iter().zip(current) {
        if live.is_null() {
            continue;
        }
        validate_process_identity(live)?;
        let started = text(live, "started")?.parse::<u64>()?;
        let image = image_name(live)?;
        check(
            live["pid"] == old["pid"]
                && started > boot
                && started <= observed
                && !image.eq_ignore_ascii_case(image_name(&original[0])?)
                && !image.eq_ignore_ascii_case(image_name(&original[1])?),
            "原 Redis PID 的当前创建身份或映像未证实属于重启后的其他程序",
        )?;
    }
    Ok(())
}

pub(super) fn verify_saved(
    original_boot: &Value,
    runtime: &Value,
    admission: &Value,
) -> Result<()> {
    exact(admission, &["boot_before", "boot_after", "current_members"])?;
    let current: [Value; 2] = serde_json::from_value(admission["current_members"].clone())?;
    verify(
        original_boot,
        &admission["boot_before"],
        &admission["boot_after"],
        &[runtime["supervisor"].clone(), runtime["process"].clone()],
        &current,
    )
}

fn image_name(value: &Value) -> Result<&str> {
    Path::new(text(value, "executable")?)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "进程映像缺少有效文件名".into())
}
