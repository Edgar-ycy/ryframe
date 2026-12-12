//! 只观察原数据准备的限流计数、授权快照和幂等回包自然过期。
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{warm_redis, warm_transient};

#[path = "dataset_idempotency.rs"]
mod dataset_idempotency;
use crate::{
    Result,
    recovery::clone::native::{
        json as document,
        target_verify::{
            redis::{self, Client},
            storage::StorageInputs,
        },
    },
    recovery::source::evidence::reference_workflow::DatasetProof,
};

pub(in crate::recovery::source::evidence) fn observe(
    inputs: &StorageInputs<'_>,
    runtime: &Value,
    execution: &Path,
    dataset: &DatasetProof,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let scope = inputs.target_scope()?;
    let namespace = format!("ryframe:{{{scope}}}:");
    let rates =
        warm_transient::dataset_rate_keys(&namespace, scope, &dataset.dataset.value["tenants"])?;
    let expected = dataset_idempotency::expected(execution, dataset, &namespace)?;
    let mut client = Client::authenticated(inputs, runtime)?;
    let deadline = Instant::now() + Duration::from_secs(305);
    let mut original = None;
    loop {
        checkpoint()?;
        let now = redis_time(&mut client)?;
        current_runtime(&mut client, runtime)?;
        let values =
            warm_redis::read_markers(inputs, &mut |parts| client.transaction_command(parts))?;
        if values["owner"] != format!("ryframe-owner:v1:{scope}:redis")
            || values["sentinel"] != inputs.request["reset"]["sentinel_value"]
        {
            return Err("候选 Redis 自然过期观察期间归属或原哨兵不符".into());
        }
        let keys: BTreeSet<_> = document::array(&values["keys"], "候选 Redis 初始化后的当前键")?
            .iter()
            .map(|key| document::text(key, "候选 Redis 当前键"))
            .collect::<Result<_>>()?;
        let current = read_temporary(&mut client, &namespace, &rates, &expected, &keys, now)?;
        if let Some(before) = &original {
            require_decay(before, &current, now)?;
        } else {
            original = Some(current.clone());
        }
        if current.is_empty() {
            current_runtime(&mut client, runtime)?;
            checkpoint()?;
            for input in &expected.activations {
                input.assert_unchanged()?;
            }
            let proofs: Vec<_> = expected
                .activations
                .iter()
                .map(crate::recovery::inputs::document::binding)
                .collect();
            return Ok(
                json!({"format_version":1,"kind":"restore-candidate-dataset-redis-expiry",
                "observations":original,"all_absent_at_ms":now,"activations":proofs,"runtime":{"pid":runtime["pid"],"started":runtime["started"],"run_id":runtime["run_id"]},"remote_writes":0}),
            );
        }
        if Instant::now() >= deadline {
            return Err("候选数据准备临时键没有在原期限内全部自然过期".into());
        }
        std::thread::sleep(Duration::from_millis(350));
    }
}

fn read_temporary(
    client: &mut Client,
    namespace: &str,
    rates: &BTreeSet<String>,
    expected: &dataset_idempotency::Expected,
    keys: &BTreeSet<&str>,
    now: i64,
) -> Result<BTreeMap<String, Value>> {
    let mut current = BTreeMap::new();
    for key in keys {
        let kind = if rates.contains(*key) {
            Some(("rate-limit", 60_000))
        } else if expected.snapshots.contains(*key) {
            Some(("authorization", 300_000))
        } else {
            None
        };
        if let Some((kind, ttl)) = kind {
            if let Some(bound) = temporary(client, key, now, kind, ttl)? {
                current.insert((*key).to_owned(), bound);
            }
        }
    }
    let mut fingerprints = BTreeSet::new();
    for base in dataset_idempotency::pairs(namespace, keys)? {
        if let Some(value) = dataset_idempotency::read(client, &base, &expected.posts, now)? {
            let fingerprint = document::text(&value["fingerprint"], "候选原幂等指纹")?.to_owned();
            if !fingerprints.insert(fingerprint) {
                return Err("候选两条幂等记录指向同一个原数据请求".into());
            }
            current.insert(base, value);
        }
    }
    Ok(current)
}

