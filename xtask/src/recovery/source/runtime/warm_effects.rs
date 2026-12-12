//! 暖机保全原 Redis 像，并严格核实现有生产者造成的已登记变化。
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::authorization_versions::RedisMirrors;
use crate::{
    Result,
    recovery::clone::native::{json as document, resources::common},
    utc_timestamp::rfc3339_order_key,
};

const OWNER_KEY: &str = ".ryframe-owner";
const FAMILY_PREFIX: &str = ".observed-refresh-family-sha256:";
const SESSION_COUNT: usize = 11;
const LEASE_SECONDS: i64 = 604_800;

type Actor<'a> = (&'a str, i64);

struct Image<'a> {
    namespace: String,
    owner: &'a str,
    sentinel: &'a str,
    entries: BTreeMap<&'a str, &'a Value>,
}

struct Family<'a> {
    actor: Actor<'a>,
    sid_digest: &'a str,
    rotated_at: i64,
    absolute_exp: i64,
    revoked: bool,
    never_rotated: bool,
}

pub(super) fn marker_only(value: &Value) -> Result<()> {
    Image::read(value)?.require_marker_only()
}

pub(super) fn compare_with_mirrors(
    before: &Value,
    after: &Value,
    session_subjects: &Value,
    started_at: &str,
    finished_at: &str,
    mirrors: &RedisMirrors,
) -> Result<Value> {
    compare(
        before,
        after,
        session_subjects,
        started_at,
        finished_at,
        MirrorPolicy::Historical(mirrors),
    )
}

pub(super) enum MirrorPolicy<'a> {
    Historical(&'a RedisMirrors),
    Candidate {
        mirrors: &'a RedisMirrors,
        lease_seconds: i64,
    },
}

pub(super) fn compare(
    before: &Value,
    after: &Value,
    session_subjects: &Value,
    started_at: &str,
    finished_at: &str,
    policy: MirrorPolicy<'_>,
) -> Result<Value> {
    let mut projected_before = before.clone();
    let mut projected_after = after.clone();
    let candidate = matches!(&policy, MirrorPolicy::Candidate { .. });
    if candidate {
        for image in [&mut projected_before, &mut projected_after] {
            document::object(image, "候选 Redis 业务前后像")?;
            image
                .as_object_mut()
                .ok_or("候选 Redis 状态必须为对象")?
                .remove("candidate_session_entries")
                .ok_or("候选 Redis 缺少同一代次在线设备和索引证明")?;
        }
    }
    let parsed_before = Image::read(&projected_before)?;
    let parsed_after = Image::read(&projected_after)?;
    if candidate {
        for image in [before, after] {
            super::resources::candidate_redis::verify_projection(
                &parsed_before.namespace,
                &image["existing"],
                &image["candidate_session_entries"],
            )?;
        }
    }
    let mut result = compare_images(
        parsed_before,
        parsed_after,
        session_subjects,
        started_at,
        finished_at,
        policy,
    )?;
    if candidate {
        let index_effects = super::resources::candidate_redis::verify_after(
            before,
            after,
            &result["retained_revoked_sessions"],
        )?;
        result["online_and_refresh_indexes"] = index_effects;
    }
    Ok(result)
}

