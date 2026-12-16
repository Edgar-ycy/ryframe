use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{
    document::{Document, digest, exact, integer, object, text},
    domain::{
        minimum_backup_retention, timestamp, timestamp_micros, validate_local_optional,
        validate_plan,
    },
    inventory::{self, HeldArtifacts},
    source,
};
use crate::recovery::clone::native::export::frozen::{self, HeldPayloads};
use crate::{Result, utc_timestamp::UtcOrderKey};

#[path = "backup_direct.rs"]
pub(in crate::recovery) mod direct;

pub(crate) fn verify_frozen_source(backend: &Path, backup: &Backup) -> Result<()> {
    verify_frozen_source_with_payloads(backend, backup, None)
}

pub(super) fn verify_frozen_source_with_payloads(
    backend: &Path,
    backup: &Backup,
    held: Option<&HeldPayloads>,
) -> Result<()> {
    let result = &backup.result;
    let mut inventory = object(&backup.manifest, "备份清单")?.clone();
    for field in ["completed_at", "retention_until", "artifacts"] {
        inventory.remove(field);
    }
    let inventory = Value::Object(inventory);
    let verified = if direct::is_direct(&result["source_export"]) {
        let published =
            crate::recovery::clone::native::export::candidate_direct::read_published_with_payloads(
                backend,
                &result["source_export"]["result"],
                held,
            )?;
        direct::verify_published_with_payloads(
            backend,
            &result["reference_plan"],
            &inventory,
            &result["source_generation"],
            &published,
            held,
        )?
    } else {
        let published = crate::recovery::source::evidence::comparison::published::verified(
            backend,
            &result["source_export"]["result"],
            None,
        )?;
        verify_published_source_with_payloads(
            backend,
            &result["reference_plan"],
            &inventory,
            &result["source_generation"],
            &published,
            false,
            held,
        )?
    };
    if verified["source_export"] != result["source_export"] {
        return Err("备份引用的共享导出与已发布来源不同".into());
    }
    Ok(())
}

pub(crate) fn verify_source(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    generation: &Value,
    publication: &Value,
    live: bool,
) -> Result<Value> {
    use crate::recovery::source::evidence::comparison::published;

    let published = published::verified(backend, publication, None)?;
    verify_published_source(backend, plan, inventory, generation, &published, live)
}

pub(super) fn verify_published_source(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    generation: &Value,
    published: &crate::recovery::source::evidence::comparison::published::Verified,
    live: bool,
) -> Result<Value> {
    verify_published_source_with_payloads(
        backend, plan, inventory, generation, published, live, None,
    )
}

fn verify_published_source_with_payloads(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    generation: &Value,
    published: &crate::recovery::source::evidence::comparison::published::Verified,
    live: bool,
    held: Option<&HeldPayloads>,
) -> Result<Value> {
    use crate::recovery::source::evidence::reference_workflow::proof::backup_source;
    if live {
        published.check_live(backend)?;
    }
    let exported = frozen::verify_with_payloads(backend, &published.identity["export"], held)?;
    let read = |descriptor, label| super::document::bound_file(backend, descriptor, label);
    let (_, request) = read(&published.identity["source_request"], "正式备份原来源请求")?;
    if request.value != exported.request {
        return Err("正式备份的原来源请求与冻结导出不同".into());
    }
    let projection = super::reference_configuration::SourceProjection::load(backend, &request)?;
    let (_, build) = read(&exported.request["backend_build"], "原源构建")?;
    let (_, stopped) = read(generation, "备份来源停止代次")?;
    let (_, runtime) = read(&stopped.value["source_runtime"], "原来源运行验收")?;
    let (_, quiescence) = read(&stopped.value["runtime_evidence"], "原来源停止观察")?;
    let verified = backup_source(&json!({
        "plan":plan, "inventory":inventory, "identity":published.identity,
        "source":published.source,
        "reference_source":{"source":projection.source,"tools":projection.tools},
        "exported":{"request":exported.request,"generation":exported.generation,"inventory":exported.inventory},
        "build":build.value, "descriptor":generation, "runtime":runtime.value, "quiescence":quiescence.value,
    }))?;
    if verified["source_export"] != published.identity
        || verified["source_generation"] != *generation
    {
        return Err("正式备份来源证明或共享导出摘要已变化".into());
    }
    projection.assert_unchanged(backend, &request)?;
    for document in [request, build, stopped, runtime, quiescence] {
        document.assert_unchanged()?;
    }
    exported.check_proofs(backend, &published.identity["export"])?;
    published.check(backend)?;
    Ok(verified)
}

pub(crate) struct Backup {
    pub(crate) result: Value,
    pub(crate) manifest: Value,
    pub(crate) incident_captured_at: Option<UtcOrderKey>,
}

