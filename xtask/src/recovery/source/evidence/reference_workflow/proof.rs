use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{exact, inputs, native, text};
pub(super) use crate::recovery::inputs::product_record::product_hash;
use crate::utc_timestamp::{UtcOrderKey, now_order_key, rfc3339_order_key};
use crate::{Result, recovery::inputs::domain::elapsed_nanos};

pub(in crate::recovery) fn backup_source(args: &Value) -> Result<Value> {
    exact(
        args,
        &[
            "plan",
            "inventory",
            "identity",
            "source",
            "reference_source",
            "exported",
            "build",
            "descriptor",
            "runtime",
            "quiescence",
        ],
    )?;
    let identity = &args["identity"];
    let source = &args["source"];
    let exported = &args["exported"];
    let generation = &exported["generation"];
    let request = &exported["request"];
    let build_snapshot = &args["build"]["sources"]["full"]["source"]["snapshot"];
    let inventory = &args["inventory"];
    let reference = native::json::exact(
        &args["reference_source"],
        &["source", "tools"],
        "正式备份来源投影",
    )?;
    let mut expected = native::json::object(&exported["inventory"], "导出库存")?.clone();
    // 原始库存不得覆盖正式计划ID。
    if expected.contains_key("id") {
        return Err("共享导出原始库存不接受备份ID".into());
    }
    expected.insert("id".into(), args["plan"]["id"].clone());
    if identity["source_generation"] != args["descriptor"]
        || source["source_generation"] != args["descriptor"]
        || *inventory != Value::Object(expected)
        || reference.get("source") != args["plan"].get("source")
        || reference.get("tools") != args["plan"].get("tools")
        || *request != source["request"]
        || *generation != source["generation"]
        || generation["source"] != *build_snapshot
    {
        return Err("正式备份与共享导出的库存、配置、构建或运行代次不同".into());
    }
    let head = inputs::domain::hash_40(&build_snapshot["head"], "共享导出产品构建提交")?;
    if inventory["source_sha"].as_str() != Some(head.as_str()) {
        return Err("正式备份库存源码 SHA 与已核验的产品构建提交不同".into());
    }
    let times = [
        &args["runtime"]["verified_at"],
        &args["quiescence"]["observed_stopped_at"],
        &inventory["quiesced_at"],
        &inventory["captured_at"],
    ]
    .into_iter()
    .map(|value| rfc3339_order_key(text(value)?))
    .collect::<Result<Vec<_>>>()?;
    if times.windows(2).any(|pair| pair[0] > pair[1]) || times[3] > now_order_key() {
        return Err("同代源验证、实际停止观察和正式库存采集时间顺序不成立".into());
    }
    Ok(json!({"source_export":identity,"source_generation":args["descriptor"]}))
}

pub(super) fn backup_result(args: &Value) -> Result<Value> {
    exact(args, &["value"])?;
    let value = &args["value"];
    exact(
        value,
        &[
            "format_version",
            "kind",
            "reference_plan",
            "manifest",
            "backup_root",
            "artifacts",
            "source_export",
            "source_generation",
        ],
    )?;
    if value["format_version"].as_u64() != Some(2)
        || value["kind"] != "restore-reference-backup"
        || value["artifacts"].as_u64().is_none_or(|count| count == 0)
    {
        return Err("正式备份结果版本、类型或产物数量无效".into());
    }
    Ok(Value::Bool(true))
}

pub(super) fn record(args: &Value) -> Result<Value> {
    verify_record_window(record_start(args)?, now_order_key())?;
    Ok(Value::Bool(true))
}

fn record_start(args: &Value) -> Result<UtcOrderKey> {
    exact(args, &["plan", "manifest", "record", "product_plan"])?;
    running_record(
        &args["plan"],
        &args["manifest"],
        &args["record"],
        &args["product_plan"],
    )
}

const RECORD_WINDOW_NANOS: i128 = 60 * 60 * 1_000_000_000;

pub(super) fn verify_record_window(started: UtcOrderKey, now: UtcOrderKey) -> Result<()> {
    if !(0..=RECORD_WINDOW_NANOS).contains(&elapsed_nanos(started, now)) {
        return Err("恢复操作尚未开始、时钟回退或已超过60分钟".into());
    }
    Ok(())
}

// 只证明原复制按时开始、失败收口时已经超时。不能用作写入准入或产品终态。
pub(super) fn interrupted_record(args: &Value, failed: &Value, now: UtcOrderKey) -> Result<()> {
    let started = record_start(args)?;
    let copy = rfc3339_order_key(text(&failed["started_at"])?)?;
    let completed = rfc3339_order_key(text(&failed["completed_at"])?)?;
    verify_record_window(started, copy)?;
    if failed["status"] != "failed"
        || failed["command"] != "restore"
        || failed["target_side"] != "candidate"
        || completed < copy
        || completed > now
        || elapsed_nanos(started, completed) <= RECORD_WINDOW_NANOS
    {
        return Err("中断复制未在原恢复期限后失败收口或观察时钟回退".into());
    }
    Ok(())
}

pub(super) fn running_record(
    plan: &Value,
    manifest: &Value,
    record: &Value,
    product_plan: &Value,
) -> Result<UtcOrderKey> {
    exact(
        record,
        &[
            "plan",
            "plan_hash",
            "status",
            "started_at",
            "data_verified_at",
            "completed_at",
            "recovered_at",
            "failure",
        ],
    )?;
    let product = &record["plan"];
    if product != product_plan || record["plan_hash"] != product_hash(product)? {
        return Err("restore-begin记录与目标计划内嵌产品计划或产品摘要不完全一致".into());
    }
    for field in ["id", "backup_id"] {
        inputs::domain::identifier(text(&product[field])?)?;
    }
    inputs::domain::scope_identifier(text(&product["scope_id"])?)?;
    let target = &plan["target"];
    let expected = native::json::array(&target["databases"], "目标数据库")?
        .iter()
        .map(|database| {
            Ok((
                text(&database["key"])?,
                text(&database["key"])?,
                text(&database["server_uuid"])?,
                text(&database["database"])?,
            ))
        })
        .collect::<Result<BTreeSet<_>>>()?;
    let actual_values = native::json::array(&product["databases"], "产品数据库")?;
    let actual = actual_values
        .iter()
        .map(|database| {
            Ok((
                text(&database["source_key"])?,
                text(&database["target_key"])?,
                text(&database["server_uuid"])?,
                text(&database["database"])?,
            ))
        })
        .collect::<Result<BTreeSet<_>>>()?;
    if record["status"] != "running"
        || product["backup_id"] != manifest["id"]
        || product["backup_id"] != plan["id"]
        || product["scope_id"] != target["scope_id"]
        || actual != expected
        || actual_values.len() != expected.len()
        || product["object_endpoint"] != target["s3"]["endpoint"]
        || product["object_prefix"] != format!("{}/", text(&target["scope_id"])?)
        || ["data_verified_at", "completed_at", "failure"]
            .into_iter()
            .any(|field| !record[field].is_null())
    {
        return Err("还原必须绑定restore-begin的运行中记录和相同精确目标".into());
    }
    let started = rfc3339_order_key(text(&record["started_at"])?)?;
    let recovered = rfc3339_order_key(text(&record["recovered_at"])?)?;
    let captured = rfc3339_order_key(text(&manifest["captured_at"])?)?;
    if recovered != captured || recovered > started {
        return Err("恢复记录的恢复点与同一备份清单不一致".into());
    }
    Ok(started)
}
