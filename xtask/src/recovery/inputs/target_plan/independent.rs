//! 独立 B1 目标计划的只读重投影；读取窗口由调用方持有。
use crate::recovery::timing::projection::at;
use std::path::{Path, PathBuf};

use serde_json::Value;

#[cfg(windows)]
use crate::recovery::clone::native::export::frozen::HeldPayloads;

use crate::{
    Result,
    cli::RestoreInputSide,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::cache::binding::source::relationship::paths_overlap,
        fixture_control::portable_path,
        inputs::{
            RestoreChecks,
            document::{self, Document},
            independent_b1::{Verification, Verified},
            reference::{self, CheckWorkOwner},
        },
    },
};

use super::{
    capture_independent_b1,
    evidence::{Frame, directory_identity},
};

pub(in crate::recovery) fn verify<'a>(
    backend: &'a Path,
    frame: &Frame<'a>,
    output: Option<&Path>,
) -> Result<(Verified<'a>, Value)> {
    let verify = || {
        verify_with(
            backend,
            frame,
            Verification::Unowned(output),
            RestoreChecks::default(),
            #[cfg(windows)]
            None,
        )
    };
    if frame.target.is_none() && matches!(frame.sources, crate::cli::RestoreSources::Candidate(()))
    {
        crate::recovery::fixture_control::successor::arm_input::with_arm_reads(verify)
    } else {
        verify()
    }
}

/// 开始登记控制器只重读已发布目标，回调借用本次占有的目录。
pub(in crate::recovery) fn verify_owned<'a>(
    backend: &'a Path,
    frame: &Frame<'a>,
    check_owner: &'a CheckWorkOwner<'a>,
    checks: RestoreChecks<'_>,
) -> Result<(Verified<'a>, Value)> {
    if frame.target.is_none() {
        return Err("独立 B1 已占有工作目录只允许重验原正式目标计划".into());
    }
    verify_with(
        backend,
        frame,
        Verification::Owned(check_owner),
        checks,
        #[cfg(windows)]
        None,
    )
}

/// 外部复制首检。仅在本次工作锁内保留通过完整终检的原件。
#[cfg(windows)]
pub(in crate::recovery) fn verify_owned_entry<'a>(
    backend: &'a Path,
    frame: &Frame<'a>,
    check_owner: &'a CheckWorkOwner<'a>,
    retained: &mut Option<HeldPayloads>,
) -> Result<(Verified<'a>, Value)> {
    if frame.target.is_none() || retained.is_some() {
        return Err("外部复制必须从原正式目标开始且不得替换已持有导出".into());
    }
    if !matches!(frame.sources, crate::cli::RestoreSources::Candidate(()))
        || !crate::recovery::inputs::backup::direct::is_direct(
            &frame.reference.value["source_export"],
        )
    {
        return verify_owned(backend, frame, check_owner, RestoreChecks::default());
    }
    let plan = &frame.reference.value["reference_plan"];
    let work = Path::new(document::text(&plan["work_dir"], "原参考工作目录")?);
    check_owner(work, plan)?;
    verify_with(
        backend,
        frame,
        Verification::Owned(check_owner),
        RestoreChecks::default(),
        Some(retained),
    )
}

fn verify_with<'a>(
    backend: &'a Path,
    frame: &Frame<'a>,
    verification: Verification<'a, '_>,
    checks: RestoreChecks<'_>,
    #[cfg(windows)] retained: Option<&mut Option<HeldPayloads>>,
) -> Result<(Verified<'a>, Value)> {
    #[cfg(windows)]
    if let Some(target) = &frame.target
        && matches!(frame.sources, crate::cli::RestoreSources::Candidate(()))
    {
        crate::recovery::runtime::dataset_authority::reads::enable_restore_digests()?;
        if matches!(&verification, Verification::Owned(_))
            && checks.candidate.is_some()
            && checks.source.is_some()
            && checks.export.is_some()
            && let [_, sources, _, _, _] = frame.evidence.as_slice()
        {
            crate::recovery::runtime::dataset_authority::reads::candidate::bind(
                sources,
                &target.value["candidate_sources"],
            )?;
        }
    }
    frame.check()?;
    #[cfg(windows)]
    if checks.export.is_none()
        && let Some(held) = at("正式导出与 STOP 原件保护", hold_export(backend, frame))?
    {
        let result = project(
            backend,
            frame,
            verification,
            RestoreChecks {
                export: Some(&held),
                ..checks
            },
        );
        return match (result, at("正式导出保护终检", held.check_end())) {
            (Err(error), Err(after)) => Err(format!("{error}；导出原件终检也失败：{after}").into()),
            (Ok(value), Ok(())) => {
                if let Some(slot) = retained {
                    *slot = Some(held);
                }
                Ok(value)
            }
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        };
    }
    project(backend, frame, verification, checks)
}

/// 必须由本次目标复核或原工作目录锁持有，退出时调用完整终检。
#[cfg(windows)]
pub(in crate::recovery) fn hold_export(
    backend: &Path,
    frame: &Frame<'_>,
) -> Result<Option<HeldPayloads>> {
    export_descriptor(frame)?
        .map(|descriptor| HeldPayloads::for_restore(backend, descriptor, true))
        .transpose()
}

