//! 正式直建候选的备份身份沿用冻结导出证明和正式参考库存。
use std::path::Path;

use serde_json::{Value, json};

use super::super::{
    document, domain::timestamp, reference_configuration::SourceProjection, source,
};
use crate::{
    Result,
    recovery::{
        clone::native::export::{candidate_direct::Published, frozen::HeldPayloads},
        source::evidence::reference_workflow::proof::backup_source,
    },
    utc_timestamp::UtcOrderKey,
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
    verify_published_with_payloads(backend, plan, inventory, generation, published, None)
}

pub(super) fn verify_published_with_payloads(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    generation: &Value,
    published: &Published,
    held: Option<&HeldPayloads>,
) -> Result<Value> {
    validate_shape(&published.identity, generation)?;
    check_stop(&published.stop)?;
    let request = source::load_candidate_with_payloads(
        backend,
        &published.identity["source_request"],
        held.map(|payloads| (payloads, &published.identity["export"])),
    )?;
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
) -> Result<Option<UtcOrderKey>> {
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
    let captured = incident_capture(backend, &published)?;
    published.assert_unchanged()?;
    stopped.assert_unchanged()?;
    Ok(captured)
}

/// 复用已绑定的结果原件。接续重新盘点不能推迟原失败导出的恢复点。
fn incident_capture(backend: &Path, published: &document::Document) -> Result<Option<UtcOrderKey>> {
    let path = &published.path;
    let continuation = published.value.get("continuation");
    if path.ends_with("candidate-source-export/results/0001.json") && continuation.is_none() {
        return Ok(None);
    }
    if !path.ends_with("candidate-source-export/resumed/results/0001.json") {
        return Err("候选导出结果必须位于原账本，且仅接续结果可包含事故血缘".into());
    }
    let lineage = continuation.ok_or("接续结果缺少原事故血缘")?;
    let ledger = path.ancestors().nth(3).ok_or("接续结果缺少原账本目录")?;
    let descriptor = &lineage["incident"];
    if document::binding_shape(descriptor, "原导出事故")?.path
        != ledger.join("rustfs-successor/incident.json")
    {
        return Err("接续事故必须来自同一原账本的固定收据".into());
    }
    let (_, incident) = document::bound_file(backend, descriptor, "原导出事故")?;
    let expected = document::digest(
        &incident.value["observation"]["object_prefix"]["inventory_sha256"],
        "原事故库存摘要",
    )?;
    let inventory = document::read(
        &ledger.join("e0001/inventory-before.json"),
        backend,
        "原事故库存",
    )?;
    if inventory.sha256() != expected {
        return Err("接续的原库存内容与事故封口摘要不同".into());
    }
    let captured = timestamp(&inventory.value["captured_at"], "原事故库存采集时间")?;
    if !captured.1.is_multiple_of(1_000) {
        return Err("原事故库存采集时间必须符合微秒精度".into());
    }
    inventory.assert_unchanged()?;
    incident.assert_unchanged()?;
    Ok(Some(captured))
}

fn validate_shape(export: &Value, generation: &Value) -> Result<()> {
    validate_export_identity(export)?;
    if generation != &export["source_generation"] {
        return Err("候选备份的原导出或同代停止描述不同".into());
    }
    Ok(())
}

pub(in crate::recovery::inputs) fn validate_export_identity(export: &Value) -> Result<()> {
    let fields = document::exact(export, FIELDS, "正式候选直建 source-export 身份")?;
    if !is_direct(export) || fields["export"]["sha256"] != fields["export_sha256"] {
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
    use std::fs;

    use super::*;

    #[test]
    fn resumed_backup_binds_original_incident_and_raw_inventory_in_same_ledger() -> Result<()> {
        let backend = crate::workspace::root_dir();
        let local = backend.join(".local-tests");
        fs::create_dir_all(&local)?;
        let temp = tempfile::tempdir_in(local)?;
        let ledger = temp.path().join("candidate-source-export");
        let save = |file: &Path, value: Value| -> Result<document::Document> {
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, serde_json::to_vec(&value)?)?;
            document::read(file, &backend, "接续时间测试")
        };
        let inventory_path = ledger.join("e0001/inventory-before.json");
        let time = "2026-01-01T00:00:00.000001Z";
        let inventory = save(&inventory_path, json!({"captured_at":time}))?;
        let proof =
            json!({"observation":{"object_prefix":{"inventory_sha256":inventory.sha256()}}});
        let incident_path = ledger.join("rustfs-successor/incident.json");
        let incident = save(&incident_path, proof.clone())?;
        let receipt = ledger.join("resumed/results/0001.json");
        let publication = |binding: Value| json!({"continuation":{"incident":binding}});
        let value = publication(document::binding(&incident));
        let original = ledger.join("results/0001.json");
        assert_eq!(
            incident_capture(&backend, &save(&original, json!({}))?)?,
            None
        );
        assert!(incident_capture(&backend, &save(&original, value.clone())?).is_err());
        let foreign = save(
            &temp
                .path()
                .join("other/candidate-source-export/rustfs-successor/incident.json"),
            proof,
        )?;
        let mut forged = document::binding(&incident);
        forged["sha256"] = json!("0".repeat(64));
        for rejected in [
            json!({}),
            json!({"continuation":null}),
            json!({"continuation":{}}),
            publication(forged),
            publication(document::binding(&foreign)),
        ] {
            assert!(incident_capture(&backend, &save(&receipt, rejected)?).is_err());
        }
        let published = save(&receipt, value)?;
        assert_eq!(
            incident_capture(&backend, &published)?,
            Some(timestamp(&json!(time), "原采集")?)
        );
        // 语义等价的重写同样不能冒充原件。
        fs::write(
            &inventory_path,
            serde_json::to_vec_pretty(&inventory.value)?,
        )?;
        assert!(incident_capture(&backend, &published).is_err());
        fs::remove_file(&inventory_path)?;
        assert!(incident_capture(&backend, &published).is_err());
        Ok(())
    }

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
