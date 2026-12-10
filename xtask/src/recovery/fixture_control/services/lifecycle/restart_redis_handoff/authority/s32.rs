//! 原 S31 在新 Windows 启动结束后，Redis 仅接续已受管发布的 R100。
use super::{Authority, COPY, Context, Result, Runtime, SERVICE, common, history, require, state};
use serde_json::{Value, json};
use std::path::Path;

pub(super) const KIND: &str = "h-retained-redis-after-host-reboot";

pub(in super::super) fn storage_successor_present() -> Result<bool> {
    Ok(state::result_path(Path::new(COPY), 100).try_exists()?)
}

pub(in super::super) fn check_published_storage(
    runtime: &mut dyn Runtime,
    context: &Context,
    result: &Value,
) -> Result<()> {
    history::retained_redis::runtime(&context.run, result)?;
    let result = common::read_bound(&context.backend, result, "原 S32 结果")?;
    let successor = common::read_bound(&context.backend, &result["successor"], "原 S32 后继")?;
    let evidence = common::read_bound(&context.backend, &successor["authority"], "原 S32 准入")?;
    let (storage, _) =
        history::retained_redis::s32::verify_inputs(&context.run, &evidence["inputs"])?;
    let request = common::read_bound(&context.backend, &storage["request"], "原 R100 请求")?;
    require(
        runtime.call(
            "storage-running",
            json!({"identity":storage["storage"]["identity"],"request":request}),
        )? == true,
        "S32 发布后原 R100 RustFS 监听未通过核验",
    )
}

pub(in super::super) fn read(context: &Context, previous: &Value) -> Result<Authority> {
    let copy = Path::new(COPY);
    require(
        context.run == Path::new(SERVICE) && !copy.join("run.lock").try_exists()?,
        "S32 只接受原 h 且复制账本没有运行中的控制器",
    )?;
    let copy_state = common::binding(&copy.join("state.json"))?;
    let ledger = state::load(copy, true)?;
    let attempts = state::attempts(&ledger)?;
    let last = attempts.last().ok_or("S32 缺少 R100 存储前驱")?;
    require(
        attempts.len() == 100
            && last["number"] == 100
            && last["stage"] == "storage-target"
            && last["mode"] == "restart"
            && last["status"] == "passed"
            && !copy.join("g0100").try_exists()?
            && !copy.join("g0101").try_exists()?,
        "S32 必须继承唯一 R100 且业务控制器尚未启动",
    )?;
    let evidence = json!({
        "format_version":1,"kind":KIND,"previous":previous,"storage":last["result"],
        "copy_state":copy_state,
    });
    let (storage, redis) = history::retained_redis::s32::verify_inputs(&context.run, &evidence)?;
    let request = common::read_bound(&context.backend, &storage["request"], "S32 原 R100 请求")?;
    common::bound_file(&context.backend, &copy_state, "S32 原复制账本尾验")?;
    Ok(Authority {
        evidence,
        boot: storage["retained_services_reboot"]["admission"]["boot_after"].clone(),
        redis_members: [redis["supervisor"].clone(), redis["process"].clone()],
        storage_identity: storage["storage"]["identity"].clone(),
        storage_request: request,
        interrupted_successor: false,
    })
}

pub(super) fn admit(
    runtime: &mut dyn Runtime,
    context: &Context,
    authority: &Authority,
) -> Result<Value> {
    let (storage, redis) =
        history::retained_redis::s32::verify_inputs(&context.run, &authority.evidence)?;
    let before = runtime.call("host-boot-proof", json!({}))?;
    require_quiet(runtime, &authority.redis_members)?;
    let after = runtime.call("host-boot-proof", json!({}))?;
    require_quiet(runtime, &authority.redis_members)?;
    let admission = json!({"boot_before":before,"boot_after":after,"current_members":[null,null]});
    history::retained_redis::s32::verify_admission(
        &storage["retained_services_reboot"],
        &redis,
        &admission,
    )?;
    Ok(admission)
}

fn require_quiet(runtime: &mut dyn Runtime, members: &[Value; 2]) -> Result<()> {
    for member in members {
        require(
            runtime
                .call("identity", json!({"pid":member["pid"]}))?
                .is_null(),
            "S32 原 Redis 成员尚未确认退出",
        )?;
    }
    common::require_closed_runtime_ports(
        "http://127.0.0.1:24320",
        "http://127.0.0.1:24330/readyz",
    )?;
    require(
        runtime.call("redis-port-closed", json!({"port":24370}))? == true,
        "S32 原 Redis 端口仍被占用",
    )
}
