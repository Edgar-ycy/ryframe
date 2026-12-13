//! 从已验证直建备份重读同代 STOP、正闭口与原数据生产者。
use std::path::Path;

use serde_json::{Value, json};

use super::super::{check, inputs::Inputs, path};
use crate::{
    Result,
    recovery::{
        clone::native::{digest, json as strict},
        inputs::{
            document::{self, Document},
            source_runtime,
        },
        source::evidence::{candidate_dataset_tenants, reference_workflow::DatasetProof},
    },
    utc_timestamp::rfc3339_order_key,
};

pub(super) const KIND: &str = "restore-candidate-direct-dataset-lineage";

const STOP_FIELDS: &[&str] = &[
    "format_version",
    "kind",
    "status",
    "source_runtime",
    "candidate_admission",
    "dataset_lineage",
    "stop_before",
    "after",
    "runtime_evidence",
    "runtime_roles",
    "remote_writes",
    "restore_qualified",
];

/// 调用方已重读正式备份及冻结导出，仅补同一窗口内的原数据血缘证明。
pub(super) fn extract(inputs: &mut Inputs, backup: &Value, stop: &Document) -> Result<Value> {
    let origin = read_generation(inputs, backup, stop)?;
    let runtime = inputs.bound(&origin.intent.value["admission"]["runtime"])?;
    let execution = execution_backend(&runtime)?;
    let archived = &origin.intent.value["admission"];
    let dataset = DatasetProof::read(&execution, &archived["dataset_producer"])?;
    inputs.bound_in(&execution, &archived["dataset_plan"])?;
    let before = inputs.bound(&origin.runtime.value["before"])?;
    check(
        before.path == origin.generation.join("verification/before/image.json")
            && before.value["kind"] == "candidate-direct-source-image"
            && before.value["source_admission"] == document::binding(&origin.intent)
            && before.value["image_sha256"] == digest::plan_hash(&before.value["image"])?,
        "候选既有数据缺少原业务会话的完整前像",
    )?;
    let lineage = inputs.bound(&stop.value["dataset_lineage"])?;
    check(
        lineage.path == origin.generation.join("dataset-lineage.json"),
        "候选数据血缘必须属于原验证代次",
    )?;
    let expected = verified_lineage(&origin, &runtime.value, &dataset, &before)?;
    check(
        lineage.value == expected,
        "候选既有数据血缘偏离原生产结果、精确前像或目标分布",
    )?;
    validate_live(&lineage.value)?;
    dataset.check()?;
    Ok(
        json!({"source_generation":document::binding(stop),"dataset_lineage":document::binding(&lineage)}),
    )
}

pub(super) fn reference(
    inputs: &mut Inputs,
    lineage: &Value,
) -> Result<(std::path::PathBuf, Document)> {
    let intent = inputs.bound(&lineage["source_authority"])?;
    let runtime = inputs.bound(&intent.value["admission"]["runtime"])?;
    let execution = execution_backend(&runtime)?;
    let plan = inputs.bound_in(&execution, &lineage["reference_plan"])?;
    Ok((execution, plan))
}

fn execution_backend(runtime: &Document) -> Result<std::path::PathBuf> {
    let execution = path(&runtime.value["backend_root"])?;
    check(
        runtime.path.starts_with(execution.join(".local-tests"))
            && runtime
                .path
                .file_name()
                .is_some_and(|name| name == "runtime.json"),
        "原数据运行登记必须属于其登记的执行根",
    )?;
    Ok(execution)
}

struct Generation {
    generation: std::path::PathBuf,
    intent: Document,
    runtime: Document,
}

fn read_generation(inputs: &mut Inputs, backup: &Value, stop: &Document) -> Result<Generation> {
    let saved = &stop.value;
    strict::exact(saved, STOP_FIELDS, "直建备份源 STOP")?;
    let generation = stop
        .path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or("直建备份源 STOP 缺少原验证代次")?;
    check(
        backup["source_export"]["source_generation"] == document::binding(stop)
            && saved["format_version"] == 1
            && saved["kind"] == "restore-candidate-direct-source-stop"
            && saved["status"] == "candidate_direct_source_stopped"
            && saved["remote_writes"] == 0
            && saved["restore_qualified"] == false
            && (stop.path == generation.join("candidate-closeout/results/0001.json")
                || stop.path == generation.join("candidate-closeout-resume/results/0001.json")),
        "直建备份未绑定唯一正式候选来源停止结果",
    )?;
    let runtime = inputs.bound(&saved["source_runtime"])?;
    let intent = inputs.bound(&saved["candidate_admission"])?;
    let mut runtime_fields = source_runtime::fields(false, false);
    runtime_fields.push("candidate_closure");
    strict::exact(&runtime.value, &runtime_fields, "直建同代 v4 运行收据")?;
    check(
        runtime.path == generation.join("verification/source-runtime.json")
            && intent.path == generation.join("candidate-admission.json")
            && runtime.value["format_version"] == 4
            && runtime.value["kind"] == "restore-candidate-direct-source-runtime"
            && runtime.value["status"] == "source_runtime_verified"
            && runtime.value["restore_qualified"] == false
            && runtime.value["source_generation"] == document::binding(&intent)
            && runtime.value["dataset_lineage"] == saved["dataset_lineage"],
        "直建备份 STOP、原准入、已封口运行与数据血缘未绑定同一代次",
    )?;
    verify_closure(inputs, generation, &runtime, &intent)?;
    Ok(Generation {
        generation: generation.to_owned(),
        intent,
        runtime,
    })
}