pub(in crate::recovery::source::evidence) fn verify_saved(
    value: &Value,
    execution: &Path,
    dataset: &DatasetProof,
    runtime: &Value,
) -> Result<()> {
    document::exact(
        value,
        &[
            "format_version",
            "kind",
            "observations",
            "all_absent_at_ms",
            "activations",
            "runtime",
            "remote_writes",
        ],
        "候选原数据 Redis 自然过期收据",
    )?;
    let scope = document::text(
        &dataset.plan.value["source"]["scope_id"],
        "候选原数据 scope",
    )?;
    let namespace = format!("ryframe:{{{scope}}}:");
    let expected = dataset_idempotency::expected(execution, dataset, &namespace)?;
    let rates =
        warm_transient::dataset_rate_keys(&namespace, scope, &dataset.dataset.value["tenants"])?;
    let proofs: Vec<_> = expected
        .activations
        .iter()
        .map(crate::recovery::inputs::document::binding)
        .collect();
    let absent = value["all_absent_at_ms"]
        .as_i64()
        .filter(|at| *at > 0)
        .ok_or("候选临时状态清空观察时钟无效")?;
    if value["format_version"] != 1
        || value["kind"] != "restore-candidate-dataset-redis-expiry"
        || value["remote_writes"] != 0
        || value["activations"] != json!(proofs)
        || value["runtime"]
            != json!({"pid":runtime["pid"],"started":runtime["started"],"run_id":runtime["run_id"]})
    {
        return Err("候选原数据临时状态收据与数据、代次或只读约束不符".into());
    }
    let mut fingerprints = BTreeSet::new();
    for (key, entry) in document::object(&value["observations"], "候选原数据临时键观察")?
    {
        let kind = document::text(&entry["kind"], "候选原数据临时键类别")?;
        if kind == "idempotency" {
            document::exact(
                entry,
                &["kind", "expires_at_ms", "fingerprint", "sha256"],
                "候选幂等键观察",
            )?;
            let digest = document::text(&entry["fingerprint"], "候选幂等请求观察")?;
            if !dataset_idempotency::valid_base(&namespace, key)
                || !expected.posts.contains_key(digest)
                || !fingerprints.insert(digest)
            {
                return Err("候选幂等键观察无法归属于唯一确认岗位请求".into());
            }
        } else {
            document::exact(
                entry,
                &["kind", "expires_at_ms", "sha256"],
                "候选限流或授权键观察",
            )?;
            if !(kind == "rate-limit" && rates.contains(key)
                || kind == "authorization" && expected.snapshots.contains(key))
            {
                return Err("候选原数据临时键超出已核验主体范围".into());
            }
        }
        if !entry["expires_at_ms"]
            .as_i64()
            .is_some_and(|expires| (1..=absent).contains(&expires))
            || !entry["sha256"].as_str().is_some_and(super::valid_sha)
        {
            return Err("候选原数据临时键期限或字节摘要无效".into());
        }
    }
    Ok(())
}

fn current_runtime(client: &mut Client, runtime: &Value) -> Result<()> {
    #[cfg(windows)]
    client.recheck_windows_peer()?;
    if !redis::info_matches(runtime, &client.transaction_command(&["INFO", "server"])?)? {
        return Err("等待原数据准备键自然过期期间 Redis 代次变化".into());
    }
    Ok(())
}

fn redis_time(client: &mut Client) -> Result<i64> {
    warm_redis::server_time_ms(&client.transaction_command(&["TIME"])?)
}

fn temporary(
    client: &mut Client,
    key: &str,
    now: i64,
    kind: &str,
    ttl: i64,
) -> Result<Option<Value>> {
    let expiry = client
        .transaction_command(&["PEXPIRETIME", key])?
        .as_i64()
        .ok_or("候选数据准备临时键缺少绝对期限")?;
    if expiry == -2 {
        return Ok(None);
    }
    if !(now..=now.saturating_add(ttl)).contains(&expiry) {
        return Err("候选数据准备临时键期限超出原产品约束".into());
    }
    let value = if kind == "rate-limit" {
        if client.transaction_command(&["TYPE", key])? != "string"
            || !client
                .transaction_command(&["STRLEN", key])?
                .as_u64()
                .is_some_and(|value| (1..=20).contains(&value))
        {
            return Err("候选数据准备限流键不是已登记计数".into());
        }
        let value = client.transaction_command(&["GET", key])?;
        let raw = document::text(&value, "候选原限流计数")?;
        if raw.parse::<u64>().is_err() {
            return Err("候选数据准备限流键计数无效".into());
        }
        value
    } else {
        if client.transaction_command(&["HLEN", key])? != 1 {
            return Err("候选原授权快照字段数量不同".into());
        }
        client.transaction_command(&["HGETALL", key])?
    };
    if client.transaction_command(&["PEXPIRETIME", key])?.as_i64() != Some(expiry) {
        return Err("候选数据准备临时键在只读观察中发生变化".into());
    }
    Ok(Some(json!({"kind":kind,"expires_at_ms":expiry,
        "sha256":hex::encode(Sha256::digest(serde_json::to_vec(&value)?))})))
}

fn require_decay(
    before: &BTreeMap<String, Value>,
    current: &BTreeMap<String, Value>,
    now: i64,
) -> Result<()> {
    if current
        .iter()
        .any(|(key, value)| before.get(key) != Some(value))
        || before.iter().any(|(key, value)| {
            !current.contains_key(key)
                && value["expires_at_ms"]
                    .as_i64()
                    .is_none_or(|expiry| expiry > now)
        })
    {
        return Err("候选数据准备临时键在原期限前变化、移除或被重新创建".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_temporary_keys_need_unchanged_values_until_recorded_expiry() -> Result<()> {
        let original = BTreeMap::from([(
            "first".to_owned(),
            json!({"expires_at_ms":2000,"sha256":"original"}),
        )]);
        require_decay(&original, &original, 1999)?;
        assert!(require_decay(&original, &BTreeMap::new(), 1999).is_err());
        require_decay(&original, &BTreeMap::new(), 2000)?;
        let mutated = BTreeMap::from([(
            "first".to_owned(),
            json!({"expires_at_ms":2000,"sha256":"mutated"}),
        )]);
        assert!(require_decay(&original, &mutated, 1999).is_err());
        Ok(())
    }
}
