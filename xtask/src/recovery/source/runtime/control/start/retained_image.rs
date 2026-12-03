//! 核对原重启封存与当前 START 前像之间的已登记变化。
use serde_json::{Value, json};

use crate::{
    Result,
    contract::sha256_hex,
    recovery::clone::native::{json as document, resources::common::scope_id},
};

const IMAGE_FIELDS: &[&str] = &[
    "databases",
    "schema",
    "objects",
    "owners",
    "redis",
    "storage",
];
const STORAGE_FIELDS: &[&str] = &["rustfs", "redis"];
const REDIS_FIELDS: &[&str] = &["keys", "owner", "sentinel", "existing"];
const REDIS_GENERATION_FIELDS: &[&str] = &["pid", "started", "run_id"];

pub(super) fn verify(before: &Value, current: &Value, successor_storage: &Value) -> Result<()> {
    document::exact(before, IMAGE_FIELDS, "原来源完整前像")?;
    document::exact(current, IMAGE_FIELDS, "新 START 完整前像")?;
    for field in ["databases", "schema", "objects", "owners"] {
        if before[field] != current[field] {
            return Err(format!("新 START 完整前像的 {field} 与原封存不同").into());
        }
    }
    verify_storage(&before["storage"], &current["storage"], successor_storage)?;
    verify_redis(&before["redis"], &current["redis"])
}

fn verify_storage(before: &Value, current: &Value, successor: &Value) -> Result<()> {
    document::exact(before, STORAGE_FIELDS, "原来源存储代次")?;
    document::exact(successor, STORAGE_FIELDS, "已登记来源存储后继")?;
    if current != successor {
        return Err("新 START 完整前像未绑定已登记 R98/S30 存储代次".into());
    }
    document::object(&before["rustfs"], "原来源 RustFS")?;
    document::object(&successor["rustfs"], "来源 RustFS 后继")?;
    let old = document::object(&before["redis"], "原来源 Redis 代次")?;
    let next = document::object(&successor["redis"], "来源 Redis 后继代次")?;
    if old.len() != next.len()
        || REDIS_GENERATION_FIELDS.iter().any(|field| {
            old.get(*field).is_none_or(Value::is_null)
                || next.get(*field).is_none_or(Value::is_null)
        })
        || old.iter().any(|(key, value)| {
            !REDIS_GENERATION_FIELDS.contains(&key.as_str()) && next.get(key) != Some(value)
        })
    {
        return Err("新 START 前像的 Redis 后继改变了原静态身份".into());
    }
    Ok(())
}

fn verify_redis(before: &Value, current: &Value) -> Result<()> {
    document::exact(before, REDIS_FIELDS, "原来源 Redis 暖态前像")?;
    document::exact(current, REDIS_FIELDS, "新 START Redis 暖态前像")?;
    let owner = document::text(&before["owner"], "原来源 Redis owner 值")?;
    let scope = owner
        .strip_prefix("ryframe-owner:v1:")
        .and_then(|tail| tail.strip_suffix(":redis"))
        .ok_or("原来源 Redis owner 值格式无效")?;
    scope_id(scope)?;
    let owner_key = format!("ryframe:{{{scope}}}:.ryframe-owner");
    let sentinel = document::text(&before["sentinel"], "原来源 Redis sentinel 值")?;
    let old_keys = document::array(&before["keys"], "原来源 Redis 键清单")?;
    let old_existing = document::object(&before["existing"], "原来源 Redis 暖态记录")?;
    let marker =
        json!({"kind":"string","sha256":sha256_hex(owner.as_bytes()),"expires_at_ms":null});
    if old_keys
        .iter()
        .filter(|key| *key == owner_key.as_str())
        .count()
        != 1
        || old_existing.get(&owner_key) != Some(&marker)
    {
        return Err("原来源 Redis 暖态前像缺少精确 owner 记录".into());
    }
    if *current
        != json!({
            "owner": owner, "sentinel": sentinel, "keys": [&owner_key], "existing": { (owner_key): marker },
        })
    {
        return Err("新 START Redis 前像必须仅包含原 owner 与原 sentinel".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/runtime/control/start/retained_image.rs"]
mod tests;
