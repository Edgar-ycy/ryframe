use std::path::Path;

use serde_json::{Value, json};

use super::{
    backup::Backup,
    chain::{self, Chain},
    document::{self, Document, array, exact, text},
    domain::{
        canonical_endpoint, elapsed_nanos, identifier, product_fields, scope_identifier, timestamp,
    },
    independent_b1::Verified,
    product_fault_time, reference,
};
use crate::{
    Result,
    cli::{ProductInputOptions, RestoreSources},
    utc_timestamp::{UtcOrderKey, now_order_key},
};

pub(crate) fn build(backend: &Path, options: &ProductInputOptions) -> Result<Value> {
    build_in(backend, options, None)
}

pub(super) fn build_in(
    backend: &Path,
    options: &ProductInputOptions,
    publication: Option<&super::publish::ArmPublication>,
) -> Result<Value> {
    identifier(&options.id)?;
    let fault = product_fault_time::parse(&options.fault_at)?;
    let reference = document::read(&options.reference_plan, backend, "参考计划")?;
    if reference::is_independent_b1(&reference.value) {
        return super::publish::project(publication, || {
            reference.assert_unchanged()?;
            build_independent_b1(backend, options, &reference, fault)
        });
    }
    let RestoreSources::Comparison(comparison) = &options.sources else {
        return Err("独立候选来源必须使用独立参考计划".into());
    };
    let chain = chain::load_with_reference(
        backend,
        reference,
        &options.backup_receipt,
        comparison,
        &options.arm_input,
        &options.fresh_target_verify,
        options.side.as_str(),
    )?;
    validate_recovery_point(&chain.backup, fault)?;
    let plan = project(&chain, &options.id, &options.fault_at)?;
    chain.reference.assert_unchanged()?;
    chain.backup_document.assert_unchanged()?;
    chain.comparison_document.assert_unchanged()?;
    chain.arm.result.assert_unchanged()?;
    chain.arm.request.assert_unchanged()?;
    chain.arm.manifest.assert_unchanged()?;
    chain.arm.source_request.assert_unchanged()?;
    Ok(plan)
}

fn build_independent_b1(
    backend: &Path,
    options: &ProductInputOptions,
    reference_file: &Document,
    fault: UtcOrderKey,
) -> Result<Value> {
    let evidence = Verified::load(
        backend,
        reference_file,
        [
            &options.backup_receipt,
            &options.arm_input,
            &options.fresh_target_verify,
        ],
        options.sources.as_ref().map(|path| path.as_path()),
        options.side,
        options
            .publication
            .as_ref()
            .map(|value| value.output.as_path()),
    )?;
    validate_recovery_point(&evidence.backup, fault)?;
    let plan = project_independent(&evidence, &options.id, &options.fault_at)?;
    evidence.check()?;
    Ok(plan)
}

pub(super) fn validate_product(chain: &Chain, value: &Value) -> Result<()> {
    validate_projection(&chain.backup, value, |id, fault_at| {
        project(chain, id, fault_at)
    })
}

pub(super) fn validate_independent_product(evidence: &Verified<'_>, value: &Value) -> Result<()> {
    validate_projection(&evidence.backup, value, |id, fault_at| {
        project_independent(evidence, id, fault_at)
    })
}

fn validate_projection(
    backup: &Backup,
    value: &Value,
    project: impl FnOnce(&str, &str) -> Result<Value>,
) -> Result<()> {
    let plan = exact(value, &product_fields(), "产品恢复计划")?;
    let id = text(&plan["id"], "产品恢复 ID")?;
    identifier(id)?;
    identifier(text(&plan["backup_id"], "产品备份 ID")?)?;
    scope_identifier(text(&plan["scope_id"], "产品 scope")?)?;
    let fault_at = text(&plan["fault_at"], "产品故障时间")?;
    validate_recovery_point(backup, product_fault_time::parse(fault_at)?)?;
    for database in array(&plan["databases"], "产品数据库")? {
        exact(
            database,
            &["source_key", "target_key", "server_uuid", "database"],
            "产品数据库",
        )?;
    }
    let expected = project(id, fault_at)?;
    for field in product_fields() {
        if plan[field] != expected[field] {
            return Err(
                format!("产品恢复计划字段 {field} 与登记目标、备份或比较来源不一致").into(),
            );
        }
    }
    Ok(())
}

fn project_independent(evidence: &Verified<'_>, id: &str, fault_at: &str) -> Result<Value> {
    let frontend_sha = text(
        &evidence.product_arm()?["sources"]["frontend"]["source"]["snapshot"]["head"],
        "比较来源前端 SHA",
    )?;
    project_inputs(
        &evidence.reference,
        &evidence.arm.target_request.selected["worker_ready_url"],
        frontend_sha,
        id,
        fault_at,
    )
}

fn project(chain: &Chain, id: &str, fault_at: &str) -> Result<Value> {
    project_inputs(
        &chain.reference.value,
        &chain.arm.target.selected["worker_ready_url"],
        &chain::frontend_sha(chain)?,
        id,
        fault_at,
    )
}

