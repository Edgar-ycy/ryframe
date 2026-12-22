//! 限本次独立测量的四库分配。只核对登记原件，不连接服务或授予权限。
use std::{collections::BTreeSet, fs, path::Path};

use serde_json::{Value, json};

use super::{KEYS, Kind, file_binding, read_json, review_ports};
use crate::{
    Result,
    recovery::{
        clone::native::{cache::binding::source::relationship::paths_overlap, resources::common},
        inputs::document::{self, Document},
    },
};

const UUID: &str = "4eb00f42-e808-11f1-a003-5847ca786498";
const SCOPE: &str = "fixture-candidate-v1p16r5";
const PORT: u16 = 34410;
const NAMES: [&str; 4] = [
    "ryframe_b1dx61124_ctl",
    "ryframe_b1dx61124_shr",
    "ryframe_b1dx61124_da",
    "ryframe_b1dx61124_db",
];
const R2: &str = "af96d1b7dc1a0177e39b585f0f7dae541cc5a57e08d7a66c79b5e4ffaded23dc";
const ALLOCATION: &str = "7929aac9f07543b560ada4b0ffc15813ca7418822e2f3b3b6bf01adc1ba74baa";
const VERIFIED: &str = "880d6b756a2ff18d19fce2f4a15040c79c14728452fe8f21e01168091b4cee67";

pub(super) fn apply(root: &Path, path: &Path, review: &mut Value, secrets: &Value) -> Result<()> {
    if review.get("registered_databases").is_some() {
        return Err("正式候选模板不得附带测量四库登记".into());
    }
    let binding = registration(root, path, review, secrets)?;
    assign(review, binding)
}

fn assign(review: &mut Value, binding: Value) -> Result<()> {
    let target = &mut review["scopes"]["candidate"];
    names(target, false)?;
    let rows = target["databases"].as_array_mut().ok_or("测量四库缺失")?;
    for (row, name) in rows.iter_mut().zip(NAMES) {
        row["database"] = json!(name);
    }
    review["registered_databases"] = binding;
    Ok(())
}

pub(in crate::recovery::fixture_control) fn verify(
    root: &Path,
    review: &Value,
    secrets: &Value,
) -> Result<()> {
    let target = &review["scopes"]["candidate"];
    let Some(binding) = review.get("registered_databases") else {
        if target["scope_id"] == SCOPE {
            names(target, false)?;
        }
        return Ok(());
    };
    let path = document::binding_shape(binding, "测量四库登记")?.path;
    if registration(root, &path, review, secrets)? != *binding {
        return Err("测量四库登记在签发后变化".into());
    }
    Ok(())
}

fn registration(root: &Path, path: &Path, review: &Value, secrets: &Value) -> Result<Value> {
    let base = root.join(".local-tests");
    let directory = base.join("p16r5");
    if path != directory.join("registered-databases.json") {
        return Err("测量四库登记路径不符".into());
    }
    let descriptor = single(root, path)?;
    let allocation = single(root, &directory.join("first-live-r2-result.json"))?;
    let verified = single(root, &directory.join("measurement-grants-verified.json"))?;
    let old = single(root, &base.join("p16r4/review-r200.json"))?;
    if old.sha256() != R2
        || allocation.raw.len() != 769
        || allocation.sha256() != ALLOCATION
        || verified.raw.len() != 899
        || verified.sha256() != VERIFIED
    {
        return Err("测量原审阅、分配或授权复核原件与登记不同".into());
    }
    receipts(&allocation.value, &verified.value)?;
    isolated(review, &old.value, secrets)?;
    let before = secret_set(&old.value["measurement_secret_set"])?;
    let current = secret_set(&secrets["receipt"])?;
    let client = credentials(&before, &current, &secrets["client"])?;
    check_descriptor(
        &descriptor.value,
        &document::binding(&allocation),
        &document::binding(&verified),
        client,
    )?;
    for item in [&allocation, &verified, &old, &descriptor] {
        item.assert_unchanged()?;
    }
    Ok(document::binding(&descriptor))
}

fn single(root: &Path, path: &Path) -> Result<Document> {
    let item = document::read(path, root, "测量四库原件")?;
    if common::link_count_for(path, &fs::symlink_metadata(path)?)? != 1
        || file_binding(path, "测量四库原件")? != document::binding(&item)
    {
        return Err("测量四库原件须为独立且路径规范的同一文件".into());
    }
    Ok(item)
}

fn check_descriptor(
    input: &Value,
    allocation: &Value,
    verified: &Value,
    client: &Value,
) -> Result<()> {
    let databases = KEYS
        .iter()
        .zip(NAMES)
        .map(|((key, _, _), name)| ((*key).to_owned(), json!(name)))
        .collect::<serde_json::Map<_, _>>();
    let expected = json!({
        "format_version":1, "kind":"p16-registered-databases",
        "plan_id":"v1p16r5", "scope_id":SCOPE, "server_uuid":UUID, "port":PORT,
        "allocation":allocation, "verified":verified, "client":client, "databases":databases,
    });
    if *input != expected {
        return Err("测量四库描述文件与原分配、授权复核、客户端或逻辑映射不同".into());
    }
    Ok(())
}