fn compare_images<'a>(
    before: Image<'a>,
    after: Image<'a>,
    session_subjects: &Value,
    started_at: &str,
    finished_at: &str,
    policy: MirrorPolicy<'_>,
) -> Result<Value> {
    let (mirrors, lease_seconds) = match policy {
        MirrorPolicy::Historical(mirrors) => {
            if !mirrors.is_empty() {
                before.require_marker_only()?;
            }
            (mirrors, LEASE_SECONDS)
        }
        MirrorPolicy::Candidate {
            mirrors,
            lease_seconds,
        } => {
            if !(1..=LEASE_SECONDS).contains(&lease_seconds)
                || mirrors
                    .keys()
                    .any(|key| before.entries.contains_key(key.as_str()))
            {
                return Err("候选新增授权镜像与 Redis 前像冲突或会话租期无效".into());
            }
            (mirrors, lease_seconds)
        }
    };
    check_mirrors(&after, mirrors)?;
    if before.owner != after.owner || before.sentinel != after.sentinel {
        return Err("暖机期间 Redis 归属标记或哨兵变化".into());
    }
    let mut subjects = producer_subjects(session_subjects)?;
    let (started, finished) = (
        rfc3339_order_key(started_at).map_err(|_| "暖机生产者开始时间无效")?,
        rfc3339_order_key(finished_at).map_err(|_| "暖机生产者结束时间无效")?,
    );
    if started.0 <= 0
        || started > finished
        || started.1 >= 1_000_000_000
        || finished.1 >= 1_000_000_000
    {
        return Err("暖机生产者真实运行时间范围无效".into());
    }
    for (&key, &original) in &before.entries {
        let family = entry(key, original, &before.namespace)?;
        if after.entries.get(key).copied() != Some(original) {
            return Err("暖机期间已有 Redis 条目缺失或内容、类型、期限发生变化".into());
        }
        if family.is_some_and(|family| subjects.contains_key(family.sid_digest)) {
            return Err("暖机生产者会话已出现在 Redis 前像，禁止重复接续".into());
        }
    }
    let mut retained = Vec::with_capacity(SESSION_COUNT);
    for (&key, &value) in &after.entries {
        if before.entries.contains_key(key) || mirrors.contains_key(key) {
            continue;
        }
        let family = entry(key, value, &after.namespace)?
            .ok_or("暖机新增 Redis 条目不属于已登记刷新会话")?;
        // 认证端记录 Unix 整秒；同一秒内的亚秒部分由生产者时间界限核定。
        if subjects.remove(family.sid_digest) != Some(family.actor)
            || !(started.0..=finished.0).contains(&family.rotated_at)
            || family.absolute_exp.checked_sub(family.rotated_at) != Some(lease_seconds)
            || !family.revoked
            || !family.never_rotated
        {
            return Err("暖机新增会话的主体、创建时间、原租期或撤销状态不符".into());
        }
        retained.push(json!({
            "key":key,"sha256":value["sha256"],"expires_at_ms":value["expires_at_ms"],
            "tenant_id":family.actor.0,"user_id":family.actor.1.to_string(),
            "sid_sha256":family.sid_digest,"rotated_at":family.rotated_at,"absolute_exp":family.absolute_exp,
            "revoked":family.revoked,"never_rotated":family.never_rotated,
        }));
    }
    if !subjects.is_empty() || retained.len() != SESSION_COUNT {
        return Err("暖机 Redis 后像缺少完整的生产者撤销会话集合".into());
    }
    Ok(json!({"preserved_keys":before.entries.len(),"retained_revoked_sessions":retained}))
}

fn check_mirrors(after: &Image<'_>, mirrors: &RedisMirrors) -> Result<()> {
    for (key, expected) in mirrors {
        let value = after
            .entries
            .get(key.as_str())
            .ok_or("暖机 Redis 后像缺少本轮已登记授权镜像")?;
        if entry(key, value, &after.namespace)?.is_some()
            || value["kind"] != "string"
            || value["sha256"] != hex::encode(Sha256::digest(expected.as_bytes()))
        {
            return Err("暖机 Redis 后像授权镜像的内容或类型与原控制库不同".into());
        }
    }
    Ok(())
}

impl<'a> Image<'a> {
    fn require_marker_only(&self) -> Result<()> {
        if self.entries.len() != 1 {
            return Err("重建来源授权镜像须从仅含归属标记的 Redis 前像开始".into());
        }
        let (&key, &value) = self
            .entries
            .first_key_value()
            .ok_or("来源 Redis 前像缺少归属键")?;
        entry(key, value, &self.namespace)?;
        Ok(())
    }

    fn read(value: &'a Value) -> Result<Self> {
        document::exact(
            value,
            &["keys", "owner", "sentinel", "existing"],
            "暖机 Redis 完整像",
        )?;
        let owner = document::text(&value["owner"], "暖机 Redis 归属标记")?;
        let scope = owner
            .strip_prefix("ryframe-owner:v1:")
            .and_then(|value| value.strip_suffix(":redis"))
            .ok_or("暖机 Redis 归属标记格式无效")?;
        common::scope_id(scope)?;
        let namespace = format!("ryframe:{{{scope}}}:");
        let sentinel = document::text(&value["sentinel"], "暖机 Redis 哨兵")?;
        if sentinel.is_empty() {
            return Err("暖机 Redis 哨兵不能为空".into());
        }
        let keys = document::array(&value["keys"], "暖机 Redis 键清单")?;
        let entries = document::object(&value["existing"], "暖机 Redis 条目")?
            .iter()
            .map(|(key, entry)| (key.as_str(), entry))
            .collect::<BTreeMap<_, _>>();
        if keys.len() != entries.len()
            || keys
                .iter()
                .zip(entries.keys())
                .any(|(listed, key)| listed.as_str() != Some(*key))
        {
            return Err("暖机 Redis 键清单必须精确、唯一且按键名排序".into());
        }
        let owner_key = format!("{namespace}{OWNER_KEY}");
        let owner_entry = entries
            .get(owner_key.as_str())
            .ok_or("暖机 Redis 完整像缺少归属键")?;
        if owner_entry["sha256"] != hex::encode(Sha256::digest(owner.as_bytes())) {
            return Err("暖机 Redis 归属键内容与归属标记不同".into());
        }
        Ok(Self {
            namespace,
            owner,
            sentinel,
            entries,
        })
    }
}