#[cfg(windows)]
pub(in crate::recovery) fn export_descriptor<'a>(
    frame: &'a Frame<'_>,
) -> Result<Option<&'a Value>> {
    if frame.target.is_some()
        && matches!(frame.sources, crate::cli::RestoreSources::Candidate(()))
        && let [receipt, sources, _, _, _] = frame.evidence.as_slice()
        && let Some(descriptor) = direct_export(
            &frame.reference.value["source_export"],
            &receipt.value["result"]["source_export"],
            &sources.value["source_export"],
        )?
    {
        return Ok(Some(descriptor));
    }
    Ok(None)
}

#[cfg(windows)]
fn direct_export<'a>(
    export: &'a Value,
    receipt: &Value,
    sources: &Value,
) -> Result<Option<&'a Value>> {
    use crate::recovery::inputs::backup;

    if !backup::direct::is_direct(export) {
        return Ok(None);
    }
    if receipt != export || sources != export {
        return Err("直建目标的参考、备份与候选导出不一致".into());
    }
    backup::direct::validate_export_identity(export)?;
    Ok(Some(&export["export"]))
}

fn project<'a>(
    backend: &'a Path,
    frame: &Frame<'a>,
    verification: Verification<'a, '_>,
    checks: RestoreChecks<'_>,
) -> Result<(Verified<'a>, Value)> {
    let [backup_file, sources, arm, fresh, product] = frame.evidence.as_slice() else {
        return Err("参考目标计划必须绑定五项原证据".into());
    };
    #[cfg(windows)]
    let inventory = if let Some(projection) = checks.projection {
        if !matches!(&verification, Verification::Owned(_))
            || frame.target.is_none()
            || !matches!(frame.sources, crate::cli::RestoreSources::Candidate(()))
            || checks.backup.is_none()
            || checks.candidate.is_none()
            || checks.source.is_none()
        {
            return Err("显式库存复用缺少已占有的候选目标、备份或来源保护".into());
        }
        Some(projection.fresh_inventory(backend)?)
    } else {
        None
    };
    let evidence = Verified::load_with_work(
        backend,
        frame.reference,
        [&backup_file.path, &arm.path, &fresh.path],
        frame.sources.map(|()| sources.path.as_path()),
        RestoreInputSide::Candidate,
        verification,
        checks,
    )?;
    let value = at(
        "产品计划快照",
        capture_independent_b1(backend, &evidence, product),
    )?;
    at(
        "独立目标计划完整回读",
        require_readback(frame.target.as_ref(), &value),
    )?;
    at("独立目标五项绑定", frame.check_bindings(&value))?;
    at(
        "备份与构建来源核对",
        evidence.verify_backup_and_sources(checks),
    )?;
    let request = &evidence.arm.target_request.document.value;
    #[cfg(windows)]
    if let Some(window) = inventory {
        frame.verify_held_inventory(backend, request, window)?;
    } else {
        at(
            "目标初始化库存",
            frame.verify_fresh_inventory(backend, request),
        )?;
    }
    #[cfg(not(windows))]
    frame.verify_fresh_inventory(backend, request)?;
    evidence.check()?;
    frame.check()?;
    Ok((evidence, value))
}

pub(in crate::recovery) fn require_readback(
    selected: Option<&Document>,
    expected: &Value,
) -> Result<()> {
    if selected.is_some_and(|target| &target.value != expected) {
        return Err("独立 B1 正式目标计划与当前完整来源、ownership 或产品计划不同".into());
    }
    Ok(())
}

pub(in crate::recovery) fn registration_paths(
    evidence: &Verified<'_>,
    frame: &Frame<'_>,
    output: &Path,
    sidecar: &Path,
) -> Result<()> {
    let [backup, _, _, fresh, _] = frame.evidence.as_slice() else {
        return Err("恢复登记必须绑定五项原证据".into());
    };
    let backup_work = backup.path.parent().ok_or("备份收据缺少父目录")?;
    let fresh_observation = fresh.path.parent().ok_or("目标 verify 缺少父目录")?;
    let backup_root = Path::new(document::text(
        &evidence.backup.result["backup_root"],
        "正式备份根目录",
    )?);
    let initialized =
        document::binding_shape(&evidence.arm.observed_target().initialized, "原目标初始化")?;
    let initialized_parent = initialized.path.parent().ok_or("原目标初始化缺少父目录")?;
    let work = Path::new(document::text(
        &evidence.reference_plan()["work_dir"],
        "参考工作目录",
    )?);
    let protected = [
        canonical_location(backup_work)?,
        canonical_location(fresh_observation)?,
        canonical_location(backup_root)?,
        canonical_location(initialized_parent)?,
        canonical_location(work)?,
    ];
    let physical = [
        directory_identity(backup_root)?,
        directory_identity(initialized_parent)?,
    ];
    let destinations = registration_destinations(
        [output, sidecar],
        [work, evidence.arm.copy_directory()],
        &protected,
        &physical,
    )?;
    for path in destinations {
        evidence.arm.require_disjoint(&path)?;
    }
    Ok(())
}