fn project_inputs(
    reference: &Value,
    worker_ready: &Value,
    frontend_sha: &str,
    id: &str,
    fault_at: &str,
) -> Result<Value> {
    let target = &reference["target"];
    let scope = text(&target["scope_id"], "参考目标 scope")?;
    let api = text(&target["api_url"], "参考目标 API")?;
    let api_ready = json!(format!("{}/readyz", api.trim_end_matches('/')));
    canonical_endpoint(&api_ready, "/readyz", "恢复 API 探针")?;
    canonical_endpoint(worker_ready, "/readyz", "恢复 Worker 探针")?;
    if &api_ready == worker_ready {
        return Err("恢复 API 和 Worker 探针不得重叠".into());
    }
    let databases = array(&target["databases"], "参考目标数据库")?
        .iter()
        .map(|database| {
            json!({
                "source_key":database["key"],
                "target_key":database["key"],
                "server_uuid":database["server_uuid"],
                "database":database["database"],
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "id":id,
        "backup_id":reference["id"],
        "scope_id":scope,
        "fault_at":fault_at,
        "databases":databases,
        "object_endpoint":target["s3"]["endpoint"],
        "object_prefix":format!("{scope}/"),
        "api_ready_url":api_ready,
        "worker_ready_url":worker_ready,
        "frontend_sha":frontend_sha,
    }))
}

fn validate_recovery_point(backup: &Backup, fault: UtcOrderKey) -> Result<()> {
    const WINDOW_NANOS: i128 = 24 * 60 * 60 * 1_000_000_000;
    let captured = timestamp(&backup.manifest["captured_at"], "备份采集时间")?;
    if fault < captured || fault > now_order_key() || elapsed_nanos(captured, fault) > WINDOW_NANOS
    {
        return Err("恢复故障时间必须位于实际备份采集后 24 小时内且不能在未来".into());
    }
    if let Some(original) = backup.incident_captured_at
        && (original > captured || elapsed_nanos(original, fault) > WINDOW_NANOS)
    {
        return Err("接续采集不得早于原库存，故障时间不得超过原采集后 24 小时".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recovery::inputs::{comparison, independent_b1::require_same_export};
    use crate::recovery_inputs_fixture::Fixture;

    #[test]
    fn resumed_product_does_not_reset_the_original_recovery_window() -> Result<()> {
        let parse = product_fault_time::parse;
        let first = parse("2026-01-01T00:00:00.000001Z")?;
        let mut backup = Backup {
            result: Value::Null,
            manifest: json!({"captured_at":"2026-01-01T23:00:00.000001Z"}),
            incident_captured_at: Some(first),
        };
        let boundary = parse("2026-01-02T00:00:00.000001Z")?;
        validate_recovery_point(&backup, boundary)?;
        assert!(validate_recovery_point(&backup, first).is_err());
        let late = parse("2026-01-02T00:00:00.000002Z")?;
        assert!(validate_recovery_point(&backup, late).is_err());
        backup.incident_captured_at = None;
        validate_recovery_point(&backup, late)?;
        backup.incident_captured_at = Some(first);
        backup.manifest["captured_at"] = json!("2026-01-01T00:00:00Z");
        assert!(validate_recovery_point(&backup, first).is_err());
        backup.manifest["captured_at"] = json!("2026-01-01T00:00:00.000001Z");
        validate_recovery_point(&backup, first)?;
        Ok(())
    }

    #[test]
    fn product_recovery_window_preserves_the_legacy_utc_leap_second_boundary() -> Result<()> {
        let backup = Backup {
            incident_captured_at: None,
            result: Value::Null,
            manifest: json!({"captured_at": "2017-01-01T05:29:60.250+05:30"}),
        };
        validate_recovery_point(
            &backup,
            product_fault_time::parse("2017-01-02T00:00:00.250Z")?,
        )?;
        assert_eq!(
            validate_recovery_point(
                &backup,
                product_fault_time::parse("2017-01-02T00:00:00.250001Z")?
            )
            .unwrap_err()
            .to_string(),
            "恢复故障时间必须位于实际备份采集后 24 小时内且不能在未来"
        );
        Ok(())
    }

    #[test]
    fn independent_b1_product_rejects_a_rebound_export_with_identical_content() -> Result<()> {
        let fixture = Fixture::new();
        let comparison = document::read(&fixture.comparison_sources, &fixture.backend, "比较来源")?;
        let comparison = comparison::validate(&fixture.backend, &comparison)?;
        let original = &comparison["source_export"];
        let mut replacement = original.clone();
        let path = fixture.root.join("rebound-export.json");
        std::fs::copy(text(&original["result"]["path"], "导出结果")?, &path)?;
        replacement["result"]["path"] = json!(path);
        replacement
            .as_object_mut()
            .unwrap()
            .remove("identity_sha256");
        replacement["identity_sha256"] = json!(document::hash(&replacement)?);

        require_same_export(original, original)?;
        assert_eq!(
            original["result"]["sha256"],
            replacement["result"]["sha256"]
        );
        assert!(require_same_export(original, &replacement).is_err());
        Ok(())
    }
}
