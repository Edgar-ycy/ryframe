//! 在新登记的 Windows Redis 连接中核对原归属标记，或显式恢复完整空前像。
use super::{Registered, Result, Value, common, digest, document, json, model};
use crate::recovery::clone::native::target_verify::{
    fresh::initialize::marker,
    redis::{Client, info_matches, marker_image},
    storage::StorageInputs,
};
use std::{collections::BTreeMap, path::Path};

#[path = "../../../../../../../tests/unit/recovery/clone/native/cache/retained_markers.rs"]
#[cfg(test)]
mod tests;

pub(in crate::recovery) fn observe(
    backend: &Path,
    request: &Value,
    runtime: &Value,
    markers: &Value,
) -> Result<Value> {
    window(backend, request, runtime, markers, None)
}

pub(in crate::recovery) fn restore(
    backend: &Path,
    request: &Value,
    runtime: &Value,
    markers: &Value,
    before: &Value,
) -> Result<Value> {
    window(backend, request, runtime, markers, Some(before))
}

fn marker_request(markers: &Value) -> Result<Value> {
    document::exact(
        markers,
        &[
            "ownership_key",
            "ownership_value",
            "sentinel_key",
            "sentinel_value",
        ],
        "Windows Redis 原归属标记合同",
    )?;
    let owner_key = document::text(&markers["ownership_key"], "Windows Redis 原 owner 键")?;
    let scope = owner_key
        .strip_prefix("ryframe:{")
        .and_then(|key| key.strip_suffix("}:.ryframe-owner"))
        .ok_or("Windows Redis 原 owner 键缺少业务 scope")?;
    common::scope_id(scope)?;
    let sentinel_value = document::text(&markers["sentinel_value"], "Windows Redis 原哨兵值")?;
    if markers["ownership_value"] != format!("ryframe-owner:v1:{scope}:redis")
        || markers["sentinel_key"] != format!("ryframe:devex-fresh:{scope}:sentinel")
        || !sentinel_value
            .strip_prefix("devex-fresh:")
            .is_some_and(|id| !id.is_empty())
    {
        return Err("Windows Redis 原归属标记不属于登记 scope".into());
    }
    Ok(json!({
        "target":{"scope_id":scope},
        "reset":{"sentinel_key":markers["sentinel_key"],"sentinel_value":sentinel_value}
    }))
}

fn connection(client: &mut Client, redis: &Value) -> Result<()> {
    client.recheck_windows_peer()?;
    if !info_matches(redis, &client.command(&["INFO", "server"])?)? {
        return Err("Windows Redis 标记窗口的进程或运行代次与登记不同".into());
    }
    client.recheck_windows_peer()
}

fn window(
    backend: &Path,
    request: &Value,
    runtime: &Value,
    markers: &Value,
    before: Option<&Value>,
) -> Result<Value> {
    let marker_request = marker_request(markers)?;
    let registered = Registered::open(backend, Some(request), runtime)?;
    let result = (|| {
        registered.check_running()?;
        let port = u16::try_from(request["port"].as_u64().ok_or("Redis 端口无效")?)?;
        let password = model::password(&request["password"])?;
        let redis = &runtime["redis"];
        let mut client = Client::authenticated_windows(port, redis, password)?;
        let inputs = StorageInputs {
            backend,
            request: &marker_request,
            environment: &BTreeMap::new(),
            observation_dir: &registered.launch.output,
        };
        let observed = read_or_restore(&inputs, runtime, markers, before, &mut |parts| {
            if parts[0] == "EVAL" {
                registered.check_running()?;
                connection(&mut client, redis)?;
            }
            client.transaction_command(parts)
        });
        let after = if observed.is_ok() {
            connection(&mut client, redis)
        } else {
            client.recheck_windows_peer()
        }
        .and_then(|()| registered.check_running());
        match (observed, after) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(after)) => {
                Err(format!("{error}；Windows Redis 标记连接后验失败：{after}").into())
            }
        }
    })();
    registered.finish(result)
}

fn observation(
    inputs: &StorageInputs<'_>,
    runtime: &Value,
    markers: &Value,
    command: &mut (impl FnMut(&[&str]) -> Result<Value> + ?Sized),
) -> Result<Value> {
    let mut key_count = 0;
    let image = marker_image(inputs, &mut |parts: &[&str]| {
        let reply = command(parts)?;
        if parts[0] == "SCAN" {
            key_count += reply[1].as_array().map_or(0, Vec::len);
            if key_count > 10_000 {
                return Err("Windows Redis namespace 超出原缓存观察上限".into());
            }
        }
        Ok(reply)
    })?;
    let keys = document::array(&image["keys"], "Windows Redis 当前 namespace")?;
    let classification =
        if keys.is_empty() && image["owner"].is_null() && image["sentinel"].is_null() {
            "empty"
        } else if keys.contains(&markers["ownership_key"])
            && image["owner"] == markers["ownership_value"]
            && image["sentinel"] == markers["sentinel_value"]
        {
            "preserved"
        } else {
            return Err("Windows Redis 原 namespace 或标记既非完整空前像也非原归属".into());
        };
    Ok(json!({
        "process":runtime["process"],
        "run_id":runtime["redis"]["run_id"],
        "markers_sha256":digest::plan_hash(markers)?,
        "classification":classification,
        "image":image
    }))
}

fn read_or_restore(
    inputs: &StorageInputs<'_>,
    runtime: &Value,
    markers: &Value,
    before: Option<&Value>,
    command: &mut (impl FnMut(&[&str]) -> Result<Value> + ?Sized),
) -> Result<Value> {
    let observed = observation(inputs, runtime, markers, command)?;
    let Some(before) = before else {
        return Ok(observed);
    };
    if &observed != before || observed["classification"] != "empty" {
        return Err("Windows Redis 标记恢复要求同代并与原意图完全一致的空前像".into());
    }
    let response = marker::rebind(inputs.request, command)?;
    if response.as_i64() != Some(2) {
        return Err("Windows Redis 原子标记恢复应答未确认，须只读核对".into());
    }
    let after = observation(inputs, runtime, markers, command)?;
    if after["classification"] != "preserved"
        || after["image"]["keys"] != json!([markers["ownership_key"]])
    {
        return Err("Windows Redis 原子标记恢复未得到精确两标记后像，须只读核对".into());
    }
    Ok(json!({"atomic_result":2,"after":after}))
}