fn receipts(first: &Value, verified: &Value) -> Result<()> {
    if first["stage"] != "completed"
        || first["scope"] != "candidate-b1dx61124-r1"
        || first["authority"]["endpoint"] != "127.0.0.1:34410"
        || first["uuid"] != UUID
        || first["four_exact_schema_grants_verified"] != true
        || first["business_schema_count"] != 0
        || first["schema_names"] != json!(NAMES)
        || first["graceful_shutdown"] != true
        || first["job_empty"] != true
        || first["remaining_listeners"] != 0
        || verified["instance"] != UUID
        || verified["ssl_mode"] != "VERIFY_CA"
        || verified["tls"] != "TLS_AES_256_GCM_SHA384"
        || verified["global"] != "USAGE"
        || verified["recorded_at"] != "2026-12-22T12:29:51.8154974+08:00"
    {
        return Err("原测量授权或当前 TLS 实例核验不符".into());
    }
    let existing = ["dedicated_a", "dedicated_b", "shared", "shared_control"]
        .map(|key| format!("ryframe_fx_v1p16r4_candidate_{key}"));
    let mut names = NAMES;
    names.sort_unstable();
    let grants = std::iter::once("*.*".to_owned())
        .chain(
            names
                .into_iter()
                .chain(existing.iter().map(String::as_str))
                .map(|name| format!("`{}`.*", name.replace('_', "\\_"))),
        )
        .collect::<Vec<_>>();
    let existing = existing
        .iter()
        .map(|name| format!("existing {name}"))
        .collect::<Vec<_>>();
    if verified["existing"] != json!(existing) || verified["grants"] != json!(grants) {
        return Err("测量授权范围、原四库或未建库前像不符".into());
    }
    Ok(())
}

fn isolated(review: &Value, old: &Value, secrets: &Value) -> Result<()> {
    let target = &review["scopes"]["candidate"];
    if Kind::read(review)? != Kind::B1RuntimeMeasurement
        || review["id"] != "fixture-v1p16r5"
        || target["scope_id"] != SCOPE
        || review["measurement_secret_set"] != secrets["receipt"]
        || review["measurement_secret_set"] == old["measurement_secret_set"]
        || paths_overlap(
            document::text(&review["future_root"], "新测量根")?,
            document::text(&old["future_root"], "原测量根")?,
        )
    {
        return Err("已登记四库仅允许独立的新测量范围和私有集".into());
    }
    let ports = review_ports(review, &["candidate"])?;
    if ports.len() != 7 || ports.iter().any(|&port|
        matches!(port, 34411..=34417 | 34530 | 34532 | 34534 | 34536..=34538 | 34666..=34668 | 54520))
    {
        return Err("测量端口与保留的原测量或正式恢复目标重叠".into());
    }
    if review.get("registered_databases").is_some() {
        names(target, true)?;
    }
    for row in document::array(&target["databases"], "测量四库")? {
        if row["host"] != "127.0.0.1"
            || row["port"] != PORT
            || row["expected_server_uuid"] != UUID
            || row["connection_file"] != secrets["client"]["path"]
        {
            return Err("测量数据库实例或受管客户端与分配不同".into());
        }
    }
    Ok(())
}

fn names(target: &Value, selected: bool) -> Result<()> {
    let rows = document::array(&target["databases"], "测量四库")?;
    if rows.len() != KEYS.len() {
        return Err("测量必须精确声明四库".into());
    }
    for ((row, &(key, _, mode)), name) in rows.iter().zip(KEYS).zip(NAMES) {
        let expected = if selected {
            name.to_owned()
        } else {
            format!("ryframe_fx_v1p16r5_candidate_{}", key.replace('-', "_"))
        };
        if row["key"] != key || row["mode"] != mode || row["database"] != expected {
            return Err("测量四库的职责、顺序或库名偏离精确分配".into());
        }
    }
    Ok(())
}

fn secret_set(binding: &Value) -> Result<Value> {
    let path = document::binding_shape(binding, "测量私有集收据")?.path;
    if path.file_name().is_none_or(|v| v != "secret-set.json")
        || file_binding(&path, "测量私有集收据")? != *binding
    {
        return Err("测量私有集收据身份不同".into());
    }
    let value = read_json(&path, "测量私有集收据", 16 * 1024 * 1024)?;
    if file_binding(&path, "测量私有集收据")? != *binding
        || value["kind"] != "reference-fixture-secret-set"
        || value["status"] != "generated"
    {
        return Err("测量私有集收据未签收或已改变".into());
    }
    Ok(value)
}

fn credentials<'a>(old: &Value, new: &'a Value, selected: &Value) -> Result<&'a Value> {
    let client = &new["source"]["mysql_client"];
    let original = document::binding_shape(&old["source"]["mysql_client"], "原测量客户端")?;
    let actual = document::binding_shape(client, "当前测量客户端")?;
    let frozen = document::binding_shape(selected, "新私有集客户端")?;
    if original.bytes != 160
        || actual.bytes != original.bytes
        || actual.sha256 != original.sha256
        || frozen.bytes != original.bytes
        || frozen.sha256 != original.sha256
        || new["files"]["mysql-client.cnf"] != *selected
    {
        return Err("当前测量客户端与原登记内容不一致".into());
    }
    let old = document::object(&old["files"], "原测量文件")?;
    let new = document::object(&new["files"], "新测量文件")?;
    if old.len() != 7 || new.len() != 7 || old.keys().any(|key| !new.contains_key(key)) {
        return Err("测量私有集成员不同".into());
    }
    let mut hashes = BTreeSet::new();
    for (key, value) in old.iter().chain(new.iter()) {
        if key != "mysql-client.cnf"
            && !hashes.insert(document::binding_shape(value, "测量文件")?.sha256)
        {
            return Err("新测量私有集不得复用原测量凭据".into());
        }
    }
    Ok(client)
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/review/registered.rs"]
mod tests;
