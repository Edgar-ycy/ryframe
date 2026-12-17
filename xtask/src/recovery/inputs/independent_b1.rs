//! 复用独立 B1 产品和目标计划的只读权威输入。调用方持有静态读取窗口。
use crate::recovery::timing::projection::at;
use std::path::Path;

use serde_json::{Map, Value};

use super::{
    RestoreChecks,
    backup::{self, Backup},
    comparison,
    document::{self, Document, exact, object, text},
    fresh::{self, Fresh},
    reference::{self, CheckWorkOwner, IndependentWork},
};
use crate::{
    Result,
    cli::{RestoreInputSide, RestoreSources},
    recovery::fixture_control::successor::arm_input::IndependentB1Receipt,
};

pub(in crate::recovery) struct Verified<'a> {
    backend: &'a Path,
    work: IndependentWork<'a>,
    pub(super) envelope: &'a Document,
    pub(super) reference: Value,
    pub(in crate::recovery) backup: Backup,
    pub(super) backup_document: Document,
    pub(super) sources: RestoreSources<Document>,
    pub(in crate::recovery) arm: IndependentB1Receipt<'a>,
    pub(super) fresh: Fresh,
    initialized: Document,
}

#[cfg(windows)]
pub(in crate::recovery) struct VerifiedDirectExport<'a>(&'a Value);

#[cfg(windows)]
impl<'a> VerifiedDirectExport<'a> {
    pub(in crate::recovery) fn identity(self) -> &'a Value {
        self.0
    }
}

pub(super) enum Verification<'a, 'check> {
    Unowned(Option<&'check Path>),
    Owned(&'a CheckWorkOwner<'a>),
}

impl<'a> Verified<'a> {
    pub(in crate::recovery) fn load(
        backend: &'a Path,
        reference_file: &'a Document,
        inputs: [&Path; 3],
        sources: RestoreSources<&Path>,
        side: RestoreInputSide,
        output: Option<&Path>,
    ) -> Result<Self> {
        Self::load_with_work(
            backend,
            reference_file,
            inputs,
            sources,
            side,
            Verification::Unowned(output),
            RestoreChecks::default(),
        )
    }

    pub(super) fn load_with_work(
        backend: &'a Path,
        reference_file: &'a Document,
        [backup, arm, fresh]: [&Path; 3],
        sources: RestoreSources<&Path>,
        side: RestoreInputSide,
        verification: Verification<'a, '_>,
        checks: RestoreChecks<'_>,
    ) -> Result<Self> {
        let (output, work) = match verification {
            Verification::Unowned(output) => (output, IndependentWork::Absent),
            Verification::Owned(owner) => (None, IndependentWork::Owned(owner)),
        };
        let envelope = independent_reference(&reference_file.value, side)?;
        let (id, work_dir) = reference_location(&envelope["reference_plan"])?;
        if let Some(output) = output {
            reference::validate_publication_path(work_dir, output)?;
        }
        let arm = at(
            "独立 ARM 登记重建",
            IndependentB1Receipt::read(backend, arm, checks),
        )?;
        if envelope["arm_input"] != arm.result_binding() {
            return Err("独立 B1 产品计划未绑定原独立 ARM 结果".into());
        }
        require_same_export(arm.source_export(), &envelope["source_export"])?;
        if let Some(output) = output {
            arm.require_disjoint(output)?;
        }
        let reference = at(
            "参考计划与工作归属",
            reference::project_independent_b1(backend, id, work_dir, &arm, work),
        )?;
        if reference != envelope["reference_plan"] {
            return Err("独立 B1 参考计划与原 ARM 重新投影不同".into());
        }
        let backup_document = document::read(backup, backend, "备份收据")?;
        let backup = at(
            "备份收据与清单",
            backup::validate(backend, &reference, &backup_document, checks.backup),
        )?;
        require_same_export(arm.source_export(), &backup.result["source_export"])?;
        let sources = at(
            "独立产品来源清单",
            load_sources(backend, sources, arm.source_export()),
        )?;
        let (initialized_binding, initialized) = at("目标初始化原件", arm.initialized())?;
        let fresh = at(
            "目标复验与准入",
            fresh::validate(
                backend,
                fresh,
                initialized_binding,
                &initialized.value,
                &arm.target_request.document.value,
            ),
        )?;
        Ok(Self {
            backend,
            work,
            envelope: reference_file,
            reference,
            backup,
            backup_document,
            sources,
            arm,
            fresh,
            initialized,
        })
    }

