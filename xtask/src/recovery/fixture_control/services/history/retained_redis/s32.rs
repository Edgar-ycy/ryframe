//! S32 仅消费固定 S31、完整 R100 和同一次 Windows 启动证明。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    bound_at, check, exact, path_is, s31, state, successor_at, verify_marker_authority,
    verify_marker_confirmation, verify_outer_shape, verify_redis,
};
use crate::{
    Result,
    recovery::clone::native::{digest, resources::storage},
};

pub(super) const ATTEMPT: u64 = 32;
const PREVIOUS: &str = "a176a4b1f6ccd3b4de6ea5df929f31c51c246315b2efff17b8ca817628d555db";
const COPY: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\c-wkc61101\wkc61111h-p2-r1-continuous-20261111-r1\clone-run";
const SERVICE: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\r8\.local-tests\g\backend\.local-tests\p\backend\.local-tests\reference-fixture\run-wkc61111h-p2-r1\service-run";
const FIELD: &str = "retained_services_reboot";

pub(super) fn read(run: &Path, outer: &Value) -> Result<Value> {
    verify_outer_shape(run, outer)?;
    let root = run.join("lifecycle-0032");
    let successor = successor_at(run, &root, outer, ATTEMPT)?;
    let authority = bound_at(
        run,
        &successor["authority"],
        &root.join("retained-redis-authority.json"),
    )?;
    let (storage, previous_runtime) = verify_inputs(run, &authority["inputs"])?;
    check(
        authority["inputs"]["previous"] == outer["predecessor"],
        "S32 前驱与授权不同",
    )?;
    let previous = bound_at(run, &outer["predecessor"], &state::result_path(run, 31))?;
    check(
        outer["handoff"] == previous["handoff"]
            && outer["handoff"] == storage["fixture_handoff"]
            && outer["owner"] == storage[FIELD]["owner"],
        "S32 未保留原 S29 RustFS 移交",
    )?;
    let old_root = run.join("lifecycle-0031");
    let old = bound_at(
        run,
        &previous["successor"],
        &old_root.join("retained-redis.json"),
    )?;
    let current = verify_redis(
        run,
        &root.join("redis"),
        &successor["redis"],
        &old_root.join("redis"),
        &old["redis"],
    )?;
    check(
        previous_runtime == old["redis"]["runtime"],
        "S32 原 S31 运行收据不同",
    )?;
    let old_authority = bound_at(
        run,
        &old["authority"],
        &old_root.join("retained-redis-authority.json"),
    )?;
    let contract = digest::plan_hash(&old_authority["markers"])?;
    verify_marker_authority(&authority, &contract)?;
    verify_admission(&storage[FIELD], &previous_runtime, &authority["admission"])?;
    verify_new_members(&current, &authority["admission"])?;
    verify_marker_confirmation(
        run,
        &root,
        &successor,
        &current,
        &contract,
        &outer["remote_writes"],
    )?;
    Ok(current)
}