pub(super) fn validate(
    backend: &Path,
    reference_plan: &Value,
    receipt: &Document,
    held: Option<&HeldArtifacts>,
) -> Result<Backup> {
    let receipt_value = exact(
        &receipt.value,
        &[
            "command",
            "plan_sha256",
            "started_at",
            "status",
            "completed_at",
            "result",
        ],
        "备份收据",
    )?;
    if receipt_value.get("command").and_then(Value::as_str) != Some("backup")
        || receipt_value.get("status").and_then(Value::as_str) != Some("completed")
    {
        return Err("目标计划未绑定同一已完成正式备份、来源或目录 ownership".into());
    }
    let started = timestamp(&receipt_value["started_at"], "备份收据开始时间")?;
    let finished = timestamp(&receipt_value["completed_at"], "备份收据完成时间")?;
    if finished < started {
        return Err("备份收据完成时间早于开始时间".into());
    }
    let result = exact(
        receipt_value.get("result").unwrap(),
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
        "正式备份结果",
    )?;
    if result.get("format_version") != Some(&Value::from(2))
        || result.get("kind").and_then(Value::as_str) != Some("restore-reference-backup")
        || integer(result.get("artifacts").unwrap(), "备份产物数量")? == 0
    {
        return Err("正式备份结果版本、类型或产物数量无效".into());
    }
    let original = result.get("reference_plan").unwrap();
    validate_plan(original, backend)?;
    if receipt_value.get("plan_sha256").and_then(Value::as_str)
        != Some(super::document::hash(original)?.as_str())
    {
        return Err("目标计划未绑定同一已完成正式备份、来源或目录 ownership".into());
    }
    let work_dir = PathBuf::from(text(original.get("work_dir").unwrap(), "原始计划工作目录")?);
    let backup_root = PathBuf::from(text(result.get("backup_root").unwrap(), "备份根目录")?);
    validate_local_optional(&backup_root, &backend.join(".local-tests"), "备份根目录")?;
    if backup_root != work_dir.join("backup")
        || receipt.path != work_dir.join("backup.json")
        || !["id", "source", "tools"]
            .into_iter()
            .all(|field| original.get(field) == reference_plan.get(field))
    {
        return Err("目标计划未绑定同一已完成正式备份、来源或目录 ownership".into());
    }
    let owner_path = work_dir.join("reference-owner.json");
    let owner = super::document::read(&owner_path, backend, "参考计划 owner")?;
    let expected_owner = serde_json::json!({
        "format_version": 1,
        "id": original.get("id").unwrap(),
        "plan_sha256": super::document::hash(original)?,
    });
    if owner.value != expected_owner {
        return Err("目标计划未绑定同一已完成正式备份、来源或目录 ownership".into());
    }
    let (_, manifest_document) =
        super::document::bound_file(backend, result.get("manifest").unwrap(), "正式备份清单")?;
    if manifest_document.path != backup_root.join("manifest.json") {
        return Err("正式备份清单位置或产物数量不同".into());
    }
    let manifest = exact(
        &manifest_document.value,
        &[
            "id",
            "scope_id",
            "source_sha",
            "captured_at",
            "quiesced_at",
            "control_schema_fingerprint",
            "tenant_schema_fingerprint",
            "databases",
            "objects",
            "completed_at",
            "retention_until",
            "artifacts",
        ],
        "正式备份清单",
    )?;
    if integer(result.get("artifacts").unwrap(), "备份产物数量")?
        != manifest
            .get("artifacts")
            .and_then(Value::as_array)
            .map_or(0, |items| items.len() as u64)
    {
        return Err("正式备份清单位置或产物数量不同".into());
    }
    inventory::validate(original, &manifest_document.value)?;
    validate_manifest_times(&manifest_document.value, started, finished)?;
    match held {
        Some(held) => held.verify(&backup_root, &manifest_document.value)?,
        None => inventory::verify_observed_artifacts(&backup_root, &manifest_document.value)?,
    }
    let incident_captured_at = validate_source_identity(
        backend,
        original,
        result.get("source_export").unwrap(),
        result.get("source_generation").unwrap(),
    )?;
    owner.assert_unchanged()?;
    manifest_document.assert_unchanged()?;
    receipt.assert_unchanged()?;
    Ok(Backup {
        result: receipt_value.get("result").unwrap().clone(),
        manifest: manifest_document.value,
        incident_captured_at,
    })
}

