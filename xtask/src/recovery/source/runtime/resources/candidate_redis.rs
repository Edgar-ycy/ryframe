//! 候选来源保留现用在线设备与刷新索引，收据只登记会话摘要。
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::{Uuid, Variant};

use crate::{Result, recovery::clone::native::json as document};

#[path = "candidate_redis/settle.rs"]
mod settle;
pub(super) use settle::observe as observe_settlement;
pub(in crate::recovery::source::evidence) use settle::verify_saved as verify_settlement;

const MAX_MEMBERS: u64 = 512;
const REFRESH_TENANT: &str = "v0.5:refresh-family-index:tenant:";
const REFRESH_USER: &str = "v0.5:refresh-family-index:tenant-user:";
const ONLINE_TENANT: &str = "online-user:index:tenant:";
const ONLINE_USER: &str = "online-user:index:user:";
const ONLINE_SESSION: &str = "online-user:session:";
const ONLINE_EVIDENCE: &str = ".observed-online-session-sha256:";

#[derive(Clone, Copy)]
enum Kind<'a> {
    Index {
        tenant: &'a str,
        user: Option<i64>,
        online: bool,
    },
    Online {
        tenant: &'a str,
        sid: &'a str,
    },
}

fn classify<'a>(relative: &'a str, scope: &str) -> Option<Kind<'a>> {
    for (prefix, online, user) in [
        (REFRESH_TENANT, false, false),
        (REFRESH_USER, false, true),
        (ONLINE_TENANT, true, false),
        (ONLINE_USER, true, true),
    ] {
        if let Some(tail) = relative.strip_prefix(prefix) {
            let (tenant, user) = if user {
                let (tenant, text) = tail.split_once(':')?;
                let id = text.parse::<i64>().ok()?;
                if id <= 0 || id.to_string() != text {
                    return None;
                }
                (tenant, Some(id))
            } else {
                (tail, None)
            };
            return tenant_in_scope(tenant, scope).then_some(Kind::Index {
                tenant,
                user,
                online,
            });
        }
    }
    let (tenant, sid) = relative.strip_prefix(ONLINE_SESSION)?.split_once(':')?;
    (tenant_in_scope(tenant, scope) && valid_sid(sid)).then_some(Kind::Online { tenant, sid })
}

fn tenant_in_scope(tenant: &str, scope: &str) -> bool {
    tenant == "system" || (1..=10).any(|index| tenant == format!("{scope}-{index:02}"))
}

fn valid_sid(sid: &str) -> bool {
    sid.strip_prefix("s-")
        .and_then(|raw| Uuid::parse_str(raw).ok().map(|uuid| (raw, uuid)))
        .is_some_and(|(raw, uuid)| {
            uuid.get_version_num() == 4
                && uuid.get_variant() == Variant::RFC4122
                && uuid.hyphenated().to_string() == raw
        })
}

fn valid_sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, b'a'..=b'f'))
}

