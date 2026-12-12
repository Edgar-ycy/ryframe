//! 从唯一已验证备份抽取 STOP、START、运行收据的同一数据血缘。
use super::{check, inputs::Inputs};
use crate::{
    Result,
    recovery::{
        clone::native::{
            json as strict,
            seed::generation::coordinator::receipts::{RESULT_FIELDS, START_FIELDS},
        },
        inputs::{document, source_runtime},
    },
};
use serde_json::{Value, json};

#[path = "lineage/direct.rs"]
mod direct;

pub(super) fn extract(inputs: &mut Inputs, backup: &Value) -> Result<Value> {
    let stop = inputs.bound(&backup["source_generation"])?;
    if crate::recovery::inputs::backup::direct::is_direct(&backup["source_export"]) {
        return direct::extract(inputs, backup, &stop);
    }
    let value = &stop.value;
    strict::exact(value, RESULT_FIELDS, "备份停止代次")?;
    let start = inputs.bound(&value["start"])?;
    let runtime = inputs.bound(&value["source_runtime"])?;
    let lineage = inputs.bound(&value["dataset_lineage"])?;
    strict::exact(&start.value, START_FIELDS, "备份启动代次")?;
    let recovered = runtime.value.get("recovery").is_some();
    if recovered {
        inputs.bound(&runtime.value["recovery"])?;
    }
    strict::exact(
        &runtime.value,
        &source_runtime::fields(recovered, runtime.value.get("retry").is_some()),
        "备份来源运行验收",
    )?;
    verify_retry(inputs, &runtime, &start)?;
    check(
        backup["source_export"]["source_generation"] == document::binding(&stop)
            && value["status"] == "seed_source_generation_published"
            && start.value["status"] == "seed_source_generation_running"
            && runtime.value["source_generation"] == document::binding(&start)
            && [value, &start.value, &runtime.value]
                .iter()
                .all(|item| item["dataset_lineage"] == document::binding(&lineage)),
        "备份停止、启动、运行验收和数据血缘不是同一不可变来源",
    )?;
    Ok(
        json!({"source_generation":document::binding(&stop), "dataset_lineage":document::binding(&lineage)}),
    )
}

pub(super) fn validate_for_live(lineage: &Value) -> Result<()> {
    if lineage["kind"] == direct::KIND {
        return direct::validate_live(lineage);
    }
    crate::recovery::dataset_prepare::existing_native::source::validate_lineage(lineage)
}

pub(super) fn reference(
    backend: &std::path::Path,
    inputs: &mut Inputs,
    lineage: &Value,
) -> Result<(std::path::PathBuf, document::Document)> {
    if lineage["kind"] == direct::KIND {
        return direct::reference(inputs, lineage);
    }
    Ok((
        backend.to_owned(),
        inputs.bound(&lineage["reference_plan"])?,
    ))
}

fn verify_retry(
    inputs: &mut Inputs,
    runtime: &document::Document,
    start: &document::Document,
) -> Result<()> {
    let directory = runtime.path.parent().ok_or("来源运行收据缺少父目录")?;
    let intent_kind = source_runtime::retry_intent_kind(directory);
    if runtime.value.get("retry").is_none() && intent_kind.is_none() {
        return Ok(());
    }
    check(
        intent_kind.is_some()
            && runtime.path == directory.join("source-runtime.json")
            && runtime.value["format_version"] == 4
            && runtime.value["kind"] == "restore-source-runtime"
            && runtime.value["status"] == "source_runtime_verified"
            && runtime.value["restore_qualified"] == false
            && runtime.value.get("recovery").is_none()
            && runtime.value["retry"].is_object(),
        "备份来源接续运行验收必须是无 recovery 的已验证暖 v4，并绑定同代接续收据路径",
    )?;
    let intent = inputs.bound(&runtime.value["retry"])?;
    check(
        intent.path == directory.join(source_runtime::RETRY_INTENT)
            && intent.value["kind"].as_str() == intent_kind
            && intent.value["source_generation"] == document::binding(start),
        "备份来源接续意图不属于同一验证目录或 START",
    )
}
