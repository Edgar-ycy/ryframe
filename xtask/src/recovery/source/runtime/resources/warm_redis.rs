//! 仅对已登记来源代次观察原 Redis 内容与绝对到期时间。
use std::collections::BTreeMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::{Uuid, Variant};

use crate::{
    Result,
    recovery::clone::native::{
        digest,
        resources::common,
        target_verify::{
            redis::{self, Client},
            storage::{StorageInputs, redis_layout},
        },
    },
};

const GENERATION_ID: &str = "wkc61111h-current-20261127-r1";
const SOURCE_SHA256: &str = "4f084753d4c2b797d3aa73c967a3bab0d9051f8cc569536651e2eaed79166ff6";
const FAMILY_EVIDENCE_PREFIX: &str = ".observed-refresh-family-sha256:";
const MAX_KEYS: usize = 2_048;
const MAX_SCAN_PAGES: usize = 128;
const FAMILY_FIELDS: [&str; 9] = [
    "sid",
    "tenant_id",
    "user_id",
    "current_jti",
    "previous_jti",
    "rotated_at",
    "absolute_exp",
    "revoked",
    "last_attempt_id",
];

pub(in crate::recovery::source::evidence) fn applies(generation: &Value) -> bool {
    generation["format_version"].as_u64() == Some(2)
        && generation["id"] == GENERATION_ID
        && generation["source_registration"]["sha256"] == SOURCE_SHA256
}

pub(super) fn capture(inputs: &StorageInputs<'_>, redis: &Value) -> Result<Value> {
    capture_with(inputs, redis, false)
}

pub(super) fn capture_candidate(inputs: &StorageInputs<'_>, redis: &Value) -> Result<Value> {
    capture_with(inputs, redis, true)
}

fn capture_with(inputs: &StorageInputs<'_>, redis: &Value, candidate: bool) -> Result<Value> {
    redis_layout::require_windows(redis)?;
    let mut client = Client::authenticated(inputs, redis)?;
    if !redis::info_matches(redis, &client.transaction_command(&["INFO", "server"])?)? {
        return Err("来源 Redis 快照开始时的代次与登记不符".into());
    }
    let mut command = |parts: &[&str]| {
        #[cfg(windows)]
        if parts == ["EXEC"] {
            client.recheck_windows_peer()?;
        }
        client.transaction_command(parts)
    };
    let value = snapshot_with(inputs, &mut command, candidate)?;
    if !redis::info_matches(redis, &client.transaction_command(&["INFO", "server"])?)? {
        return Err("来源 Redis 快照结束时的代次与登记不符".into());
    }
    #[cfg(windows)]
    client.recheck_windows_peer()?;
    Ok(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind<'a> {
    String,
    AuthorizationSnapshot,
    RefreshFamily(&'a str),
}

impl Kind<'_> {
    fn redis_type(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::AuthorizationSnapshot | Self::RefreshFamily(_) => "hash",
        }
    }
}

#[cfg(test)]
fn snapshot(
    inputs: &StorageInputs<'_>,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Value> {
    snapshot_with(inputs, command, false)
}

