//! 正式直建候选的备份身份沿用冻结导出证明和正式参考库存。
use std::path::Path;

use serde_json::{Value, json};

use super::super::{document, reference_configuration::SourceProjection, source};
use crate::{
    Result,
    recovery::{
        clone::native::export::candidate_direct::Published,
        source::evidence::reference_workflow::proof::backup_source,
    },
};

const KIND: &str = "restore-candidate-direct-source-export";
const STOP_KIND: &str = "restore-candidate-direct-source-stop";
const FIELDS: &[&str] = &[
    "kind",
    "result",
    "source_generation",
    "source_request",
    "export",
    "export_sha256",
    "generation_sha256",
    "logical_inventory_sha256",
    "identity_sha256",
];

pub(in crate::recovery) fn is_direct(value: &Value) -> bool {
    value["kind"] == KIND
}

pub(in crate::recovery) fn require_inputs(
    published: &Published,
    stop: &document::Document,
    inventory: &document::Document,
) -> Result<()> {
    if published.identity["source_generation"] != document::binding(stop)
        || published.stop != stop.value
        || published.inventory != inventory.value
    {
        return Err("候选备份必须绑定已发布原冻结库存和同一真实 STOP".into());
    }
    require_original_inventory(&published.identity["export"], &inventory.path)
}

fn require_original_inventory(export: &Value, actual: &Path) -> Result<()> {
    let export = document::binding_shape(export, "候选原冻结导出")?;
    let expected = export
        .path
        .parent()
        .ok_or("候选冻结导出缺少原库存目录")?
        .join("inventory-before.json");
    if actual != expected {
        return Err("候选备份只读取原固定 inventory-before.json，拒绝库存副本".into());
    }
    Ok(())
}

pub(in crate::recovery) fn verify_published(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    generation: &Value,
    published: &Published,
) -> Result<Value> {
    validate_shape(&published.identity, generation)?;
    check_stop(&published.stop)?;
    let request = source::load_candidate(backend, &published.identity["source_request"])?;
    if request.value != published.request {
        return Err("候选备份原来源请求与已冻结导出不同".into());
    }
    let projection = SourceProjection::load(backend, &request)?;
    let (_, build) =
        document::bound_file(backend, &published.request["backend_build"], "候选原源构建")?;
    let (_, stopped) = document::bound_file(backend, generation, "候选同代正式 STOP")?;
    let (_, runtime) =
        document::bound_file(backend, &stopped.value["source_runtime"], "候选原业务核验")?;
    let (_, quiescence) = document::bound_file(
        backend,
        &stopped.value["runtime_evidence"],
        "候选原物理停机",
    )?;
    if stopped.value != published.stop || quiescence.value != published.quiescence {
        return Err("候选备份未绑定已发布导出的同代物理停机观察".into());
    }
    let verified = backup_source(&json!({
        "plan":plan,"inventory":inventory,"identity":published.identity,
        "source":{"source_generation":generation,"request":request.value,"generation":published.generation},
        "reference_source":{"source":projection.source,"tools":projection.tools},
        "exported":{"request":published.request,"generation":published.generation,"inventory":published.inventory},
        "build":build.value,"descriptor":generation,"runtime":runtime.value,"quiescence":quiescence.value,
    }))?;
    if verified["source_export"] != published.identity
        || verified["source_generation"] != *generation
    {
        return Err("候选正式备份来源证明与原直建身份不同".into());
    }
    projection.assert_unchanged(backend, &request)?;
    for paper in [request, build, stopped, runtime, quiescence] {
        paper.assert_unchanged()?;
    }
    Ok(verified)
}

