//! 从独立 B1 恢复或已签收的测量副本读取运行权威，读取窗口由调用方持有。
use std::path::Path;

use serde_json::Value;

use super::{check, configuration_registration, inputs::Inputs};
use crate::{
    Result,
    recovery::inputs::{
        backup::Backup,
        bindings::{verify_advance, with_completed_target},
        document::{self, Document},
        independent_b1::Verified,
        target::TargetRequest,
    },
};

pub(in crate::recovery::runtime) struct TargetProjection {
    pub(in crate::recovery::runtime) reference: Value,
    pub(in crate::recovery::runtime) target: Value,
    pub(in crate::recovery::runtime) backup: Backup,
    pub(in crate::recovery::runtime) backend_environment: Value,
}

pub(in crate::recovery::runtime) fn read(
    backend: &Path,
    reference: &Document,
    target: &Document,
    expected_registration: &Value,
    bindings: &Value,
    inputs: &mut Inputs,
) -> Result<TargetProjection> {
    read_checked(
        backend,
        reference,
        target,
        expected_registration,
        bindings,
        inputs,
        false,
    )
}

pub(in crate::recovery::runtime) const MEASUREMENT: &str = "b1-measurement-data-source";

pub(in crate::recovery::runtime) fn read_measurement(
    backend: &Path,
    reference: &Document,
    target: &Document,
    expected_registration: &Value,
    source: &Document,
    inputs: &mut Inputs,
) -> Result<TargetProjection> {
    use crate::local_test_path::{LocalTestPathKind, validate_local_test_path};
    validate_local_test_path(&source.path, backend, LocalTestPathKind::ExistingFile)?;
    check(
        crate::recovery::inputs::reference::is_independent_b1(&reference.value)
            && source.value["kind"] == MEASUREMENT
            && source.value["restore_qualified"] == false
            && source.value["reference_plan"] == document::binding(reference)
            && source.value["target_plan"] == document::binding(target)
            && source.value["runtime_registration"] == *expected_registration
            && target.value["target_side"] == "candidate",
        "测量数据来源未绑定独立候选的原登记、目标或参考计划",
    )?;
    match source.value["format_version"].as_u64() {
        Some(1) => read_checked(
            backend,
            reference,
            target,
            expected_registration,
            &source.value,
            inputs,
            true,
        ),
        #[cfg(windows)]
        Some(2) => {
            // 续传签收不产生原恢复的完成收据。只在归档重建的同一窗口使用其登记。
            let backup = inputs.bound(&target.value["backup_receipt"])?;
            let manifest = inputs.bound(&backup.value["result"]["manifest"])?;
            crate::recovery::inputs::measurement::verify_materialized(
                backend,
                source,
                |evidence, registration| {
                    verify_measurement_links(&source.value, registration, &manifest)?;
                    check(
                        source.value["backup_receipt"] == document::binding(&backup)
                            && backup.value["result"] == evidence.backup.result
                            && manifest.value == evidence.backup.manifest
                            && reference.value["reference_plan"] == *evidence.reference_plan(),
                        "续传测量来源与原备份、清单或独立参考计划不同",
                    )?;
                    project(inputs, registration, evidence, target, &manifest.value)
                },
            )
        }
        #[cfg(not(windows))]
        Some(2) => Err("续传测量来源只能在 Windows 上核验".into()),
        _ => Err("不支持的测量数据来源版本".into()),
    }
}

fn verify_measurement_links(
    source: &Value,
    registration: &Document,
    manifest: &Document,
) -> Result<()> {
    check(
        document::binding(registration) == source["runtime_registration"]
            && document::binding(manifest) == source["manifest"],
        "测量数据来源未绑定原运行登记或备份清单",
    )
}

fn read_checked(
    backend: &Path,
    reference: &Document,
    target: &Document,
    expected_registration: &Value,
    bindings: &Value,
    inputs: &mut Inputs,
    measurement: bool,
) -> Result<TargetProjection> {
    let backup = inputs.bound(&target.value["backup_receipt"])?;
    with_completed_target(
        backend,
        reference,
        target,
        &backup,
        |evidence, completed| {
            let manifest = &completed.manifest().value;
            if measurement {
                verify_measurement_links(bindings, completed.registration(), completed.manifest())?;
                crate::recovery::inputs::measurement::verify_completed(
                    backend, bindings, evidence, completed,
                )?;
            } else {
                verify_handoff(
                    completed.registration(),
                    expected_registration,
                    &completed.running().value,
                    manifest,
                    bindings,
                )?;
            }
            project(inputs, completed.registration(), evidence, target, manifest)
        },
    )
}

fn project(
    inputs: &mut Inputs,
    registration: &Document,
    evidence: &Verified<'_>,
    target: &Document,
    manifest: &Value,
) -> Result<TargetProjection> {
    verify_registered_configuration(inputs, registration, &evidence.arm.target_request)?;
    let arm = evidence.product_arm()?;
    Ok(TargetProjection {
        reference: evidence.reference_plan().clone(),
        target: target.value.clone(),
        backup: Backup {
            manifest: manifest.clone(),
            result: evidence.backup.result.clone(),
            incident_captured_at: evidence.backup.incident_captured_at,
        },
        backend_environment: arm["backend_environment"].clone(),
    })
}

fn verify_registered_configuration(
    inputs: &mut Inputs,
    registration: &Document,
    target: &TargetRequest,
) -> Result<()> {
    let environment = configuration_registration::read(inputs, registration)?;
    configuration_registration::Source::from_target(target)?.verify(&environment)
}

fn verify_handoff(
    registration: &Document,
    expected_registration: &Value,
    running: &Value,
    manifest: &Value,
    bindings: &Value,
) -> Result<()> {
    document::exact(bindings, &["record", "manifest"], "独立 B1 恢复 bindings")?;
    check(
        document::binding(registration) == *expected_registration,
        "独立 B1 运行未绑定已完成恢复收据中的原运行登记",
    )?;
    check(
        bindings["manifest"] == *manifest,
        "独立 B1 运行数据绑定未使用已完成恢复的原备份清单",
    )?;
    verify_advance(running, &bindings["record"], manifest)
}