fn snapshot_with(
    inputs: &StorageInputs<'_>,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
    candidate: bool,
) -> Result<Value> {
    let scope = inputs.target_scope()?;
    common::scope_id(scope)?;
    let namespace = format!("ryframe:{{{scope}}}:");
    let owner = format!("{namespace}.ryframe-owner");
    let sentinel = format!("ryframe:devex-fresh:{scope}:sentinel");
    let reset = &inputs.request["reset"];
    let expected_sentinel = reset["sentinel_value"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("来源 Redis 快照缺少原哨兵值")?;
    if reset["sentinel_key"] != sentinel {
        return Err("来源 Redis 快照的哨兵键与原 scope 不符".into());
    }
    let mut image = read_markers(inputs, command)?;
    let keys = image["keys"].as_array().ok_or("来源 Redis 缺少键清单")?;
    if image["owner"] != format!("ryframe-owner:v1:{scope}:redis")
        || image["sentinel"] != expected_sentinel
        || !keys.iter().any(|key| key == owner.as_str())
    {
        return Err("来源 Redis 快照的归属标记与登记不符".into());
    }
    let members = keys
        .iter()
        .map(|key| {
            let key = key.as_str().ok_or("来源 Redis 键类型无效")?;
            let relative = key.strip_prefix(&namespace).ok_or("来源 Redis 键越界")?;
            let kind = key_kind(relative);
            if kind.is_none()
                && (!candidate || !super::candidate_redis::accepts(&namespace, scope, key))
            {
                return Err("来源 Redis 快照含未登记的键类型".into());
            }
            Ok((key, kind))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut watch = Vec::with_capacity(members.len() + 2);
    watch.push("WATCH");
    watch.extend(members.iter().map(|(key, _)| *key));
    watch.push(&sentinel);
    if command(&watch)? != "OK" || read_markers(inputs, command)? != image {
        return Err("来源 Redis 快照在建立监视时发生变化".into());
    }
    let now_ms = server_time_ms(&command(&["TIME"])?)?;
    read_expiry(command, &sentinel, Kind::String, now_ms)?;
    let mut existing = BTreeMap::new();
    let mut sessions = BTreeMap::new();
    for (key, kind) in members {
        let (entries, (name, entry)) = if let Some(kind) = kind {
            (
                &mut existing,
                read_entry(command, &namespace, key, kind, now_ms)?,
            )
        } else {
            (
                &mut sessions,
                super::candidate_redis::read(&namespace, scope, key, now_ms, command)?,
            )
        };
        if entries.insert(name, entry).is_some() {
            return Err("来源 Redis 快照的证据键重复".into());
        }
    }
    if read_markers(inputs, command)? != image {
        return Err("来源 Redis 快照在读取期间发生变化".into());
    }
    finish_watch(command)?;
    image["keys"] = json!(existing.keys().collect::<Vec<_>>());
    image["existing"] = json!(existing);
    if candidate {
        image["candidate_session_entries"] = json!(sessions);
        super::candidate_redis::verify_projection(
            &namespace,
            &image["existing"],
            &image["candidate_session_entries"],
        )?;
    }
    Ok(image)
}

pub(super) fn read_markers(
    inputs: &StorageInputs<'_>,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Value> {
    let mut pages = 0;
    let mut keys = 0;
    redis::marker_image(inputs, &mut |parts| {
        if parts.first() != Some(&"SCAN") {
            return command(parts);
        }
        pages += 1;
        if pages > MAX_SCAN_PAGES {
            return Err("来源 Redis 快照超过分页上限".into());
        }
        let response = command(parts)?;
        let page = response[1]
            .as_array()
            .ok_or("来源 Redis 快照的分页键清单无效")?;
        keys += page.len();
        if keys > MAX_KEYS {
            return Err("来源 Redis 快照超过键数量上限".into());
        }
        Ok(response)
    })
}

fn key_kind(relative: &str) -> Option<Kind<'_>> {
    if relative == ".ryframe-owner" {
        return Some(Kind::String);
    }
    if let Some(sid) = relative.strip_prefix("v0.5:refresh-family:") {
        let raw = sid.strip_prefix("s-")?;
        let uuid = Uuid::parse_str(raw).ok()?;
        return (uuid.get_version_num() == 4
            && uuid.get_variant() == Variant::RFC4122
            && uuid.hyphenated().to_string() == raw)
            .then_some(Kind::RefreshFamily(sid));
    }
    let authorization = relative.strip_prefix("authorization:{")?;
    let (tenant, entry) = authorization.split_once("}:")?;
    if !valid_tenant(tenant) {
        return None;
    }
    if entry == "epoch" {
        return Some(Kind::String);
    }
    let (user, kind) = entry.strip_prefix("user:")?.split_once(':')?;
    if decimal(user)? == 0 {
        return None;
    }
    match kind {
        "version" => Some(Kind::String),
        "snapshots:v4" => Some(Kind::AuthorizationSnapshot),
        _ => None,
    }
}

fn valid_tenant(id: &str) -> bool {
    let id = id.as_bytes();
    (2..=64).contains(&id.len())
        && id.first().is_some_and(u8::is_ascii_alphanumeric)
        && id.last().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
}

fn decimal(value: &str) -> Option<i64> {
    let number = value.parse::<i64>().ok()?;
    (number >= 0 && number.to_string() == value).then_some(number)
}

pub(super) fn server_time_ms(value: &Value) -> Result<i64> {
    let Some([seconds, micros]) = value.as_array().map(Vec::as_slice) else {
        return Err("来源 Redis 快照的服务器时钟响应无效".into());
    };
    let seconds = seconds
        .as_str()
        .and_then(decimal)
        .filter(|seconds| *seconds > 0)
        .ok_or("来源 Redis 快照的服务器秒时钟无效")?;
    let micros = micros
        .as_str()
        .and_then(decimal)
        .filter(|micros| *micros < 1_000_000)
        .ok_or("来源 Redis 快照的服务器微秒时钟无效")?;
    seconds
        .checked_mul(1_000)
        .and_then(|ms| ms.checked_add(micros / 1_000))
        .ok_or_else(|| "来源 Redis 快照的服务器时钟溢出".into())
}

fn read_expiry(
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
    key: &str,
    kind: Kind<'_>,
    now_ms: i64,
) -> Result<Option<i64>> {
    if command(&["TYPE", key])? != kind.redis_type() {
        return Err("来源 Redis 快照的实际键类型与定义不符".into());
    }
    let expiry = command(&["PEXPIRETIME", key])?
        .as_i64()
        .ok_or("来源 Redis 快照的绝对到期响应不是整数")?;
    match kind {
        Kind::String if expiry == -1 => Ok(None),
        Kind::AuthorizationSnapshot | Kind::RefreshFamily(_) if expiry > now_ms => Ok(Some(expiry)),
        _ => Err("来源 Redis 快照的持久属性或绝对到期时间不符".into()),
    }
}

fn read_entry(
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
    namespace: &str,
    key: &str,
    kind: Kind<'_>,
    now_ms: i64,
) -> Result<(String, Value)> {
    let expiry = read_expiry(command, key, kind, now_ms)?;
    let mut name = key.to_owned();
    let mut family = None;
    let sha256 = match kind {
        Kind::String => {
            let value = command(&["GET", key])?;
            let bytes = value.as_str().ok_or("来源 Redis 快照的字符串响应无效")?;
            hex::encode(Sha256::digest(bytes.as_bytes()))
        }
        Kind::AuthorizationSnapshot | Kind::RefreshFamily(_) => {
            let count = if kind == Kind::AuthorizationSnapshot {
                1
            } else {
                FAMILY_FIELDS.len()
            };
            if command(&["HLEN", key])?.as_u64() != Some(count as u64) {
                return Err("来源 Redis 快照的哈希字段数量与定义不符".into());
            }
            let value = command(&["HGETALL", key])?;
            let pairs = hash_pairs(&value, count)?;
            if let Kind::RefreshFamily(sid) = kind {
                let sid_sha256 = hex::encode(Sha256::digest(sid.as_bytes()));
                name = family_key(namespace, &sid_sha256);
                family = Some(family_observation(&pairs, sid, &sid_sha256, expiry)?);
            }
            digest::plan_hash(&json!(pairs.into_iter().collect::<Vec<_>>()))?
        }
    };
    let mut entry = json!({"kind":kind.redis_type(),"sha256":sha256,"expires_at_ms":expiry});
    if let Some(family) = family {
        entry["family"] = family;
    }
    Ok((name, entry))
}

pub(super) fn family_key(namespace: &str, sid_sha256: &str) -> String {
    format!("{namespace}{FAMILY_EVIDENCE_PREFIX}{sid_sha256}")
}

pub(super) fn observed_key(namespace: &str, key: &str) -> Result<String> {
    let relative = key.strip_prefix(namespace).ok_or("来源 Redis 键越界")?;
    if let Some(Kind::RefreshFamily(sid)) = key_kind(relative) {
        let digest = hex::encode(Sha256::digest(sid.as_bytes()));
        Ok(family_key(namespace, &digest))
    } else {
        Ok(key.to_owned())
    }
}

fn hash_pairs(value: &Value, count: usize) -> Result<BTreeMap<&str, &str>> {
    let fields = value
        .as_array()
        .filter(|fields| fields.len() == count * 2)
        .ok_or("来源 Redis 快照的哈希响应长度无效")?;
    let (field_pairs, _) = fields.as_chunks::<2>();
    let mut pairs = BTreeMap::new();
    for [field, value] in field_pairs {
        let field = field
            .as_str()
            .filter(|field| !field.is_empty())
            .ok_or("来源 Redis 快照的哈希字段无效")?;
        let value = value.as_str().ok_or("来源 Redis 快照的哈希值不是字符串")?;
        if pairs.insert(field, value).is_some() {
            return Err("来源 Redis 快照的哈希字段重复".into());
        }
    }
    Ok(pairs)
}

fn family_observation(
    pairs: &BTreeMap<&str, &str>,
    sid: &str,
    sid_sha256: &str,
    expiry: Option<i64>,
) -> Result<Value> {
    if FAMILY_FIELDS.iter().any(|field| !pairs.contains_key(field))
        || pairs["sid"] != sid
        || !valid_tenant(pairs["tenant_id"])
    {
        return Err("来源 Redis 快照的刷新会话字段与定义不符".into());
    }
    let absolute_exp = decimal(pairs["absolute_exp"])
        .filter(|seconds| *seconds > 0)
        .ok_or("来源 Redis 快照的刷新会话到期时刻无效")?;
    if expiry.is_none() || absolute_exp.checked_mul(1_000) != expiry {
        return Err("来源 Redis 快照的刷新会话绝对到期绑定不符".into());
    }
    let user_id = decimal(pairs["user_id"])
        .filter(|id| *id > 0)
        .ok_or("来源 Redis 快照的刷新会话用户无效")?;
    let rotated_at = decimal(pairs["rotated_at"]).ok_or("来源 Redis 快照的刷新会话时刻无效")?;
    let revoked = match pairs["revoked"] {
        "0" => false,
        "1" => true,
        _ => return Err("来源 Redis 快照的刷新会话注销状态无效".into()),
    };
    Ok(json!({
        "tenant_id":pairs["tenant_id"],
        "user_id":user_id,
        "sid_sha256":sid_sha256,
        "rotated_at":rotated_at,
        "absolute_exp":absolute_exp,
        "revoked":revoked,
        "never_rotated":pairs["previous_jti"].is_empty() && pairs["last_attempt_id"].is_empty(),
    }))
}

fn finish_watch(command: &mut impl FnMut(&[&str]) -> Result<Value>) -> Result<()> {
    // 单纯 PING 使 EXEC 给出 WATCH 结果，连接不提交任何键写操作。
    if command(&["MULTI"])? != "OK"
        || command(&["PING"])? != "QUEUED"
        || command(&["EXEC"])? != json!(["PONG"])
    {
        return Err("来源 Redis 快照的只读 WATCH 未确认".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/source/runtime/resources/warm_redis.rs"]
mod tests;