fn verify_closure(
    inputs: &mut Inputs,
    generation: &Path,
    runtime: &Document,
    intent: &Document,
) -> Result<()> {
    strict::exact(
        &intent.value,
        &[
            "format_version",
            "kind",
            "admission",
            "coordinator_source",
            "controller",
            "api_configuration",
            "worker_configuration",
            "private_environment",
        ],
        "直建候选原验证意图",
    )?;
    let seal = &runtime.value["candidate_closure"];
    strict::exact(
        seal,
        &[
            "format_version",
            "kind",
            "pending",
            "controller",
            "verified_at",
            "run_lock_released",
        ],
        "直建候选原正闭口",
    )?;
    let pending = inputs.bound(&seal["pending"])?;
    let mut core = strict::object(&runtime.value, "直建候选正式运行")?.clone();
    core.remove("candidate_closure");
    let verified = rfc3339_order_key(strict::text(
        &runtime.value["verified_at"],
        "业务已核验时间",
    )?)?;
    let released = rfc3339_order_key(strict::text(&seal["verified_at"], "原运行锁封口时间")?)?;
    check(
        intent.value["format_version"] == 1
            && intent.value["kind"] == "restore-candidate-direct-session-intent"
            && intent.value["admission"]["kind"] == "restore-candidate-direct-admission"
            && intent.value["admission"]["format_version"] == 1
            && seal["format_version"] == 1
            && seal["kind"] == "restore-candidate-direct-runtime-closure"
            && seal["controller"] == intent.value["controller"]
            && seal["run_lock_released"] == true
            && pending.path == generation.join("candidate-runtime.pending.json")
            && pending.value == Value::Object(core)
            && verified <= released,
        "直建候选原正闭口缺失、替换或未确认释放",
    )
}

fn verified_lineage(
    origin: &Generation,
    registered: &Value,
    dataset: &DatasetProof,
    before: &Document,
) -> Result<Value> {
    let archived = &origin.intent.value["admission"];
    let plan = &dataset.plan.value;
    let raw = &dataset.dataset.value;
    let terminal = document::binding(&dataset.terminal);
    let plan_descriptor = document::binding(&dataset.plan);
    let raw_descriptor = document::binding(&dataset.dataset);
    let selected = &plan["source"];
    let scope = &selected["scope_id"];
    check(
        archived["dataset_plan"] == plan_descriptor
            && archived["dataset"] == raw_descriptor
            && archived["dataset_producer"] == terminal
            && archived["scope_id"] == *scope
            && registered["scope_id"] == *scope
            && raw["source_scope_id"] == *scope,
        "直建备份数据生产者、原计划及真实来源 scope 不同",
    )?;
    let tenants = candidate_dataset_tenants(plan, raw, &before.value)?;
    let samples = tenants
        .iter()
        .try_fold(0_u64, |total, identity| -> Result<u64> {
            total
                .checked_add(strict::array(&identity["posts"], "直建原岗位样本")?.len() as u64)
                .ok_or_else(|| "直建岗位样本数溢出".into())
        })?;
    Ok(json!({
        "format_version":1,"kind":KIND,"status":"candidate_direct_dataset_verified",
        "source_authority":document::binding(&origin.intent),"current_image":document::binding(before),
        "reference_plan":plan_descriptor,"dataset":raw_descriptor,"dataset_producer":terminal,
        "scopes":{"origin_tenant_scope_id":scope,"current_source_scope_id":scope,"current_object_scope_id":scope},
        "scale":{"records":raw["records"],"tenants":tenants.len(),"post_samples":samples,
            "business_objects":256,"verified_objects":256,"object_bytes":raw["object_bytes"]},
        "verification":{"scope_id":scope,"api_url":selected["api_url"],"frontend_url":selected["frontend_url"],
            "request_interval_ms":raw["request_interval_ms"]},
        "tenants":tenants,"restore_qualified":false
    }))
}

pub(super) fn validate_live(lineage: &Value) -> Result<()> {
    strict::exact(
        lineage,
        &[
            "format_version",
            "kind",
            "status",
            "source_authority",
            "current_image",
            "reference_plan",
            "dataset",
            "dataset_producer",
            "scopes",
            "scale",
            "verification",
            "tenants",
            "restore_qualified",
        ],
        "直建已验数据血缘",
    )?;
    let scope = strict::text(&lineage["verification"]["scope_id"], "直建原业务 scope")?;
    crate::recovery::clone::native::resources::common::scope_id(scope)?;
    check(
        lineage["format_version"] == 1
            && lineage["kind"] == KIND
            && lineage["status"] == "candidate_direct_dataset_verified"
            && lineage["restore_qualified"] == false
            && lineage["scopes"]
                == json!({"origin_tenant_scope_id":scope,"current_source_scope_id":scope,"current_object_scope_id":scope})
            && lineage["scale"]["records"] == 100_000
            && lineage["scale"]["tenants"] == 11
            && lineage["scale"]["business_objects"] == 256
            && lineage["scale"]["verified_objects"] == 256
            && lineage["scale"]["object_bytes"] == 1024 * 1024 * 1024_u64
            && strict::array(&lineage["tenants"], "直建原租户身份")?.len() == 11
            && lineage["verification"]["request_interval_ms"]
                .as_u64()
                .is_some_and(|ms| (1000..=5000).contains(&ms)),
        "恢复既有数据只接受绑定同一原 seed 的完整直建血缘",
    )
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/runtime/dataset_authority/direct_lineage.rs"]
mod tests;
