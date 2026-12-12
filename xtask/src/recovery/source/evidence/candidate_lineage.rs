//! 直接来源血缘绑定真实数据生产者和同一次业务验证的完整前像。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    candidate_direct::{self, Admission},
    documents, images, lineage,
};
use crate::{
    Result,
    recovery::clone::native::{digest, resources::common},
};

pub(super) const KIND: &str = "restore-candidate-direct-dataset-lineage";

pub(super) fn derive(
    admission: &Admission,
    authority: &Value,
    before: &Value,
    image: &Value,
) -> Result<Value> {
    let plan = &admission.dataset.plan.value;
    let dataset = &admission.dataset.dataset.value;
    let context = &plan["source"];
    let scope = documents::text(&context["scope_id"], "正式候选真实 seed scope")?;
    if dataset["source_scope_id"] != scope || image["source_admission"] != *authority {
        return Err("候选数据结果和前像必须属于同一真实 seed".into());
    }
    let tenants = lineage::candidate_tenants(plan, dataset, image)?;
    let samples = post_samples(&tenants)?;
    Ok(json!({
        "format_version":1,"kind":KIND,"status":"candidate_direct_dataset_verified",
        "source_authority":authority,"current_image":before,
        "reference_plan":crate::recovery::inputs::document::binding(&admission.dataset.plan),
        "dataset":crate::recovery::inputs::document::binding(&admission.dataset.dataset),
        "dataset_producer":crate::recovery::inputs::document::binding(&admission.dataset.terminal),
        "scopes":{"origin_tenant_scope_id":scope,"current_source_scope_id":scope,"current_object_scope_id":scope},
        "scale":{"records":dataset["records"],"tenants":tenants.len(),"post_samples":samples,
            "business_objects":256,"verified_objects":256,"object_bytes":dataset["object_bytes"]},
        "verification":{"scope_id":scope,"api_url":context["api_url"],"frontend_url":context["frontend_url"],
            "request_interval_ms":dataset["request_interval_ms"]},
        "tenants":tenants,"restore_qualified":false
    }))
}

fn post_samples(tenants: &[Value]) -> Result<u64> {
    tenants.iter().try_fold(0, |total: u64, row| {
        let count = documents::array(&row["posts"], "候选岗位样本")?.len() as u64;
        total
            .checked_add(count)
            .ok_or_else(|| "候选岗位样本数溢出".into())
    })
}

/// 子进程回读同一代证据；父会话已完整核验原件，并在启动许可前再次核对。
pub(in crate::recovery) fn authorize_child(
    backend: &Path,
    execution: &Path,
    run: &Path,
    generation_sha256: &str,
    lineage: &Value,
    configuration: &Path,
) -> Result<()> {
    let generation = run.parent().ok_or("候选验证目录缺少同代父目录")?;
    let origin = &lineage["source_authority"];
    if run != generation.join("verification")
        || origin["sha256"] != generation_sha256
        || common::bound_file(backend, origin, "候选原准入")?
            != generation.join("candidate-admission.json")
        || configuration != run.join("source-producer-configuration.json")
    {
        return Err("候选业务生产者不属于原正式验证代次".into());
    }
    let intent = candidate_direct::read_intent(backend, origin)?;
    candidate_direct::require_live_intent(backend, &intent)?;
    let archived = &intent["admission"];
    let runtime = common::read_bound(backend, &archived["runtime"], "候选原运行登记")?;
    if runtime["backend_root"] != json!(execution)
        || runtime["scope_id"] != lineage["verification"]["scope_id"]
        || documents::read(configuration)? != intent["api_configuration"]
    {
        return Err("候选业务生产者不属于原 API 配置或运行 scope".into());
    }
    let before = &lineage["current_image"];
    let image = common::read_bound(backend, before, "候选业务验证完整前像")?;
    if common::bound_file(backend, before, "候选业务完整前像")? != run.join("before/image.json")
        || image["kind"] != "candidate-direct-source-image"
        || image["source_admission"] != *origin
        || image["image_sha256"] != digest::plan_hash(&image["image"])?
    {
        return Err("候选业务生产者缺少同一真实前像".into());
    }
    let plan = common::read_bound(execution, &archived["dataset_plan"], "候选原数据计划")?;
    let dataset = common::read_bound(execution, &archived["dataset"], "候选原数据结果")?;
    let terminal = common::read_bound(
        execution,
        &archived["dataset_producer"],
        "候选原数据生产者终态",
    )?;
    let tenants = super::lineage::candidate_tenants(&plan, &dataset, &image)?;
    let samples = post_samples(&tenants)?;
    let scope = &runtime["scope_id"];
    let expected = json!({
        "format_version":1,"kind":KIND,"status":"candidate_direct_dataset_verified",
        "source_authority":origin,"current_image":before,
        "reference_plan":archived["dataset_plan"],"dataset":archived["dataset"],"dataset_producer":archived["dataset_producer"],
        "scopes":{"origin_tenant_scope_id":scope,"current_source_scope_id":scope,"current_object_scope_id":scope},
        "scale":{"records":dataset["records"],"tenants":tenants.len(),"post_samples":samples,
            "business_objects":256,"verified_objects":256,"object_bytes":dataset["object_bytes"]},
        "verification":{"scope_id":scope,"api_url":plan["source"]["api_url"],"frontend_url":plan["source"]["frontend_url"],
            "request_interval_ms":dataset["request_interval_ms"]},
        "tenants":tenants,"restore_qualified":false
    });
    if *lineage != expected
        || dataset["records"] != 100_000
        || dataset["source_scope_id"] != *scope
        || terminal["status"] != "completed"
        || terminal["scope_id"] != *scope
        || terminal["dataset"] != archived["dataset"]
        || images::scale(&image["image"])?["objects"] != 256
    {
        return Err("候选业务生产者的血缘偏离同代真实数据和原前像".into());
    }
    candidate_direct::require_live_intent(backend, &intent)
}
