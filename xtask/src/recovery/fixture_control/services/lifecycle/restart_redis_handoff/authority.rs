//! h 原 Redis 代次的只读接续权威；不启动服务，也不证明易失会话已经保留。
use super::super::{Context, Runtime, model};
use crate::{
    Result,
    recovery::{
        clone::native::{digest, json as document, lifecycle::state, resources::common},
        fixture_control::services::history,
        source::evidence::reboot_process_exited,
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[path = "authority/reboot.rs"]
mod reboot;
pub(super) use reboot::observe as observe_reboot;
#[path = "authority/s32.rs"]
mod s32;
pub(super) use s32::{
    check_published_storage, read as read_boot_successor, storage_successor_present,
};

const COPY: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\c-wkc61101\wkc61111h-p2-r1-continuous-20261111-r1\clone-run";
const SERVICE: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\r8\.local-tests\g\backend\.local-tests\p\backend\.local-tests\reference-fixture\run-wkc61111h-p2-r1\service-run";
const REDIS_SHA: &str = "31348214014132c902d60977b8b2f4ae6abe50aeb006c2304b709c12a13434a0";
const HANDOFF_SHA: &str = "5ce7475e033702e6829164e0d4733940faccaca96c4348d5948eecda79df2b45";
const RUSTFS_SHA: &str = "4870a42dc79f4d394327ea29897893e3bb374c29e0ab6be1184c3ab9eb348af8";
const INTERRUPTION_SHA: &str = "9f7427ba1efb5d00efee29bb11b3b0e44fd0851501d1213a9151605f947ff567";
const PREFIX_SHA: &str = "981139260bb99bf48fbdddbd4930d43d4f07d00e332d3fc8cf9c08027a18fe8d";
const START_SHA: &str = "050860e4ce8c88756b45e9d129a41df31d8903ddea7b1ef6ac6bb67c1f753acc";
const OWNER_SHA: &str = "f92df27b74f9d9db37bb93a396602185156e7144fdf4a62309c5d369489b90cc";
const REQUEST_SHA: &str = "70b625d793badd10f379ef4180c79ea212811a1700e42318a7a6e1e9689d54c0";
const COPY_AT_S30_EXIT: &str = "95e7acd6d8dd5ec2fd90f5d5f161e586f2771ac956415ea100a7869bd456435d";
const BOOT_DRIFT: u64 = 60 * 10_000_000;

pub(super) struct Authority {
    evidence: Value,
    boot: Value,
    redis_members: [Value; 2],
    storage_identity: Value,
    storage_request: Value,
    interrupted_successor: bool,
}

/// 历史重读只访问原文件与账本，不查询主机进程、监听或服务。
pub(super) fn read(context: &Context) -> Result<Authority> {
    require(
        context.run == Path::new(SERVICE),
        "Redis 接续不属于原 h 服务账本",
    )?;
    let copy = Path::new(COPY);
    let (redis_binding, redis) = fixed(context, &state::result_path(&context.run, 28), REDIS_SHA)?;
    let (handoff_binding, handoff) =
        fixed(context, &state::result_path(&context.run, 29), HANDOFF_SHA)?;
    let (rustfs_binding, rustfs) = fixed(context, &state::result_path(copy, 98), RUSTFS_SHA)?;
    let interruption_path = copy
        .join("g0097")
        .join("reboot-interruption")
        .join("intent.json");
    let (interruption_binding, interruption) =
        fixed(context, &interruption_path, INTERRUPTION_SHA)?;
    let inputs = &interruption["inputs"];
    require(
        interruption["format_version"] == 1
            && interruption["kind"] == "h97-source-verification-reboot-interruption"
            && inputs["state"]["sha256"] == PREFIX_SHA
            && inputs["start"]["sha256"] == START_SHA,
        "Redis 接续缺少原第97代已归档收口和精确账本前缀",
    )?;
    check_registered_history(
        context,
        inputs,
        &redis_binding,
        &handoff_binding,
        &rustfs_binding,
    )
    .map_err(|error| stage_error(error, "无法核对原复制和夹具账本前缀"))?;
    let archive = archive_owner(context, &interruption)
        .map_err(|error| stage_error(error, "无法核对第97代归档运行锁和原owner"))?;
    let generation = history::evidence::restart_generation(&context.run, &redis_binding)
        .map_err(|error| stage_error(error, "无法核对原第28代Redis登记"))?;
    let (request_binding, request) = fixed(
        context,
        &copy.join("storage-target").join("request.json"),
        REQUEST_SHA,
    )?;
    let original_rustfs = common::read_bound(
        &context.backend,
        &generation["rustfs"]["request"],
        "原夹具RustFS请求",
    )?;
    check_storage_record(&rustfs, &request, &original_rustfs, &handoff_binding)?;
    let redis_members = original_redis_members(context, &generation, &interruption["host_boot"])
        .map_err(|error| stage_error(error, "无法核对原Redis请求或历史进程身份"))?;
    require(
        redis["status"] == "redis_restarted"
            && handoff["status"] == "rustfs_handed_off"
            && rustfs["request"] == request_binding
            && Path::new(document::text(
                &handoff["copy_state"]["path"],
                "原移交接收账本",
            )?) == copy.join("state.json"),
        "原Redis重启或RustFS移交没有绑定同一复制账本",
    )?;
    let evidence = json!({"format_version":1,"kind":"h-redis-handoff-authority",
        "redis_generation":redis_binding,"redis_generation_proof":redis["generation"],
        "handoff":handoff_binding,"interruption":interruption_binding,
        "copy_prefix":inputs["state"],"source_generation":inputs["start"],
        "archive_owner":archive,"rustfs":rustfs_binding,"storage_request":request_binding,
        "rustfs_ready":rustfs["ready"],"rustfs_launch":rustfs["storage"]["launch_receipt"],
        "rustfs_process":rustfs["storage"]["process_receipt"],
        "original_rustfs_request":generation["rustfs"]["request"],
        "original_redis_request":generation["redis"]["request"]});
    check_bound_files(context, &evidence)?;
    Ok(Authority {
        evidence,
        boot: interruption["host_boot"].clone(),
        redis_members,
        storage_identity: rustfs["storage"]["identity"].clone(),
        storage_request: request,
        interrupted_successor: false,
    })
}

pub(super) fn read_successor(context: &Context, previous: &Value) -> Result<Authority> {
    let mut authority = read(context)?;
    let evidence = history::retained_redis::s30_interruption(&context.run, previous)?;
    require(
        evidence["original_authority"] == authority.evidence,
        "S30失败接续未继承已登记的原移交权威",
    )?;
    let runtime = history::retained_redis::runtime(&context.run, previous)?;
    authority.redis_members = [runtime["supervisor"].clone(), runtime["process"].clone()];
    let previous = common::read_bound(&context.backend, previous, "原 S30 外层结果")?;
    let successor = common::read_bound(&context.backend, &previous["successor"], "原 S30 后继")?;
    let registered = common::read_bound(&context.backend, &successor["authority"], "原 S30 准入")?;
    authority.boot = registered["admission"]["boot_after"].clone();
    authority.evidence = evidence;
    authority.interrupted_successor = true;
    Ok(authority)
}

pub(super) fn verify_saved(context: &Context, evidence: &Value) -> Result<()> {
    let authority = match evidence["kind"].as_str() {
        Some("h-retained-redis-s30-interruption") => {
            read_successor(context, &evidence["previous"])?
        }
        Some(s32::KIND) => read_boot_successor(context, &evidence["previous"])?,
        _ => read(context)?,
    };
    require(
        authority.evidence == *evidence,
        "已保存Redis接续权威或原件绑定变化",
    )
}

impl Authority {
    pub(super) fn evidence(&self) -> Value {
        self.evidence.clone()
    }

    /// 仅用于新Redis启动前的准入；启动后调用方改用check_storage。
    pub(super) fn admit(&self, runtime: &mut dyn Runtime, context: &Context) -> Result<Value> {
        self.check_storage(runtime, context)?;
        let proof = if self.evidence["kind"] == s32::KIND {
            s32::admit(runtime, context, self)
        } else if self.interrupted_successor {
            live_successor_admission(runtime, self)
        } else {
            live_admission(runtime, self)
        }
        .map_err(|error| stage_error(error, "无法核对当前内核、原Redis退出和端口状态"))?;
        self.check_storage(runtime, context)?;
        Ok(proof)
    }

    /// 启动后仍核原存储代次和固定历史，不要求新 Redis 端口空闲。
    pub(super) fn check_storage(&self, runtime: &mut dyn Runtime, context: &Context) -> Result<()> {
        verify_saved(context, &self.evidence)?;
        if self.interrupted_successor {
            check_copy_before_start()?;
        }
        check_running_storage(runtime, self)
            .map_err(|error| stage_error(error, "无法核对原 RustFS 实时进程、命令或监听"))?;
        verify_saved(context, &self.evidence)
    }
}

fn check_copy_before_start() -> Result<()> {
    let copy = Path::new(COPY);
    require(
        common::binding(&copy.join("state.json"))?["sha256"] == COPY_AT_S30_EXIT
            && !copy.join("g0099").try_exists()?
            && !copy.join("g0100").try_exists()?,
        "S30退出后原复制账本或无业务启动的边界已变化",
    )
}

fn live_successor_admission(runtime: &mut dyn Runtime, authority: &Authority) -> Result<Value> {
    let before = runtime.call("host-boot-proof", json!({}))?;
    let boot = boot_ticks(&authority.boot)?;
    require(
        boot_ticks(&before)?.abs_diff(boot) <= BOOT_DRIFT,
        "S30失败后的实际主机启动不同于已登记的S30",
    )?;
    let mut current = [Value::Null, Value::Null];
    for (observed, member) in current.iter_mut().zip(&authority.redis_members) {
        *observed = runtime.call("identity", json!({"pid":member["pid"]}))?;
    }
    common::require_closed_runtime_ports(
        "http://127.0.0.1:24320",
        "http://127.0.0.1:24330/readyz",
    )?;
    require(
        runtime.call("redis-port-closed", json!({"port":24370}))? == true,
        "S30 Redis端口仍被监听，禁止接续",
    )?;
    let after = runtime.call("host-boot-proof", json!({}))?;
    history::retained_redis::verify_s31_admission(
        &authority.boot,
        &authority.redis_members,
        &json!({"boot_before":before,"boot_after":after,"current_members":current}),
    )?;
    Ok(json!({"boot_before":before,"boot_after":after,"current_members":current}))
}

struct Records {
    service: Value,
    copy: Value,
    prefix_count: u64,
    start: Value,
    redis: Value,
    handoff: Value,
    rustfs: Value,
    unstarted_storage_attempt: Option<u64>,
}

fn check_registered_history(
    context: &Context,
    inputs: &Value,
    redis: &Value,
    handoff: &Value,
    rustfs: &Value,
) -> Result<()> {
    let historical = state::historical(Path::new(COPY), &inputs["state"], true)?;
    let copies = state::attempts(&historical["state"])?;
    let unstarted_storage_attempt = if copies.len() == 100
        && copies[99]["stage"] == "storage-target"
        && copies[99]["status"] == "failed"
    {
        crate::recovery::clone::native::resources::storage::verify_failed_r100(
            &context.backend,
            Path::new(COPY),
            &historical["current"],
        )?;
        Some(100)
    } else {
        None
    };
    check_history(&Records {
        service: state::load(&context.run, true)?,
        copy: historical["state"].clone(),
        prefix_count: historical["historical_attempts"]
            .as_u64()
            .ok_or("历史前缀计数缺失")?,
        start: inputs["start"].clone(),
        redis: redis.clone(),
        handoff: handoff.clone(),
        rustfs: rustfs.clone(),
        unstarted_storage_attempt,
    })
}

fn check_history(records: &Records) -> Result<()> {
    let services = state::attempts(&records.service)?;
    let copies = state::attempts(&records.copy)?;
    require(
        records.prefix_count == 97 && copies.len() >= 98 && services.len() >= 29,
        "Redis接续必须继承原97项前缀、原28/29和已完成的98存储代次",
    )?;
    for (record, number, stage, mode, result) in [
        (
            &services[27],
            28,
            "fixture-services",
            "restart-redis",
            &records.redis,
        ),
        (
            &services[28],
            29,
            "fixture-services",
            "handoff-rustfs",
            &records.handoff,
        ),
        (
            &copies[96],
            97,
            "seed-runtime",
            "source-generation-start",
            &records.start,
        ),
        (
            &copies[97],
            98,
            "storage-target",
            "restart",
            &records.rustfs,
        ),
    ] {
        require(
            record["number"] == number
                && record["stage"] == stage
                && record["mode"] == mode
                && record["status"] == "passed"
                && record["error_type"].is_null()
                && record["result"] == *result,
            "Redis接续的固定阶段、模式、状态或结果绑定不同",
        )?;
    }
    require(
        !copies[98..].iter().any(|row| {
            row["stage"] == "storage-target"
                && row["number"].as_u64() != records.unstarted_storage_attempt
        }),
        "R98之后存在另一存储阶段，不能继续采用旧RustFS代次",
    )
}

fn check_storage_record(
    result: &Value,
    request: &Value,
    original: &Value,
    handoff: &Value,
) -> Result<()> {
    common::validate_process_identity(&result["storage"]["identity"])?;
    require(
        result["status"] == "storage_restarted"
            && result["attempt"] == 98
            && result["side"] == "target"
            && result["ready"].is_object()
            && result["reconciliation_required"] == true
            && result["resources_deleted"] == false
            && result["restore_qualified"] == false
            && result["database_calls"] == 0
            && result["object_api_calls"] == 0
            && result["storage"]["identity"]["pid"] == 27756
            && result["fixture_handoff"] == *handoff
            && result["data_directory"] == request["data_directory"]
            && request["data_directory"] == original["data_directory"]
            && result["api_url"] == "http://127.0.0.1:24360"
            && result["console_url"] == "http://127.0.0.1:24361"
            && result["api_url"] == request["api_url"]
            && result["console_url"] == request["console_url"],
        "R98没有保持原RustFS移交、双端口、数据目录或准确进程登记",
    )
}

fn check_redis_record(runtime: &Value, members: &[Value; 2], proof: &Value) -> Result<()> {
    let boot = boot_ticks(proof)?;
    require(
        runtime["format_version"] == 3
            && runtime["redis"]["platform"] == "windows"
            && runtime["redis"]["port"] == 24370
            && runtime["redis"]["pid"] == members[1]["pid"]
            && runtime["redis"]["started"] == members[1]["started"]
            && document::text(&runtime["redis"]["executable"], "原Redis配置映像")?
                .replace('\\', "/")
                .eq_ignore_ascii_case(
                    &document::text(&members[1]["executable"], "原Redis内核映像")?
                        .replace('\\', "/"),
                ),
        "Redis接续仅接受原Windows第28代和原端口",
    )?;
    for identity in members {
        common::validate_process_identity(identity)?;
        require(
            reboot_process_exited(identity, boot)?,
            "原Redis成员不在内核重启之前",
        )?;
    }
    require(
        members[0]["pid"] != members[1]["pid"],
        "原Redis两成员身份不独立",
    )
}

fn original_redis_members(
    context: &Context,
    generation: &Value,
    proof: &Value,
) -> Result<[Value; 2]> {
    let old = &generation["redis"]["runtime"];
    let request = common::read_bound(
        &context.backend,
        &generation["redis"]["request"],
        "原第28代Redis请求",
    )?;
    require(
        old["request_sha256"] == digest::plan_hash(&request)?
            && old["redis"]["tool"] == request["tool"]
            && old["redis"]["port"] == request["port"],
        "原Redis运行收据的规范请求摘要、工具或端口不同",
    )?;
    let members = [old["supervisor"].clone(), old["process"].clone()];
    check_redis_record(old, &members, proof)?;
    Ok(members)
}

fn live_admission(runtime: &mut dyn Runtime, authority: &Authority) -> Result<Value> {
    let proof = runtime.call("host-boot-proof", json!({}))?;
    require(
        boot_ticks(&proof)?.abs_diff(boot_ticks(&authority.boot)?) <= BOOT_DRIFT,
        "Redis接续当前内核启动与第97代收口不同",
    )?;
    let [supervisor, redis] = &authority.redis_members;
    let current = [
        runtime.call("identity", json!({"pid":supervisor["pid"]}))?,
        runtime.call("identity", json!({"pid":redis["pid"]}))?,
    ];
    history::retained_redis::admission::verify(
        &authority.boot,
        &proof,
        &proof,
        &authority.redis_members,
        &current,
    )
    .map_err(|_| model::error("原Redis PID 未证实已退出或由重启后的其他程序复用"))?;
    require(
        runtime.call("redis-port-closed", json!({"port":24370}))? == true,
        "原Redis端口没有明确空闲，禁止启动后继",
    )?;
    let after = runtime.call("host-boot-proof", json!({}))?;
    require(
        boot_ticks(&after)?.abs_diff(boot_ticks(&proof)?) <= BOOT_DRIFT,
        "Redis准入核对期间主机启动证明变化",
    )?;
    history::retained_redis::admission::verify(
        &authority.boot,
        &proof,
        &after,
        &authority.redis_members,
        &current,
    )
    .map_err(|_| model::error("原 Redis 进程终检无法确认同一内核重启与创建身份"))?;
    Ok(json!({"boot_before":proof,"boot_after":after,"current_members":current}))
}

fn check_running_storage(runtime: &mut dyn Runtime, authority: &Authority) -> Result<()> {
    require(
        runtime.call(
            "storage-running",
            json!({"identity":authority.storage_identity,
            "request":authority.storage_request}),
        )? == true,
        "原R98 RustFS身份、实际参数或双监听不同",
    )
}

fn fixed(context: &Context, path: &Path, sha: &str) -> Result<(Value, Value)> {
    let binding = common::binding(path).map_err(|_| model::error("无法读取Redis接续固定原件"))?;
    require(binding["sha256"] == sha, "Redis接续固定原件摘要变化")?;
    let value = common::read_bound(&context.backend, &binding, "Redis接续固定原件")
        .map_err(|_| model::error("Redis接续固定原件不是原受管文件或内容变化"))?;
    Ok((binding, value))
}

fn archive_owner(context: &Context, interruption: &Value) -> Result<Value> {
    let directory = Path::new(COPY)
        .join("g0097")
        .join("reboot-interruption")
        .join("run.lock");
    common::local_directory(&context.backend, &directory, "第97代归档运行锁")?;
    let path = directory.join("owner.json");
    let metadata = fs::symlink_metadata(&path)?;
    let owner = common::binding(&path)?;
    let inputs = &interruption["inputs"];
    let members = fs::read_dir(&directory)?
        .take(2)
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    require(
        owner["sha256"] == OWNER_SHA
            && members == [std::ffi::OsString::from("owner.json")]
            && common::link_count_for(&path, &metadata)? == 1
            && serde_json::to_value(common::device_inode_for(
                &directory,
                &fs::symlink_metadata(&directory)?,
            )?)? == inputs["lock_identity"]
            && serde_json::to_value(common::device_inode_for(&path, &metadata)?)?
                == inputs["observer"]["file_identities"][1]
            && common::read_bound(&context.backend, &owner, "第97代归档原owner")?
                == inputs["owner_json"],
        "第97代原owner未按原字节和物理身份归档",
    )?;
    Ok(owner)
}

fn check_bound_files(context: &Context, evidence: &Value) -> Result<()> {
    for key in [
        "redis_generation",
        "redis_generation_proof",
        "handoff",
        "interruption",
        "source_generation",
        "archive_owner",
        "rustfs",
        "storage_request",
        "rustfs_ready",
        "rustfs_launch",
        "rustfs_process",
        "original_rustfs_request",
        "original_redis_request",
    ] {
        common::bound_file(&context.backend, &evidence[key], "Redis权威原件尾验")
            .map_err(|_| model::error("Redis接续权威原件在尾验中缺失或变化"))?;
    }
    // copy_prefix描述的是历史前缀，当前state已包含R98，不能按当前文件摘要替换。
    state::historical(Path::new(COPY), &evidence["copy_prefix"], true)?;
    Ok(())
}

fn boot_ticks(proof: &Value) -> Result<u64> {
    #[cfg(windows)]
    return crate::recovery::source::evidence::verify_host_boot_proof(proof);
    #[cfg(not(windows))]
    {
        let _ = proof;
        Err("h Redis接续仅支持原Windows内核启动证明".into())
    }
}

fn stage_error(
    error: Box<dyn std::error::Error>,
    fallback: &'static str,
) -> Box<dyn std::error::Error> {
    if model::reason(error.as_ref()).is_some() {
        error
    } else {
        model::error(fallback)
    }
}

fn require(condition: bool, message: &'static str) -> Result<()> {
    model::check(condition, message)
}
