//! 原 h 第97代中断收口的磁盘前驱；不启动新代次，不采用尚未复验的数据库命令。
use super::ledger::{RUN, database_prefix, directory_id};
use crate::{
    Result,
    recovery::{
        clone::native::{digest, json as document, lifecycle::state, resources::common},
        fixture_control::services::history,
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const REGISTRATION_SHA: &str = "4f084753d4c2b797d3aa73c967a3bab0d9051f8cc569536651e2eaed79166ff6";
const REBIND_SHA: &str = "3159010caa68c273e6a8f8c16223685c8f8e8da99f55bda5ad3b95b36b20dab9";
const START_SHA: &str = "050860e4ce8c88756b45e9d129a41df31d8903ddea7b1ef6ac6bb67c1f753acc";
const STORAGE_SHA: &str = "4870a42dc79f4d394327ea29897893e3bb374c29e0ab6be1184c3ab9eb348af8";
const INTERRUPTION_SHA: &str = "9f7427ba1efb5d00efee29bb11b3b0e44fd0851501d1213a9151605f947ff567";
const OWNER_SHA: &str = "f92df27b74f9d9db37bb93a396602185156e7144fdf4a62309c5d369489b90cc";
const PREFIX_SHA: &str = "981139260bb99bf48fbdddbd4930d43d4f07d00e332d3fc8cf9c08027a18fe8d";
const BEFORE_SHA: &str = "b63c9e1897b84ea01dff73846306d8f7d10c6a1aee46399ea2fac6973b2f5cfb";
const HANDOFF_SHA: &str = "5ce7475e033702e6829164e0d4733940faccaca96c4348d5948eecda79df2b45";
const REDIS_SHA: &str = "080d1e20a485086aac8d47be7d6575f1b5acff4bee814ca7e2c3a12fd6a35e2d";

pub(super) fn authorize(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    storage_successor: Option<&Value>,
) -> Result<Option<Value>> {
    if run != Path::new(RUN) || attempts.last().is_none_or(|row| row["number"] != 98) {
        return Ok(None);
    }
    common::local_directory(backend, run, "h来源接续原账本")?;
    let state_before = common::binding(&run.join("state.json"))?;
    let saved = state::load(run, true)?;
    require(
        state::attempts(&saved)?.starts_with(attempts),
        "h来源接续没有采用原账本的准确前缀",
    )?;
    let records = Records::read(backend, run)?;
    validate_attempts(attempts, &records)?;
    validate_inheritance(&records)?;
    let destination = run.join("g0097").join("reboot-interruption");
    let (interruption_binding, interruption) =
        fixed(backend, &destination.join("intent.json"), INTERRUPTION_SHA)?;
    validate_interruption(backend, run, attempts, &records, &interruption)?;
    let owner = archived_owner(backend, &destination, &interruption)?;
    let before = startup_image(backend, run, &records)?;
    let database = database_prefix(
        backend,
        &run.join("g0097")
            .join("verification-retry")
            .join("before")
            .join("databases"),
    )?;
    require(
        database == interruption["inputs"]["database_prefix"],
        "h来源接续的原数据库描述符变化，不能声明已复用",
    )?;
    let redis = retained_redis(backend, run, &records, storage_successor)?;
    let storage = storage_successor.unwrap_or(&records.storage.0);
    let storage_attempt = if storage_successor.is_some() { 100 } else { 98 };
    let result = json!({"interruption":interruption_binding,"start":records.start.0,
        "before":before,"storage":storage,"storage_attempt":storage_attempt,"redis":redis,
        "database_prefix":database,"registration":records.registration.0,"rebind":records.rebind.0,
        "copy_prefix":interruption["inputs"]["state"],"archive_owner":owner,
        "running":records.start.1["running"],"database_commands_reused":0,"restore_qualified":false});
    records.check(backend)?;
    for key in [
        "interruption",
        "before",
        "storage",
        "redis",
        "archive_owner",
        "running",
    ] {
        common::bound_file(backend, &result[key], "h来源接续原件尾验")?;
    }
    common::bound_file(backend, &state_before, "h来源接续当前账本")?;
    require(
        state::load(run, true)? == saved,
        "h来源接续期间完整账本变化",
    )?;
    Ok(Some(result))
}

struct Records {
    registration: (Value, Value),
    rebind: (Value, Value),
    start: (Value, Value),
    storage: (Value, Value),
}

impl Records {
    fn read(backend: &Path, run: &Path) -> Result<Self> {
        Ok(Self {
            registration: fixed(backend, &state::result_path(run, 80), REGISTRATION_SHA)?,
            rebind: fixed(backend, &state::result_path(run, 83), REBIND_SHA)?,
            start: fixed(backend, &state::result_path(run, 97), START_SHA)?,
            storage: fixed(backend, &state::result_path(run, 98), STORAGE_SHA)?,
        })
    }

    fn check(&self, backend: &Path) -> Result<()> {
        for record in [&self.registration, &self.rebind, &self.start, &self.storage] {
            common::bound_file(backend, &record.0, "h来源接续固定结果")?;
        }
        Ok(())
    }
}

fn validate_attempts(attempts: &[Value], records: &Records) -> Result<()> {
    require(attempts.len() == 98, "h来源接续只接受原R98末尾的98项前缀")?;
    for (number, stage, mode, descriptor) in [
        (
            80,
            "seed-runtime",
            "source-register",
            &records.registration.0,
        ),
        (83, "seed-runtime", "source-rebind", &records.rebind.0),
        (
            97,
            "seed-runtime",
            "source-generation-start",
            &records.start.0,
        ),
        (98, "storage-target", "restart", &records.storage.0),
    ] {
        let record = &attempts[number - 1];
        require(
            record["number"] == number
                && record["stage"] == stage
                && record["mode"] == mode
                && record["status"] == "passed"
                && record["error_type"].is_null()
                && record["result"] == *descriptor,
            "h来源接续的R80、R83、R97或R98记录不匹配",
        )?;
    }
    Ok(())
}

fn validate_inheritance(records: &Records) -> Result<()> {
    let registration = &records.registration.1;
    let rebind = &records.rebind.1;
    let start = &records.start.1;
    let storage = &records.storage.1;
    require(
        registration["status"] == "seed_source_registered"
            && rebind["status"] == "seed_source_rebound"
            && start["status"] == "seed_source_generation_running"
            && start["generation_id"] == "g0097"
            && storage["status"] == "storage_restarted"
            && storage["attempt"] == 98
            && storage["side"] == "target"
            && rebind["source_registration"] == records.registration.0
            && start["source_registration"] == records.registration.0
            && start["source_rebind"] == records.rebind.0
            && start["review_successor"] == rebind["review_successor"]
            && start["current_storage"] == rebind["current_storage"]
            && storage["request"] == start["current_storage"]["request"]
            && storage["data_directory"] == start["current_storage"]["data_directory"]
            && storage["api_url"] == "http://127.0.0.1:24360"
            && storage["console_url"] == "http://127.0.0.1:24361"
            && [
                &registration["remote_writes"],
                &rebind["remote_writes"],
                &start["remote_writes"],
            ]
            .iter()
            .all(|value| **value == 0),
        "h来源接续的原登记、重绑定、START和存储重启未逐项继承",
    )
}

fn validate_interruption(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    records: &Records,
    interruption: &Value,
) -> Result<()> {
    let inputs = &interruption["inputs"];
    require(
        interruption["format_version"] == 1
            && interruption["kind"] == "h97-source-verification-reboot-interruption"
            && inputs["start"] == records.start.0
            && inputs["state"]["sha256"] == PREFIX_SHA,
        "h来源接续未绑定第97代原收口及原历史前缀",
    )?;
    let historical = state::historical(run, &inputs["state"], true)?;
    require(
        historical["historical_attempts"] == 97
            && state::attempts(&historical["state"])?.get(..97) == attempts.get(..97),
        "第97代原收口前缀与当前准确前缀不同",
    )?;
    common::bound_file(backend, &inputs["manifest"], "第97代收口原清单")?;
    Ok(())
}

fn startup_image(backend: &Path, run: &Path, records: &Records) -> Result<Value> {
    let descriptor = &records.start.1["before"];
    require(
        common::bound_file(backend, descriptor, "原START完整启动前像")?
            == run.join("g0097").join("before").join("image.json")
            && descriptor["sha256"] == BEFORE_SHA,
        "原START完整启动前像不属于固定第97代",
    )?;
    let before = common::read_bound(backend, descriptor, "原完整启动前像")?;
    let running = common::read_bound(backend, &records.start.1["running"], "原完整启动后像")?;
    for image in [&before, &running] {
        require(
            image["format_version"] == 1
                && image["kind"] == "seed-source-generation-image"
                && image["source_registration"] == records.registration.0
                && image["image_sha256"] == digest::plan_hash(&image["image"])?,
            "原START的完整像摘要或来源登记不同",
        )?;
    }
    require(before["image"] == running["image"], "原START完整前后像不同")?;
    Ok(descriptor.clone())
}

fn archived_owner(backend: &Path, destination: &Path, interruption: &Value) -> Result<Value> {
    let directory = destination.join("run.lock");
    common::local_directory(backend, &directory, "第97代原归档锁")?;
    let path = directory.join("owner.json");
    let metadata = fs::symlink_metadata(&path)?;
    let binding = common::binding(&path)?;
    let inputs = &interruption["inputs"];
    let members = fs::read_dir(&directory)?
        .take(2)
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    require(
        members == [std::ffi::OsString::from("owner.json")]
            && binding["sha256"] == OWNER_SHA
            && common::link_count_for(&path, &metadata)? == 1
            && serde_json::to_value(directory_id(&directory)?)? == inputs["lock_identity"]
            && serde_json::to_value(common::device_inode_for(&path, &metadata)?)?
                == inputs["observer"]["file_identities"][1]
            && common::read_bound(backend, &binding, "第97代归档原owner")? == inputs["owner_json"],
        "第97代归档锁或原owner字节、成员、物理身份变化",
    )?;
    Ok(binding)
}

fn retained_redis(
    backend: &Path,
    run: &Path,
    records: &Records,
    storage_successor: Option<&Value>,
) -> Result<Value> {
    let handoff_binding = &records.storage.1["fixture_handoff"];
    require(
        handoff_binding["sha256"] == HANDOFF_SHA,
        "R98未继承原S29移交",
    )?;
    let handoff_path = common::bound_file(backend, handoff_binding, "原S29移交")?;
    let service = handoff_path
        .parent()
        .filter(|path| path.file_name().is_some_and(|name| name == "results"))
        .and_then(Path::parent)
        .ok_or("原S29移交缺少夹具账本")?;
    require(
        handoff_path == state::result_path(service, 29),
        "R98原移交不是S29",
    )?;
    common::local_directory(backend, service, "原Redis服务账本")?;
    let saved = state::load(service, true)?;
    let projection = history::validate(service, &saved, true, true)?;
    let successors = state::attempts(&saved)?
        .iter()
        .filter(|row| {
            row["stage"] == "fixture-services"
                && row["mode"] == "restart-redis-after-handoff"
                && row["status"] == "passed"
        })
        .collect::<Vec<_>>();
    let (first, successor) = match (storage_successor, successors.as_slice()) {
        (None, [first]) => (*first, *first),
        (None, [first, successor]) if successor["number"] == 31 => (*first, *successor),
        (Some(storage), [first, prior, successor])
            if prior["number"] == 31 && successor["number"] == 32 =>
        {
            let outer = common::read_bound(backend, &successor["result"], "来源启动原 S32 结果")?;
            let generation = common::read_bound(backend, &outer["successor"], "原 S32 后继")?;
            let authority = common::read_bound(backend, &generation["authority"], "原 S32 准入")?;
            require(
                authority["inputs"]["storage"] == *storage
                    && authority["inputs"]["previous"] == prior["result"],
                "来源启动的 S32 未继承本次 R100 及原 S31",
            )?;
            (*first, *successor)
        }
        _ => return Err("h 来源接续缺少与登记 RustFS 代次配对的 Redis 后继".into()),
    };
    let descriptor = &successor["result"];
    require(
        first["number"] == 30
            && first["result"]["sha256"] == REDIS_SHA
            && projection["retained_redis_successor"] == *descriptor
            && projection["rustfs_handoff"] == *handoff_binding
            && projection["closed"] == false
            && projection["external_recovery"].is_null(),
        "原夹具Redis与移交或当前历史状态不同",
    )?;
    let handoff = common::read_bound(backend, handoff_binding, "原S29移交")?;
    require(
        Path::new(document::text(
            &handoff["copy_state"]["path"],
            "移交接收账本",
        )?) == run.join("state.json"),
        "原S29移交接收方不是同一复制账本",
    )?;
    let runtime = history::retained_redis::runtime(service, descriptor)?;
    require(
        runtime["format_version"] == 3
            && runtime["redis"]["platform"] == "windows"
            && runtime["redis"]["port"] == 24370,
        "原Redis后继没有保留Windows Redis和原24370端口",
    )?;
    require(
        state::load(service, true)? == saved,
        "核对Redis后继期间原服务历史变化",
    )?;
    Ok(descriptor.clone())
}

fn fixed(backend: &Path, path: &Path, sha: &str) -> Result<(Value, Value)> {
    let descriptor = common::binding(path)?;
    require(descriptor["sha256"] == sha, "h来源接续原件摘要变化")?;
    let value = common::read_bound(backend, &descriptor, "h来源接续原件")?;
    Ok((descriptor, value))
}

fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/source/runtime/reboot_interruption/continuation.rs"]
mod tests;
