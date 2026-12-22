//! 已停止来源与未开始恢复的独立候选共用 Redis 时，仅核查事故，不重建源端会话。
use super::super::resources::common;
use super::{document, markers, readonly, rejected};
use crate::Result;
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(in crate::recovery) mod dual;
pub(super) mod inventory;
#[cfg(windows)]
pub(in crate::recovery) mod reboot;
pub(in crate::recovery) mod successor;

pub(super) fn interruption(backend: &Path, args: &Value) -> Result<Value> {
    document::exact(args, &["registration"], "候选事故")?;
    let descriptor = &args["registration"];
    let first = history(backend, descriptor)?;
    let termination =
        readonly::external_termination(backend, &first.request, &first.runtime, None)?;
    if termination["kind"] != "windows-redis-external-termination"
        || termination.get("normal_job_exit_proof") != Some(&Value::Null)
        || first != history(backend, descriptor)?
    {
        return Err(rejected("原缓存外部终止证据不完整或登记发生漂移"));
    }
    Ok(
        json!({"kind":"candidate-cache-interruption","format_version":1,
        "registration":descriptor,"termination":termination,"source_loss":first.loss,
        "initialized":first.initialized,"remote_writes":0}),
    )
}

#[derive(PartialEq)]
struct History {
    request: Value,
    runtime: Value,
    loss: Value,
    initialized: Value,
}

fn history(backend: &Path, descriptor: &Value) -> Result<History> {
    let read = |d: &Value| common::read_bound(backend, d, "候选缓存原件");
    let reg = read(descriptor)?;
    let plan = read(&reg["target_plan"])?;
    let fresh = &plan["fresh_target"];
    let tr = read(&fresh["registration"])?;
    let req = read(&tr["request"])?;
    let init = read(&fresh["initialized"])?;
    let observation = &reg["observation"];
    if reg["kind"] != "restore-runtime-registration"
        || reg["remote_writes"] != 0
        || observation["runtime"]["exists"] != false
        || observation["runtime"]["entries"] != json!([])
        || observation["ports_idle"] != json!(["api", "worker", "frontend"])
        || plan["kind"] != "restore-reference-target-plan"
        || plan["target_side"] != "candidate"
        || tr["kind"] != "devex-clone-fresh-target-registration"
        || req["side"] != "candidate"
        || plan["product_plan"]["scope_id"] != req["target"]["scope_id"]
        || init["status"] != "fresh_target_initialized"
        || init["id"] != req["id"]
        || init["scope_id"] != req["target"]["scope_id"]
        || common::binding(
            &Path::new(document::text(&tr["target_directory"], "目标目录")?)
                .join("initialized.json"),
        )? != fresh["initialized"]
    {
        return Err(rejected("缓存事故需要已初始化且未启动的独立候选登记"));
    }
    let rel = read(&req["candidate_relationship"])?;
    let export = read(&rel["source_export"]["result"])?;
    let intent = read(&export["intent"])?;
    let source = read(&export["source_request"])?;
    let verified = read(&export["source_runtime"])?;
    let image = read(&verified["after"])?;
    if rel["kind"] != "ryframe-candidate-direct-relationship"
        || export["kind"] != "restore-candidate-direct-source-export"
        || !export["continuation"]["result"].is_object()
        || intent["snapshot"]["storage"]["redis"] != req["storage"]["redis"]
        || verified["status"] != "source_runtime_verified"
    {
        return Err(rejected("来源导出与候选缓存未绑定相同原代"));
    }
    let loss = loss_record(
        &source["source"]["scope_id"],
        &image["image"]["redis"],
        &verified["after"],
        &req,
        &init,
    )?;
    let (request, runtime) = original(backend, &tr["storage_run"], &req["storage"]["redis"])?;
    Ok(History {
        request,
        runtime,
        loss,
        initialized: fresh["initialized"].clone(),
    })
}

