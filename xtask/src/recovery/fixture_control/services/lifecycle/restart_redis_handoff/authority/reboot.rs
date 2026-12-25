//! 只读观察原 R98 与 S31 是否在后一次 Windows 启动前退出。
use super::{
    Authority, BOOT_DRIFT, COPY, Context, Result, Runtime, boot_ticks, check_bound_files,
    check_copy_before_start, common, fixed, history, reboot_process_exited, require, state,
};
use serde_json::{Value, json};
use std::path::Path;

const S31_SHA: &str = "a176a4b1f6ccd3b4de6ea5df929f31c51c246315b2efff17b8ca817628d555db";
const SERVICE_AT_S31: &str = "01148bb938eea387410be930c1eafb7218ef96c6c99fa063cb6ae2771f1309ba";

pub(in super::super) fn observe(
    runtime: &mut dyn Runtime,
    context: &Context,
    authority: &Authority,
    previous: &Value,
) -> Result<Option<Value>> {
    if previous["sha256"] != S31_SHA {
        return Ok(None);
    }
    let (result, published) = fixed(context, &state::result_path(&context.run, 31), S31_SHA)?;
    require(result == *previous, "S31 不是原服务账本登记的结果")?;
    let successor = common::read_bound(&context.backend, &published["successor"], "原 S31 后继")?;
    let admission = common::read_bound(&context.backend, &successor["authority"], "原 S31 准入")?;
    let original_boot = boot_ticks(&admission["admission"]["boot_after"])?;
    let before = runtime.call("host-boot-proof", json!({}))?;
    let boot = boot_ticks(&before)?;
    if boot.abs_diff(original_boot) <= BOOT_DRIFT {
        return Ok(None);
    }
    require(boot > original_boot, "当前 Windows 启动早于原 S31")?;
    let copy = Path::new(COPY);
    let copy_state = common::binding(&copy.join("state.json"))?;
    let service_state = &context.value["sources"]["state_before"];
    check_reboot_copy(context, copy, &copy_state)?;
    require(
        service_state["sha256"] == SERVICE_AT_S31 && !copy.join("run.lock").try_exists()?,
        "跨启动观察需要原 S31 账本和未运行的复制账本",
    )?;
    let redis = history::retained_redis::runtime(&context.run, previous)?;
    let members = [
        &authority.storage_identity,
        &redis["supervisor"],
        &redis["process"],
    ];
    observe_quiet(runtime, authority, &members, boot)?;
    let after = runtime.call("host-boot-proof", json!({}))?;
    let end_boot = boot_ticks(&after)?;
    require(
        end_boot > original_boot && end_boot.abs_diff(boot) <= BOOT_DRIFT,
        "观察期间 Windows 启动证明变化",
    )?;
    observe_quiet(runtime, authority, &members, end_boot)?;
    check_bound_files(context, &authority.evidence)?;
    common::bound_file(&context.backend, previous, "原 S31 结果尾验")?;
    common::bound_file(&context.backend, &copy_state, "复制账本原前像尾验")?;
    check_reboot_copy(context, copy, &copy_state)?;
    context.guard(None)?;
    require(
        !copy.join("run.lock").try_exists()?,
        "复制账本已被其他控制器持有",
    )?;
    Ok(Some(json!({
        "status":"retained_services_host_reboot_observed",
        "owner":service_state,"copy_state":copy_state,"previous_redis":previous,
        "previous_rustfs":authority.evidence["rustfs"],
        "admission":{"boot_before":before,"boot_after":after,"previous_members":members},
        "remote_writes":0,
    })))
}

fn check_reboot_copy(context: &Context, copy: &Path, descriptor: &Value) -> Result<()> {
    if descriptor["sha256"] == super::COPY_AT_S30_EXIT {
        return check_copy_before_start();
    }
    crate::recovery::clone::native::resources::storage::verify_failed_r100(
        &context.backend,
        copy,
        descriptor,
    )
}

fn observe_quiet(
    runtime: &mut dyn Runtime,
    authority: &Authority,
    members: &[&Value; 3],
    boot: u64,
) -> Result<()> {
    for member in members {
        require(
            reboot_process_exited(member, boot)?
                && runtime
                    .call("identity", json!({"pid":member["pid"]}))?
                    .is_null(),
            "跨启动观察要求原 RustFS 和 Redis 成员身份全部确认退出",
        )?;
    }
    for key in ["api_url", "console_url"] {
        common::require_closed_port(
            authority.storage_request[key]
                .as_str()
                .ok_or("原 RustFS 请求缺少端口")?,
        )?;
    }
    common::require_closed_runtime_ports(
        "http://127.0.0.1:24320",
        "http://127.0.0.1:24330/readyz",
    )?;
    require(
        runtime.call("redis-port-closed", json!({"port":24370}))? == true,
        "原 Redis 端口仍被占用",
    )
}