fn producer_subjects(value: &Value) -> Result<BTreeMap<&str, Actor<'_>>> {
    let records = document::array(value, "暖机生产者会话")?;
    if records.len() != SESSION_COUNT {
        return Err("暖机生产者会话数量不符".into());
    }
    let mut actors = BTreeSet::new();
    let mut subjects = BTreeMap::new();
    for record in records {
        document::exact(
            record,
            &["tenant_id", "user_id", "sid_sha256"],
            "暖机生产者会话主体",
        )?;
        let tenant = tenant(&record["tenant_id"])?;
        let user = record["user_id"]
            .as_str()
            .and_then(positive_decimal)
            .ok_or("暖机生产者用户 ID 不是规范十进制字符串")?;
        let actor = (tenant, user);
        if !actors.insert(actor)
            || subjects
                .insert(hash(&record["sid_sha256"])?, actor)
                .is_some()
        {
            return Err("暖机生产者主体或会话摘要重复".into());
        }
    }
    Ok(subjects)
}

fn entry<'a>(key: &str, value: &'a Value, namespace: &str) -> Result<Option<Family<'a>>> {
    let relative = key
        .strip_prefix(namespace)
        .ok_or("暖机 Redis 条目超出已登记命名空间")?;
    if let Some(sid) = relative.strip_prefix(FAMILY_PREFIX) {
        document::exact(
            value,
            &["kind", "sha256", "expires_at_ms", "family"],
            "暖机 Redis 刷新会话条目",
        )?;
        hash(&value["sha256"])?;
        let family = family(&value["family"])?;
        let expected = family
            .absolute_exp
            .checked_mul(1_000)
            .ok_or("暖机 Redis 刷新会话到期时间溢出")?;
        if value["kind"] != "hash"
            || value["expires_at_ms"].as_i64() != Some(expected)
            || sid != family.sid_digest
        {
            return Err("暖机 Redis 刷新会话的类型、到期或摘要键绑定无效".into());
        }
        return Ok(Some(family));
    }

    document::exact(
        value,
        &["kind", "sha256", "expires_at_ms"],
        "暖机 Redis 原条目",
    )?;
    hash(&value["sha256"])?;
    let kind = ordinary_kind(relative).ok_or("暖机 Redis 完整像含未登记的键")?;
    let expiry = &value["expires_at_ms"];
    if value["kind"] != kind
        || match kind {
            "string" => !expiry.is_null(),
            _ => !expiry.as_i64().is_some_and(|ms| ms > 0),
        }
    {
        return Err("暖机 Redis 原条目类型或到期时间无效".into());
    }
    Ok(None)
}

fn ordinary_kind(relative: &str) -> Option<&'static str> {
    if relative == OWNER_KEY {
        return Some("string");
    }
    let (tenant, entry) = relative.strip_prefix("authorization:{")?.split_once("}:")?;
    if !valid_tenant(tenant) {
        return None;
    }
    if entry == "epoch" {
        return Some("string");
    }
    let (user, kind) = entry.strip_prefix("user:")?.split_once(':')?;
    positive_decimal(user)?;
    match kind {
        "version" => Some("string"),
        "snapshots:v4" => Some("hash"),
        _ => None,
    }
}

fn family(value: &Value) -> Result<Family<'_>> {
    document::exact(
        value,
        &[
            "tenant_id",
            "user_id",
            "sid_sha256",
            "rotated_at",
            "absolute_exp",
            "revoked",
            "never_rotated",
        ],
        "暖机刷新会话投影",
    )?;
    let user = value["user_id"]
        .as_i64()
        .filter(|id| *id > 0)
        .ok_or("暖机刷新会话用户 ID 无效")?;
    let rotated_at = value["rotated_at"]
        .as_i64()
        .filter(|seconds| *seconds >= 0)
        .ok_or("暖机刷新会话创建时间无效")?;
    let absolute_exp = value["absolute_exp"]
        .as_i64()
        .filter(|seconds| *seconds > rotated_at)
        .ok_or("暖机刷新会话绝对到期时间无效")?;
    Ok(Family {
        actor: (tenant(&value["tenant_id"])?, user),
        sid_digest: hash(&value["sid_sha256"])?,
        rotated_at,
        absolute_exp,
        revoked: document::boolean(&value["revoked"], "暖机刷新会话撤销状态")?,
        never_rotated: document::boolean(&value["never_rotated"], "暖机刷新会话轮转状态")?,
    })
}

fn hash(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|text| {
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| "暖机 Redis SHA-256 摘要无效".into())
}

fn tenant(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|text| valid_tenant(text))
        .ok_or_else(|| "暖机刷新会话租户无效".into())
}

fn valid_tenant(tenant: &str) -> bool {
    let bytes = tenant.as_bytes();
    (2..=64).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn positive_decimal(text: &str) -> Option<i64> {
    let value = text.parse::<i64>().ok()?;
    (value > 0 && value.to_string() == text).then_some(value)
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/source/runtime/warm_effects.rs"]
mod tests;