fn original(backend: &Path, storage: &Value, identity: &Value) -> Result<(Value, Value)> {
    let root = common::local_directory(
        backend,
        Path::new(document::text(&storage["path"], "服务目录")?),
        "服务目录",
    )?;
    let state = common::read_bound(backend, &storage["state"], "服务原账本")?;
    let attempt = &state["attempts"][1];
    let result = common::read_bound(backend, &attempt["result"], "缓存原结果")?;
    let output = root.join("redis");
    let request = common::read_bound(backend, &attempt["sources"]["request"], "缓存原请求")?;
    let dir = common::directory_identity(backend, &request["directory"])?;
    let members = fs::read_dir(&dir)?
        .map(|e| e.map(|f| f.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    if storage["state"] != common::binding(&root.join("state.json"))?
        || state["manifest"] != storage["manifest"]
        || storage["manifest"] != common::binding(&root.join("manifest.json"))?
        || attempt["stage"] != "cache-target"
        || attempt["mode"] != "initial"
        || attempt["number"] != 2
        || attempt["status"] != "passed"
        || attempt["result"] != common::binding(&root.join("results/0002.json"))?
        || attempt["sources"]["request"] != common::binding(&output.join("request.json"))?
        || result["service"] != "redis"
        || !identity.is_object()
        || result["runtime"]["redis"] != *identity
        || result["runtime"] != document::read(&output.join("runtime.json"))?
        || members != [dir.join("redis.conf")]
        || common::bound_file(backend, &request["configuration"], "缓存配置")? != members[0]
    {
        return Err(rejected("原缓存账本、进程、配置或数据目录成员不符"));
    }
    Ok((request, result["runtime"].clone()))
}

fn loss_record(
    source: &Value,
    image: &Value,
    after: &Value,
    req: &Value,
    init: &Value,
) -> Result<Value> {
    let seed = document::text(source, "源范围")?;
    let target = document::text(&req["target"]["scope_id"], "候选范围")?;
    common::scope_id(seed)?;
    common::scope_id(target)?;
    let id = document::text(&req["id"], "候选请求")?;
    let sentinel = format!("devex-fresh:{id}");
    let markers = json!({"ownership_key":format!("ryframe:{{{target}}}:.ryframe-owner"),
        "ownership_value":format!("ryframe-owner:v1:{target}:redis"),
        "sentinel_key":format!("ryframe:devex-fresh:{target}:sentinel"),"sentinel_value":sentinel});
    if seed == target
        || req["reset"]["sentinel_key"] != markers["sentinel_key"]
        || req["reset"]["sentinel_value"] != sentinel
        || markers::classify(&markers, &init["redis"]) != "after"
        || image["owner"] != format!("ryframe-owner:v1:{seed}:redis")
        || !image["sentinel"].is_string()
    {
        return Err(rejected("源端与候选范围或初始化两标记不一致"));
    }
    let prefix = format!("ryframe:{{{seed}}}:");
    let existing = document::object(&image["existing"], "源缓存值")?;
    let [online, online_indexes, refresh_indexes] = session_indexes(image, &prefix)?;
    let mut seen = std::collections::BTreeSet::new();
    let (mut owner, mut sessions, mut auth) = (0, 0, 0);
    for raw in document::array(&image["keys"], "源缓存后像")? {
        let key = document::text(raw, "源缓存键")?;
        if !seen.insert(key) {
            return Err(rejected("源缓存后像键重复"));
        }
        let kind = existing.get(key).and_then(|v| v["kind"].as_str());
        match key.strip_prefix(&prefix) {
            Some(".ryframe-owner") if kind == Some("string") => owner += 1,
            Some(k)
                if kind == Some("hash")
                    && k.strip_prefix(".observed-refresh-family-sha256:")
                        .is_some_and(valid_hash) =>
            {
                sessions += 1
            }
            Some(k)
                if kind == Some("string")
                    && k.starts_with("authorization:{")
                    && (k.ends_with("}:epoch") || k.ends_with(":version")) =>
            {
                auth += 1
            }
            _ => return Err(rejected("源缓存存在未识别键，不能按会话和授权损失封存")),
        }
    }
    if seen.len() != existing.len() || (owner, sessions, auth) != (1, 33, 22) {
        return Err(rejected("源端缓存损失范围与批准记录不一致"));
    }
    Ok(
        json!({"after":after,"refresh_sessions":sessions,"authorization_keys":auth,
        "online_sessions":online,"online_indexes":online_indexes,"refresh_indexes":refresh_indexes,
        "source_resume_allowed":false,"source_cache_lost":true}),
    )
}
fn session_indexes(image: &Value, prefix: &str) -> Result<[usize; 3]> {
    let mut counts = [0; 3];
    for (key, item) in document::object(&image["candidate_session_entries"], "源在线会话与索引")?
    {
        let Some(relative) = key.strip_prefix(prefix) else {
            return Err(rejected("源在线会话跨越命名空间"));
        };
        let index = match item["kind"].as_str() {
            Some("online-session")
                if relative
                    .strip_prefix(".observed-online-session-sha256:")
                    .is_some_and(|sid| valid_hash(sid) && item["sid_sha256"] == sid) =>
            {
                0
            }
            Some("online-index") if relative.starts_with("online-user:index:") => 1,
            Some("refresh-index") if relative.starts_with("v0.5:refresh-family-index:") => 2,
            _ => return Err(rejected("源在线会话和索引种类不一致")),
        };
        counts[index] += 1;
    }
    if counts != [22, 22, 22] {
        return Err(rejected("源在线会话和索引数量超出登记范围"));
    }
    Ok(counts)
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/clone/native/cache/candidate.rs"]
mod tests;