    pub(in crate::recovery) fn product_arm(&self) -> Result<&Value> {
        match &self.sources {
            RestoreSources::Comparison(document) => comparison::arm(&document.value, "candidate"),
            RestoreSources::Candidate(document) => comparison::candidate::arm(&document.value),
        }
    }

    pub(super) fn verify_backup_and_sources(&self, checks: RestoreChecks<'_>) -> Result<()> {
        use crate::recovery::source::evidence::comparison as live;
        at(
            "原备份导出与 STOP",
            backup::verify_frozen_source_with_payloads(self.backend, &self.backup, checks.export),
        )?;
        match &self.sources {
            RestoreSources::Comparison(document) => {
                live::verify(self.backend, &document.value, true)?;
            }
            RestoreSources::Candidate(document) => {
                #[cfg(windows)]
                if let (Some(held), Some(_), Some(_)) =
                    (checks.candidate, checks.export, checks.source)
                    && backup::direct::is_direct(&self.backup.result["source_export"])
                {
                    // 上一步已将实际发布身份与备份逐字段比对，只在本次持有窗口内传递。
                    let export = &self.backup.result["source_export"];
                    require_same_export(self.arm.source_export(), export)?;
                    held.checkpoint_with_export(
                        self.backend,
                        &document.value,
                        VerifiedDirectExport(export),
                    )?;
                    return document.assert_unchanged();
                }
                at(
                    "候选产品与维护来源",
                    live::verify_candidate(self.backend, &document.value, checks),
                )?;
            }
        }
        self.sources.as_ref().value().assert_unchanged()
    }

    pub(in crate::recovery) fn reference_plan(&self) -> &Value {
        &self.reference
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        let (id, work_dir) = reference_location(&self.reference)?;
        if reference::project_independent_b1(self.backend, id, work_dir, &self.arm, self.work)?
            != self.reference
        {
            return Err("独立 B1 参考计划在核验期间变化".into());
        }
        self.initialized.assert_unchanged()?;
        self.arm.check()?;
        self.envelope.assert_unchanged()?;
        self.backup_document.assert_unchanged()?;
        self.sources.as_ref().value().assert_unchanged()
    }
}

fn load_sources(
    backend: &Path,
    sources: RestoreSources<&Path>,
    expected_export: &Value,
) -> Result<RestoreSources<Document>> {
    let document = document::read(sources.value(), backend, "恢复产品来源清单")?;
    let validated = match sources {
        RestoreSources::Comparison(_) => comparison::validate(backend, &document)?,
        RestoreSources::Candidate(_) => comparison::candidate::validate(backend, &document)?,
    };
    require_same_export(expected_export, &validated["source_export"])?;
    Ok(sources.map(|_| document))
}

fn reference_location(reference: &Value) -> Result<(&str, &Path)> {
    let id = text(&reference["id"], "独立 B1 参考计划 ID")?;
    let work_dir = Path::new(text(&reference["work_dir"], "独立 B1 参考计划工作目录")?);
    Ok((id, work_dir))
}

fn independent_reference(value: &Value, side: RestoreInputSide) -> Result<&Map<String, Value>> {
    let envelope = exact(
        value,
        &[
            "format_version",
            "kind",
            "reference_plan",
            "arm_input",
            "source_export",
        ],
        "独立 B1 参考计划封装",
    )?;
    if !reference::is_independent_b1(value) || envelope["format_version"] != 1 {
        return Err("独立 B1 参考计划封装类型或版本无效".into());
    }
    let stored = object(&envelope["reference_plan"], "独立 B1 参考计划")?;
    if side != RestoreInputSide::Candidate
        || stored.get("target_side").and_then(Value::as_str) != Some("candidate")
    {
        return Err("独立 B1 产品计划只允许 candidate 侧".into());
    }
    Ok(envelope)
}

pub(super) fn require_same_export(original: &Value, observed: &Value) -> Result<()> {
    if original != observed {
        return Err("独立 B1 产品计划未绑定同一原共享导出".into());
    }
    Ok(())
}