/// 执行与历史读取共用；只核对直接原件和固定前缀，不调用任何当前服务/存储投影。
pub(in crate::recovery::fixture_control::services) fn verify_inputs(
    run: &Path,
    inputs: &Value,
) -> Result<(Value, Value)> {
    exact(
        inputs,
        &[
            "format_version",
            "kind",
            "previous",
            "storage",
            "copy_state",
        ],
    )?;
    check(
        run == Path::new(SERVICE)
            && inputs["format_version"] == 1
            && inputs["kind"] == "h-retained-redis-after-host-reboot"
            && inputs["previous"]["sha256"] == PREVIOUS,
        "S32 只接受原服务账本和唯一 S31 前驱",
    )?;
    let previous = bound_at(run, &inputs["previous"], &state::result_path(run, 31))?;
    let previous_runtime = s31::read(run, &previous)?;
    let copy = Path::new(COPY);
    let prefix = state::historical(copy, &inputs["copy_state"], true)?;
    check(
        prefix["historical_attempts"] == 100,
        "S32 必须绑定恰好一百步复制前缀",
    )?;
    let attempts = state::attempts(&prefix["state"])?;
    let row = attempts.get(99).ok_or("S32 缺少 R100")?;
    check(
        row["number"] == 100
            && row["stage"] == "storage-target"
            && row["mode"] == "restart"
            && row["status"] == "passed"
            && row["error_type"].is_null()
            && row["result"] == inputs["storage"],
        "S32 没有绑定相邻成功 R100",
    )?;
    let result = bound_at(copy, &inputs["storage"], &state::result_path(copy, 100))?;
    check(
        result["status"] == "storage_restarted"
            && result["side"] == "target"
            && result["attempt"] == 100
            && result["database_calls"] == 0
            && result["object_api_calls"] == 0
            && result["resources_deleted"] == false
            && result["restore_qualified"] == false
            && result["reconciliation_required"] == true
            && result["fixture_handoff"] == previous["handoff"]
            && result[FIELD]["previous_redis"] == inputs["previous"],
        "S32 的 R100 结果没有继承原 S31/S29",
    )?;
    let backend = copy.ancestors().nth(4).ok_or("原复制账本缺少协调根")?;
    storage::verify_retained_h_result(backend, copy, &result)?;
    verify_storage_records(copy, row, &result)?;
    Ok((result, previous_runtime))
}

fn verify_storage_records(copy: &Path, row: &Value, result: &Value) -> Result<()> {
    use crate::recovery::clone::native::resources::common;
    let backend = copy.ancestors().nth(4).ok_or("原复制账本缺少协调根")?;
    let controller = storage::registered::controller_binding(copy, row)?;
    let output = copy.join("storage-target/a0100");
    let observed =
        storage::process::inspect_attempt(backend, &output, &result["request"], &controller, 100)?
            .ok_or("S32 缺少 R100 启动意图和实际进程收据")?;
    check(
        observed["state"] == "recorded"
            && !observed["launch_receipt"].is_null()
            && result["storage"]["identity"] == observed["identity"]
            && result["storage"]["process_receipt"] == observed["process_receipt"]
            && result["storage"]["launch_receipt"] == observed["launch_receipt"],
        "S32 的 R100 实际进程与结果不同",
    )?;
    let request = common::read_bound(backend, &result["request"], "S32 原存储固定请求")?;
    check(
        result["storage"]["sha256"] == request["executable"]["sha256"]
            && result["data_directory"] == request["data_directory"]
            && result["api_url"] == request["api_url"]
            && result["console_url"] == request["console_url"]
            && path_is(&result["ready"]["path"], &output.join("ready.json")),
        "S32 的 R100 物理绑定或就绪位置不同",
    )?;
    let ready = bound_at(copy, &result["ready"], &output.join("ready.json"))?;
    check(
        ready
            == json!({"storage":result["storage"],"request":result["request"],
        "controller":controller,"attempt":100,"listeners":[result["api_url"],result["console_url"]]}),
        "S32 的 R100 就绪没有绑定同一控制器和双监听",
    )
}