fn registration_destinations(
    [output, sidecar]: [&Path; 2],
    reserved: [&Path; 2],
    protected: &[PathBuf],
    physical: &[(u64, u64)],
) -> Result<[PathBuf; 2]> {
    let destinations = [canonical_location(output)?, canonical_location(sidecar)?];
    for path in &destinations {
        for directory in reserved {
            reference::validate_publication_path(directory, path)?;
        }
        require_outside(path, protected)?;
        for ancestor in path.ancestors().skip(1) {
            if physical.contains(&directory_identity(ancestor)?) {
                return Err("独立 B1 登记输出和配置侧件不得位于原备份根或原目标初始化目录".into());
            }
        }
    }
    Ok(destinations)
}

fn require_outside(path: &Path, protected: &[PathBuf]) -> Result<()> {
    if protected
        .iter()
        .any(|original| paths_overlap(&path.to_string_lossy(), &original.to_string_lossy()))
    {
        return Err("独立 B1 登记输出和配置侧件须与原备份、fresh 观察及参考工作目录分离".into());
    }
    Ok(())
}

fn canonical_location(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().ok_or("独立 B1 登记路径缺少父目录")?;
    validate_absolute_path(parent, LocalTestPathKind::ExistingDirectory)?;
    let name = path.file_name().ok_or("独立 B1 登记路径缺少名称")?;
    Ok(portable_path(&parent.canonicalize()?).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn independent_target_reuses_only_matching_direct_exports() -> Result<()> {
        use serde_json::json;
        let fixture = crate::recovery_inputs_fixture::Fixture::new();
        let source = document::read(&fixture.comparison_sources, &fixture.backend, "来源")?;
        let old = &source.value["source_export"];
        assert!(direct_export(old, old, old)?.is_none());
        let mut export = json!({
            "kind":"restore-candidate-direct-source-export",
            "result":old["result"],"source_generation":old["source_generation"],
            "source_request":old["source_request"],"export":old["export"],
            "export_sha256":old["export"]["sha256"],
            "generation_sha256":old["generation_sha256"],
            "logical_inventory_sha256":old["logical_inventory_sha256"]
        });
        export["identity_sha256"] = json!(document::hash(&export)?);
        assert_eq!(
            direct_export(&export, &export, &export)?,
            Some(&export["export"])
        );
        assert!(direct_export(&export, old, &export).is_err());
        assert!(direct_export(&export, &export, old).is_err());
        let mut drift = export.clone();
        drift["generation_sha256"] = json!("a".repeat(64));
        assert!(direct_export(&export, &drift, &export).is_err());
        drift = export.clone();
        drift["export"]["path"] = json!("another-export.json");
        assert!(direct_export(&export, &export, &drift).is_err());
        export["identity_sha256"] = json!("0".repeat(64));
        assert!(direct_export(&export, &export, &export).is_err());
        Ok(())
    }

    #[test]
    fn independent_registration_keeps_output_and_sidecar_outside_protected_locations() -> Result<()>
    {
        let fixture = crate::recovery_inputs_fixture::Fixture::new();
        let work = fixture.root.join("prospective-work");
        let copy = fixture.root.join("prospective-copy");
        let output = fixture.root.join("registration.json");
        let sidecar = fixture.root.join("registration.json-configuration");
        let backup = fixture.backup_receipt.parent().unwrap();
        let fresh = fixture.fresh_verify.parent().unwrap();
        let backup_root = fixture.root.join("original-backup-root");
        let initialized_parent = fixture.root.join("original-initialized");
        std::fs::create_dir(&backup_root)?;
        std::fs::create_dir(&initialized_parent)?;
        assert!(!backup_root.starts_with(backup));
        assert!(!initialized_parent.starts_with(fresh));
        let protected = [canonical_location(backup)?, canonical_location(fresh)?];
        let physical = [
            directory_identity(&backup_root)?,
            directory_identity(&initialized_parent)?,
        ];
        let reserved = [work.as_path(), copy.as_path()];
        let destinations = |output: &Path, sidecar: &Path| {
            registration_destinations([output, sidecar], reserved, &protected, &physical)
        };
        destinations(&output, &sidecar)?;
        for collision in [
            &work,
            &copy,
            &backup.join("registration"),
            &fresh.join("registration"),
            &backup_root.join("registration"),
            &initialized_parent.join("registration"),
        ] {
            assert!(destinations(collision, &sidecar).is_err());
            assert!(destinations(&output, collision).is_err());
        }
        #[cfg(windows)]
        for alias in [
            "PROSPECTIVE-WORK.",
            "prospective-work ",
            "PROSPECTIVE-COPY.",
            "prospective-copy ",
        ] {
            let alias = fixture.root.join(alias);
            assert!(destinations(&alias, &sidecar).is_err());
            assert!(destinations(&output, &alias).is_err());
        }
        assert!(!work.exists() && !copy.exists() && !output.exists() && !sidecar.exists());
        Ok(())
    }
}