fn sha(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

pub(super) fn accepts(namespace: &str, scope: &str, key: &str) -> bool {
    key.strip_prefix(namespace)
        .and_then(|relative| classify(relative, scope))
        .is_some()
}

pub(super) fn evidence_name(namespace: &str, scope: &str, key: &str) -> Option<String> {
    let relative = key.strip_prefix(namespace)?;
    match classify(relative, scope)? {
        Kind::Online { sid, .. } => Some(format!("{namespace}{ONLINE_EVIDENCE}{}", sha(sid))),
        Kind::Index { .. } => Some(key.to_owned()),
    }
}

pub(super) fn read(
    namespace: &str,
    scope: &str,
    key: &str,
    now_ms: i64,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
) -> Result<(String, Value)> {
    let relative = key
        .strip_prefix(namespace)
        .ok_or("候选 Redis 索引超出实际命名空间")?;
    let kind = classify(relative, scope).ok_or("候选 Redis 索引没有已登记类型或租户")?;
    let expiry = command(&["PEXPIRETIME", key])?
        .as_i64()
        .filter(|expiry| *expiry > now_ms && *expiry <= now_ms.saturating_add(604_801_000))
        .ok_or("候选 Redis 在线设备或索引缺少有效的绝对期限")?;
    let name = evidence_name(namespace, scope, key).ok_or("候选 Redis 索引证据名称无效")?;
    let value = match kind {
        Kind::Index {
            tenant,
            user,
            online,
        } => index(key, expiry, tenant, user, online, command)?,
        Kind::Online { tenant, sid } => online(key, expiry, tenant, sid, command)?,
    };
    Ok((name, value))
}

fn index(
    key: &str,
    expiry: i64,
    tenant: &str,
    user: Option<i64>,
    online: bool,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Value> {
    if command(&["TYPE", key])? != "set" {
        return Err("候选在线设备索引不是 Redis set".into());
    }
    let count = command(&["SCARD", key])?
        .as_u64()
        .filter(|value| (1..=MAX_MEMBERS).contains(value))
        .ok_or("候选在线设备索引成员数超出有限读取范围")?;
    let response = command(&["SMEMBERS", key])?;
    let rows = document::array(&response, "候选在线设备索引成员")?;
    let mut members = BTreeSet::new();
    for member in rows {
        let sid = document::text(member, "候选索引会话")?;
        if !valid_sid(sid) || !members.insert(sha(sid)) {
            return Err("候选在线设备索引成员无效或重复".into());
        }
    }
    if count != members.len() as u64 {
        return Err("候选在线设备索引成员在观察中变化".into());
    }
    Ok(
        json!({"kind":if online {"online-index"} else {"refresh-index"},
        "tenant_id":tenant,"user_id":user,"expires_at_ms":expiry,"members":members}),
    )
}

fn online(
    key: &str,
    expiry: i64,
    tenant: &str,
    sid: &str,
    command: &mut impl FnMut(&[&str]) -> Result<Value>,
) -> Result<Value> {
    if command(&["TYPE", key])? != "string"
        || !command(&["STRLEN", key])?
            .as_u64()
            .is_some_and(|size| (1..=16_384).contains(&size))
    {
        return Err("候选在线设备元数据超过读取边界或实际类型不同".into());
    }
    let raw = command(&["GET", key])?;
    let raw = document::text(&raw, "候选在线设备元数据")?;
    let value = document::parse_fragment(raw, "候选在线设备元数据")?;
    document::exact(
        &value,
        &[
            "sid",
            "tenant_id",
            "user_id",
            "username",
            "dept_name",
            "ipaddr",
            "login_location",
            "browser",
            "os",
            "login_time",
            "last_access_time",
            "absolute_exp",
        ],
        "候选在线设备元数据",
    )?;
    let user = value["user_id"]
        .as_i64()
        .filter(|id| *id > 0)
        .ok_or("候选在线设备用户无效")?;
    let absolute = value["absolute_exp"]
        .as_i64()
        .and_then(|seconds| seconds.checked_mul(1000))
        .ok_or("候选在线设备租期无效")?;
    if value["tenant_id"] != tenant
        || value["sid"] != sid
        || !(absolute..=absolute.saturating_add(999)).contains(&expiry)
    {
        return Err("候选在线设备身份或过期时间与原会话不同".into());
    }
    Ok(
        json!({"kind":"online-session","tenant_id":tenant,"user_id":user,
        "sid_sha256":sha(sid),"expires_at_ms":expiry,"absolute_exp_ms":absolute,"sha256":sha(raw)}),
    )
}

pub(in crate::recovery::source::evidence) fn verify_projection(
    namespace: &str,
    original: &Value,
    entries: &Value,
) -> Result<()> {
    let primary = document::object(original, "候选原刷新会话")?;
    let entries = document::object(entries, "候选索引和在线设备")?;
    let mut required_indices = BTreeMap::<String, BTreeSet<String>>::new();
    let scope = namespace
        .strip_prefix("ryframe:{")
        .and_then(|value| value.strip_suffix("}:"))
        .ok_or("候选 Redis 证据命名空间不符")?;
    for (key, value) in entries
        .iter()
        .filter(|(_, value)| value["kind"] == "online-session")
    {
        let sid = document::text(&value["sid_sha256"], "候选原在线设备会话摘要")?;
        let tenant = document::text(&value["tenant_id"], "候选原在线设备租户")?;
        let user = value["user_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or("候选在线设备无效")?;
        if key != &format!("{namespace}{ONLINE_EVIDENCE}{sid}")
            || !tenant_in_scope(tenant, scope)
            || !valid_sha(sid)
            || !value["sha256"].as_str().is_some_and(valid_sha)
        {
            return Err("候选在线设备证据键、租户或摘要无效".into());
        }
        let family = primary
            .get(&super::warm_redis::family_key(namespace, sid))
            .ok_or("候选在线设备缺少同一原刷新会话族")?;
        // 改密撤销刷新族后，在线设备和在线索引可保留到清理时。
        // 两类设备都须与原族完全匹配，只有未撤销的族参与下方刷新索引重建。
        let absolute = value["absolute_exp_ms"]
            .as_i64()
            .filter(|ms| *ms > 0)
            .ok_or("候选在线设备缺少绝对期限")?;
        if !family["family"]["revoked"].is_boolean()
            || family["family"]["sid_sha256"] != sid
            || !value["expires_at_ms"]
                .as_i64()
                .is_some_and(|ms| (absolute..=absolute.saturating_add(999)).contains(&ms))
            || family["family"]["tenant_id"] != tenant
            || family["family"]["user_id"] != json!(user)
            || family["expires_at_ms"] != value["absolute_exp_ms"]
        {
            return Err("候选在线设备与同一原刷新会话族不符".into());
        }
        for key in [
            format!("{namespace}{ONLINE_TENANT}{tenant}"),
            format!("{namespace}{ONLINE_USER}{tenant}:{user}"),
        ] {
            required_indices
                .entry(key)
                .or_default()
                .insert(sid.to_owned());
        }
    }
    for value in primary
        .values()
        .filter(|value| value["family"]["revoked"] == false)
    {
        let family = &value["family"];
        let sid = document::text(&family["sid_sha256"], "候选原刷新会话摘要")?;
        let tenant = document::text(&family["tenant_id"], "候选原刷新会话租户")?;
        let user = family["user_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or("候选原刷新会话用户无效")?;
        for key in [
            format!("{namespace}{REFRESH_TENANT}{tenant}"),
            format!("{namespace}{REFRESH_USER}{tenant}:{user}"),
        ] {
            required_indices
                .entry(key)
                .or_default()
                .insert(sid.to_owned());
        }
    }
    for (key, value) in entries
        .iter()
        .filter(|(_, value)| value["kind"] != "online-session")
    {
        let expected = required_indices
            .remove(key)
            .ok_or("候选索引超出实际注册会话")?;
        verify_membership(namespace, scope, key, value, &expected, primary)?;
    }
    if !required_indices.is_empty() {
        return Err("候选现用会话缺少真实索引成员证明".into());
    }
    Ok(())
}

fn verify_membership(
    namespace: &str,
    scope: &str,
    key: &str,
    value: &Value,
    expected: &BTreeSet<String>,
    primary: &serde_json::Map<String, Value>,
) -> Result<()> {
    let Some(Kind::Index {
        tenant,
        user,
        online,
    }) = key
        .strip_prefix(namespace)
        .and_then(|key| classify(key, scope))
    else {
        return Err("候选索引证据类型、名称或租户无效".into());
    };
    if value["kind"]
        != if online {
            "online-index"
        } else {
            "refresh-index"
        }
        || value["tenant_id"] != tenant
        || value["user_id"] != json!(user)
        || value["members"] != json!(expected)
    {
        return Err("候选索引成员与实际在线设备或活跃刷新族不一致".into());
    }
    let latest = expected.iter().try_fold(0_i64, |latest, sid| {
        let family = primary
            .get(&super::warm_redis::family_key(namespace, sid))
            .ok_or("候选索引缺少原刷新会话")?;
        let expiry = family["expires_at_ms"]
            .as_i64()
            .ok_or("候选索引成员缺少期限")?;
        Ok::<_, Box<dyn std::error::Error>>(latest.max(expiry))
    })?;
    if value["expires_at_ms"]
        .as_i64()
        .is_none_or(|expiry| expiry < latest)
    {
        return Err("候选索引先于任一已登记成员到期".into());
    }
    Ok(())
}

pub(in crate::recovery::source::evidence) fn verify_after(
    before: &Value,
    after: &Value,
    sessions: &Value,
) -> Result<Value> {
    let before = document::object(&before["candidate_session_entries"], "候选原在线设备和索引")?;
    let after = document::object(
        &after["candidate_session_entries"],
        "候选业务后在线设备和索引",
    )?;
    if before.len() != after.len() || before.keys().any(|key| !after.contains_key(key)) {
        return Err("候选原在线设备或活跃索引在本轮业务后缺失或增加".into());
    }
    let sessions = document::array(sessions, "候选业务本轮注销会话")?;
    let mut extended = Vec::new();
    for (key, original) in before {
        let current = &after[key];
        if original == current {
            continue;
        }
        let kind = document::text(&original["kind"], "候选 Redis 原索引类型")?;
        if !matches!(kind, "refresh-index" | "online-index") {
            return Err("候选原在线设备元数据或期限变化".into());
        }
        let old = original["expires_at_ms"]
            .as_i64()
            .ok_or("候选原索引期限无效")?;
        let next = current["expires_at_ms"]
            .as_i64()
            .ok_or("候选后像索引期限无效")?;
        let mut expected = original.clone();
        expected["expires_at_ms"] = json!(next);
        let matching = sessions.iter().any(|session| {
            let expiry = session["absolute_exp"]
                .as_i64()
                .and_then(|seconds| seconds.checked_mul(1000));
            original["tenant_id"] == session["tenant_id"]
                && (original["user_id"].is_null()
                    || original["user_id"]
                        .as_i64()
                        .map(|id| id.to_string())
                        .as_deref()
                        == session["user_id"].as_str())
                && expiry.is_some_and(|exp| {
                    next == exp
                        || kind == "online-index" && (exp..=exp.saturating_add(999)).contains(&next)
                })
        });
        if current != &expected || next <= old || !matching {
            return Err("候选原索引成员变化或期限延长无法归属本轮注销会话".into());
        }
        extended.push(json!({"key":key,"before":old,"after":next}));
    }
    Ok(json!({"preserved_entries":before.len(),"extended_indexes":extended}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_online_indexes_bind_the_numeric_family_user() -> Result<()> {
        let namespace = "ryframe:{seed-a}:";
        let tenant = "seed-a-01";
        let sid = "c".repeat(64);
        let family_key = super::super::warm_redis::family_key(namespace, &sid);
        let family = json!({(family_key):{"expires_at_ms":2000,"family":{"sid_sha256":sid,"tenant_id":tenant,"user_id":7,"revoked":false}}});
        let device = format!("{namespace}{ONLINE_EVIDENCE}{sid}");
        let mut entries = json!({(device.clone()):{"kind":"online-session","tenant_id":tenant,"user_id":7,"sid_sha256":sid,"sha256":"a".repeat(64),"absolute_exp_ms":2000,"expires_at_ms":2001}});
        for (name, kind, user) in [
            (format!("{REFRESH_TENANT}{tenant}"), "refresh-index", None),
            (
                format!("{REFRESH_USER}{tenant}:7"),
                "refresh-index",
                Some(7),
            ),
            (format!("{ONLINE_TENANT}{tenant}"), "online-index", None),
            (format!("{ONLINE_USER}{tenant}:7"), "online-index", Some(7)),
        ] {
            entries[format!("{namespace}{name}")] = json!({"kind":kind,"tenant_id":tenant,"user_id":user,"expires_at_ms":2001,"members":[sid]});
        }
        verify_projection(namespace, &family, &entries)?;
        // 同一用户改密后再次登录，旧设备仍可见于在线索引，但不能参与刷新。
        let old = "b".repeat(64);
        let old_key = super::super::warm_redis::family_key(namespace, &old);
        let old_device = format!("{namespace}{ONLINE_EVIDENCE}{old}");
        let mut family = family;
        family[&old_key] = json!({"expires_at_ms":1000,"family":{"sid_sha256":old,"tenant_id":tenant,"user_id":7,"revoked":true}});
        entries[&old_device] = json!({"kind":"online-session","tenant_id":tenant,"user_id":7,"sid_sha256":old,"sha256":"d".repeat(64),"absolute_exp_ms":1000,"expires_at_ms":1999});
        for name in [
            format!("{ONLINE_TENANT}{tenant}"),
            format!("{ONLINE_USER}{tenant}:7"),
        ] {
            entries[format!("{namespace}{name}")]["members"] = json!([old, sid]);
        }
        verify_projection(namespace, &family, &entries)?;
        for name in [
            format!("{REFRESH_TENANT}{tenant}"),
            format!("{REFRESH_USER}{tenant}:7"),
        ] {
            let mut invalid = entries.clone();
            invalid[format!("{namespace}{name}")]["members"] = json!([old, sid]);
            assert!(verify_projection(namespace, &family, &invalid).is_err());
        }
        for (field, changed) in [
            ("user_id", json!(9)),
            ("tenant_id", json!("seed-a-02")),
            ("absolute_exp_ms", json!(999)),
            ("expires_at_ms", json!(2000)),
        ] {
            let mut invalid = entries.clone();
            invalid[&old_device][field] = changed;
            assert!(verify_projection(namespace, &family, &invalid).is_err());
        }
        let mut missing = family.clone();
        missing.as_object_mut().unwrap().remove(&old_key);
        assert!(verify_projection(namespace, &missing, &entries).is_err());
        let before = json!({"candidate_session_entries":entries});
        let mut after = before.clone();
        after["candidate_session_entries"][&old_device]["sha256"] = json!("e".repeat(64));
        assert!(verify_after(&before, &after, &json!([])).is_err());
        entries[device]["user_id"] = json!(8);
        assert!(verify_projection(namespace, &family, &entries).is_err());
        Ok(())
    }

    #[test]
    fn candidate_index_extension_requires_real_same_actor_membership() -> Result<()> {
        let before = json!({"candidate_session_entries":{"index":{
            "kind":"refresh-index","tenant_id":"seed-a-01","user_id":7,"expires_at_ms":1000,"members":["fixed"]
        }}});
        let mut after = before.clone();
        after["candidate_session_entries"]["index"]["expires_at_ms"] = json!(2000);
        let sessions = json!([{"tenant_id":"seed-a-01","user_id":"7","absolute_exp":2}]);
        verify_after(&before, &after, &sessions)?;
        after["candidate_session_entries"]["index"]["members"] = json!(["other"]);
        assert!(verify_after(&before, &after, &sessions).is_err());
        let mut unrelated = before.clone();
        unrelated["candidate_session_entries"]["index"]["expires_at_ms"] = json!(3000);
        assert!(verify_after(&before, &unrelated, &sessions).is_err());
        Ok(())
    }
}