/// 两次现场准入必须仍属于 R100 核定的新启动，并证明原 S31 两成员退出。
pub(in crate::recovery::fixture_control::services) fn verify_admission(
    reboot: &Value,
    previous_runtime: &Value,
    admission: &Value,
) -> Result<()> {
    exact(admission, &["boot_before", "boot_after", "current_members"])?;
    check(
        admission["current_members"] == json!([null, null]),
        "S32 原 S31 两成员必须均不存在",
    )?;
    let original = &reboot["admission"];
    let boots = [
        boot(&original["boot_before"])?,
        boot(&original["boot_after"])?,
    ];
    let before = boot(&admission["boot_before"])?;
    let after = boot(&admission["boot_after"])?;
    let previous_observed = ticks(&original["boot_after"])?;
    check(
        reboot["status"] == "retained_services_host_reboot_observed"
            && reboot["remote_writes"] == 0
            && boots.iter().all(|recorded| {
                recorded.abs_diff(before) <= 60 * 10_000_000
                    && recorded.abs_diff(after) <= 60 * 10_000_000
            })
            && before.abs_diff(after) <= 60 * 10_000_000
            && ticks(&admission["boot_before"])? >= previous_observed
            && ticks(&admission["boot_after"])? >= ticks(&admission["boot_before"])?,
        "S32 准入不属于 R100 同一次 Windows 启动或观察倒退",
    )?;
    for (index, role) in ["supervisor", "process"].into_iter().enumerate() {
        let member = &previous_runtime[role];
        check(
            original["previous_members"][index + 1] == *member
                && crate::recovery::source::evidence::reboot_process_exited(member, before)?
                && crate::recovery::source::evidence::reboot_process_exited(member, after)?,
            "S32 原 S31 成员未满足本次重启三百秒余量",
        )?;
    }
    Ok(())
}

fn verify_new_members(current: &Value, admission: &Value) -> Result<()> {
    let after = ticks(&admission["boot_after"])?;
    let latest_boot = boot(&admission["boot_before"])?.max(boot(&admission["boot_after"])?);
    for role in ["supervisor", "process"] {
        let identity = super::validate_process_identity(&current[role])?;
        let started = super::text(&identity, "started")?.parse::<u64>()?;
        check(
            started > after && started > latest_boot,
            "S32 新成员不在本次准入观察之后",
        )?;
    }
    Ok(())
}

fn ticks(proof: &Value) -> Result<u64> {
    proof["observed_ticks"]
        .as_u64()
        .ok_or_else(|| "S32 缺少观察刻度".into())
}

fn boot(proof: &Value) -> Result<u64> {
    #[cfg(windows)]
    return crate::recovery::source::evidence::verify_host_boot_proof(proof);
    #[cfg(not(windows))]
    {
        let _ = proof;
        Err("S32 只接受原 Windows 内核启动证明".into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn boot_sample(boot: u64, uptime: u64) -> Value {
        let seconds = i64::try_from(boot / 10_000_000).unwrap() - 11_644_473_600;
        let nanos = u32::try_from((boot % 10_000_000 / 10) * 1_000).unwrap();
        let time = crate::utc_timestamp::rfc3339_seconds_or_micros_from_order_key((seconds, nanos))
            .unwrap();
        json!({"format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
            "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
            "boot_ticks":boot,"boot_time":time})
    }

    #[test]
    fn s32_admission_binds_both_r100_boot_samples_and_absent_redis_members() {
        let boot = 130_000_000_000_000_000;
        let member = |pid, image| json!({"pid":pid,"started":(boot-4_000_000_000_u64).to_string(),"executable":image});
        let runtime = json!({
            "supervisor":member(4200, "C:/tools/xtask.exe"),
            "process":member(4201, "C:/tools/redis-server.exe"),
        });
        let reboot = json!({"status":"retained_services_host_reboot_observed","remote_writes":0,
            "admission":{"boot_before":boot_sample(boot, 5_000_000_000),
            "boot_after":boot_sample(boot, 6_000_000_000),
            "previous_members":[null,runtime["supervisor"],runtime["process"]]}});
        let good = json!({"boot_before":boot_sample(boot, 7_000_000_000),
            "boot_after":boot_sample(boot, 8_000_000_000),"current_members":[null,null]});
        verify_admission(&reboot, &runtime, &good).unwrap();

        let mut changed = good.clone();
        changed["current_members"][1] = runtime["process"].clone();
        assert!(verify_admission(&reboot, &runtime, &changed).is_err());
        changed = good.clone();
        changed["boot_after"] = boot_sample(boot + 610_000_000, 8_000_000_000);
        assert!(verify_admission(&reboot, &runtime, &changed).is_err());
        changed = good;
        changed["boot_before"] = boot_sample(boot, 5_500_000_000);
        assert!(verify_admission(&reboot, &runtime, &changed).is_err());
    }
}