pub(super) fn validate_identity(
    backend: &Path,
    plan: &Value,
    export: &Value,
    generation: &Value,
) -> Result<()> {
    validate_shape(export, generation)?;
    let (_, published) = document::bound_file(backend, &export["result"], "候选唯一导出发布")?;
    let (_, stopped) = document::bound_file(backend, generation, "候选同代正式 STOP")?;
    check_stop(&stopped.value)?;
    for (registered, expected) in [
        (
            &published.value["source_generation"],
            &export["source_generation"],
        ),
        (
            &published.value["source_request"],
            &export["source_request"],
        ),
        (&published.value["export"], &export["export"]),
        (
            &published.value["quiescence"],
            &stopped.value["runtime_evidence"],
        ),
        (
            &published.value["source_runtime"],
            &stopped.value["source_runtime"],
        ),
        (
            &published.value["summary"]["export_sha256"],
            &export["export_sha256"],
        ),
        (
            &published.value["summary"]["generation_sha256"],
            &export["generation_sha256"],
        ),
        (
            &published.value["summary"]["logical_inventory_sha256"],
            &export["logical_inventory_sha256"],
        ),
    ] {
        if registered != expected {
            return Err("候选备份引用的原导出、库存或同代 STOP 已替换".into());
        }
    }
    if published.value["format_version"] != 1
        || published.value["kind"] != KIND
        || published.value["remote_writes"] != 0
        || published.value["restore_qualified"] != false
    {
        return Err("候选备份必须使用已登记的直建来源导出类型".into());
    }
    document::bound_file(backend, &export["export"], "候选冻结原导出载荷清单")?;
    let request = source::load_candidate(backend, &export["source_request"])?;
    let projection = SourceProjection::load(backend, &request)?;
    if projection.source != plan["source"] || projection.tools != plan["tools"] {
        return Err("候选正式备份供给的物理资源、工具或配置不同".into());
    }
    projection.assert_unchanged(backend, &request)?;
    published.assert_unchanged()?;
    stopped.assert_unchanged()
}

fn validate_shape(export: &Value, generation: &Value) -> Result<()> {
    let fields = document::exact(export, FIELDS, "正式候选直建 source-export 身份")?;
    if !is_direct(export)
        || generation != &fields["source_generation"]
        || fields["export"]["sha256"] != fields["export_sha256"]
    {
        return Err("候选备份的原导出或同代停止描述不同".into());
    }
    for key in ["result", "source_generation", "source_request", "export"] {
        document::binding_shape(&fields[key], "候选备份原文件描述符")?;
    }
    for key in [
        "export_sha256",
        "generation_sha256",
        "logical_inventory_sha256",
        "identity_sha256",
    ] {
        document::digest(&fields[key], "候选备份身份摘要")?;
    }
    let mut unsigned = fields.clone();
    unsigned.remove("identity_sha256");
    if document::hash(&Value::Object(unsigned))? != fields["identity_sha256"] {
        return Err("候选源身份摘要必须覆盖专属类型和同代文件".into());
    }
    Ok(())
}

fn check_stop(stop: &Value) -> Result<()> {
    if stop["format_version"] != 1
        || stop["kind"] != STOP_KIND
        || stop["status"] != "candidate_direct_source_stopped"
        || stop["remote_writes"] != 0
        || stop["restore_qualified"] != false
    {
        return Err("候选备份需消费同代直建停止证据".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_backup_identity_rejects_mixed_and_rebound_stop_claims() -> Result<()> {
        let directory = crate::workspace::root_dir().join(".local-tests/formal-direct-identity");
        let binding =
            |name: &str| json!({"path":directory.join(name),"bytes":20,"sha256":"a".repeat(64)});
        let stop = binding("stop.json");
        let mut identity = json!({"kind":KIND,"result":binding("result.json"),"source_generation":stop,
            "source_request":binding("request.json"),"export":binding("export.json"),
            "export_sha256":"a".repeat(64),"generation_sha256":"b".repeat(64),"logical_inventory_sha256":"c".repeat(64)});
        identity["identity_sha256"] = json!(document::hash(&identity)?);
        validate_shape(&identity, &stop)?;
        assert!(validate_shape(&identity, &binding("another-stop.json")).is_err());
        let mut mixed = identity.clone();
        mixed["source_rebind"] = binding("historic-rebind.json");
        assert!(validate_shape(&mixed, &stop).is_err());
        let unsigned = identity.as_object_mut().unwrap();
        unsigned.remove("kind");
        assert!(validate_shape(&identity, &stop).is_err());
        assert!(!is_direct(&identity));
        Ok(())
    }
}