fn validate_manifest_times(
    manifest: &Value,
    started: UtcOrderKey,
    finished: UtcOrderKey,
) -> Result<()> {
    let captured = timestamp(&manifest["captured_at"], "备份清单采集时间")?;
    let completed = timestamp(&manifest["completed_at"], "备份清单完成时间")?;
    let retention = timestamp(&manifest["retention_until"], "备份清单保留时间")?;
    if [completed, retention]
        .iter()
        .any(|time| !time.1.is_multiple_of(1_000))
    {
        return Err("备份清单时间必须符合微秒精度".into());
    }
    // 清单按微秒截断，开始收据保留原始纳秒。
    if completed < captured
        || timestamp_micros(completed) < timestamp_micros(started)
        || completed > finished
    {
        return Err("备份清单采集、完成及收据时间顺序无效".into());
    }
    let minimum = minimum_backup_retention(captured)?;
    if retention < minimum {
        return Err("备份清单必须至少保留采集后的 7 天".into());
    }
    Ok(())
}

pub(crate) fn validate_source_identity(
    backend: &Path,
    plan: &Value,
    export: &Value,
    generation: &Value,
) -> Result<Option<UtcOrderKey>> {
    if direct::is_direct(export) {
        return direct::validate_identity(backend, plan, export, generation);
    }
    let export = exact(
        export,
        &[
            "result",
            "origin_attempt",
            "source_registration",
            "source_rebind",
            "source_generation",
            "review_successor",
            "source_request",
            "export",
            "export_sha256",
            "generation_sha256",
            "logical_inventory_sha256",
            "identity_sha256",
        ],
        "备份 source-export 身份",
    )?;
    if export.get("source_generation") != Some(generation) {
        return Err("备份收据与共享导出未绑定同一停止代次".into());
    }
    for field in [
        "result",
        "source_registration",
        "source_rebind",
        "source_generation",
        "review_successor",
        "source_request",
        "export",
    ] {
        super::document::bound_file(backend, export.get(field).unwrap(), "source-export 绑定")?;
    }
    for field in [
        "export_sha256",
        "generation_sha256",
        "logical_inventory_sha256",
        "identity_sha256",
    ] {
        digest(export.get(field).unwrap(), "source-export 摘要")?;
    }
    let mut identity = export.clone();
    let expected = digest(export.get("identity_sha256").unwrap(), "source-export 身份")?;
    identity.remove("identity_sha256");
    if super::document::hash(&Value::Object(identity))? != expected {
        return Err("source-export 内部身份摘要无效".into());
    }
    let request = source::load(
        backend,
        export
            .get("source_request")
            .ok_or("source-export 缺少请求")?,
    )?;
    let projection = super::reference_configuration::SourceProjection::load(backend, &request)?;
    if Some(&projection.source) != plan.get("source")
        || Some(&projection.tools) != plan.get("tools")
    {
        return Err("正式备份与共享导出的库存、配置、构建或运行代次不同".into());
    }
    let (_, generation) =
        super::document::bound_file(backend, generation, "备份 source-generation")?;
    object(&generation.value, "备份 source-generation")?;
    projection.assert_unchanged(backend, &request)?;
    generation.assert_unchanged()?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_retention_preserves_leap_second_shift_from_a_non_utc_offset() -> Result<()> {
        let mut manifest = json!({
            "captured_at": "2017-01-01T05:29:60.123456+05:30",
            "completed_at": "2017-01-01T00:00:01Z",
            "retention_until": "2017-01-07T23:59:59.123456Z",
        });
        let started = timestamp(&json!("2016-12-31T23:59:59Z"), "备份收据开始时间")?;
        let finished = timestamp(&manifest["completed_at"], "备份收据完成时间")?;
        validate_manifest_times(&manifest, started, finished)?;
        manifest["retention_until"] = json!("2017-01-07T23:59:59.123455Z");
        assert_eq!(
            validate_manifest_times(&manifest, started, finished)
                .unwrap_err()
                .to_string(),
            "备份清单必须至少保留采集后的 7 天"
        );
        Ok(())
    }

    #[test]
    fn backup_completion_compares_truncated_microseconds_before_epoch() -> Result<()> {
        let manifest = json!({
            "captured_at": "1969-12-31T23:59:59.999998Z",
            "completed_at": "1969-12-31T23:59:59.999999Z",
            "retention_until": "1970-01-08T00:00:00Z",
        });
        let started = timestamp(&json!("1969-12-31T23:59:59.999999999Z"), "备份收据开始时间")?;
        let finished = timestamp(&json!("1970-01-01T00:00:00Z"), "备份收据完成时间")?;
        assert_eq!(timestamp_micros(started), -1);
        validate_manifest_times(&manifest, started, finished)?;
        assert_eq!(
            validate_manifest_times(&manifest, finished, finished)
                .unwrap_err()
                .to_string(),
            "备份清单采集、完成及收据时间顺序无效"
        );
        Ok(())
    }
}
