use std::path::Path;

use serde_json::Value;

use crate::{
    Result,
    cli::RecoveryInputsCommand,
    recovery::{
        clone::native::export::frozen::HeldPayloads,
        fixture_control::source_pair::execution::HeldTargetSource,
    },
};

mod arm;
pub(crate) mod backup;
mod backup_reference;
pub(crate) mod bindings;
pub(crate) mod chain;
pub(in crate::recovery) mod comparison;
pub(crate) mod document;
pub(in crate::recovery) mod domain;
pub(crate) use domain::canonical_endpoint;
mod fresh;
pub(in crate::recovery) mod independent_b1;
mod interrupted;
pub(in crate::recovery) mod inventory;
pub(in crate::recovery) mod measurement;
pub(crate) mod product;
mod product_fault_time;
pub(crate) mod product_record;
pub(crate) mod publish;
pub(crate) mod reference;
pub(crate) mod reference_configuration;
mod source;
pub(crate) mod source_runtime;
pub(crate) mod target;
pub(crate) mod target_plan;

#[derive(Clone, Copy, Default)]
pub(in crate::recovery) struct RestoreChecks<'a> {
    #[cfg(windows)]
    pub(in crate::recovery) projection:
        Option<&'a crate::recovery::fixture_control::successor::arm_target::projection::Projection>,
    pub(in crate::recovery) backup: Option<&'a inventory::HeldArtifacts>,
    pub(in crate::recovery) source: Option<&'a HeldTargetSource>,
    pub(in crate::recovery) export: Option<&'a HeldPayloads>,
    #[cfg(windows)]
    pub(in crate::recovery) candidate:
        Option<&'a crate::recovery::source::evidence::comparison::HeldCandidate>,
}

#[cfg(test)]
#[path = "../../../tests/internal/recovery_inputs_backup.rs"]
mod backup_tests;

pub(crate) const USAGE: &str = "cargo xtask check recovery inputs reconcile-interrupted-locks --registration <原续传登记> (--inspect | --output <新文件> --write)\n  cargo xtask check recovery inputs review-interrupted-copy --marker-close <已签收的标记结果> --output <新审阅> --write\n  cargo xtask check recovery inputs continue-interrupted-copy --approval <已批准文件> --approval-sha256 <精确摘要> --output <新文件> --write\n  cargo xtask check recovery inputs continue-interrupted-copy --approval <已批准文件> --approval-sha256 <精确摘要> --output <未使用的结果路径> --verify-projection\n  cargo xtask check recovery inputs observe-interrupted-copy --request <文件> --output <新文件> --write\n  cargo xtask check recovery inputs reference --arm-input <文件> --fresh-target-verify <文件> --side <base|candidate> --id <ID> --work-dir <新目录> [--output <新文件> --write]\n  cargo xtask check recovery inputs reference --independent-b1 --arm-input <原结果文件> --side candidate --id <ID> --work-dir <新目录> [--timings] [--output <新文件> --write]\n  cargo xtask check recovery inputs reference --candidate-backup [--candidate-relationship <直建导出必填的关系收据，历史导出禁用>] --source-export-result <正式导出结果> --source-generation <同代停止结果> --inventory <原始库存> --id <ID> --work-dir <新目录> [--output <新文件> --write]\n  cargo xtask check recovery inputs product --reference-plan <文件> --backup-receipt <文件> (--comparison-sources <文件> | --candidate-sources <文件>) --arm-input <文件> --fresh-target-verify <文件> --side <base|candidate> --id <ID> --fault-at <UTC Z 时间> [--timings] [--output <新文件> --write]（--timings 仅用于 --candidate-sources 和 --side candidate）\n  cargo xtask check recovery inputs bindings --reference-plan <文件> --target-plan <文件> --backup-receipt <文件> --record <文件> [--output <新文件> --write]\n  cargo xtask check recovery inputs measurement-bindings --reference-plan <reference-plan> --target-plan <target-plan> --backup-receipt <backup-receipt> --runtime-registration <runtime-registration> [--continuation-result <absolute-result-path> --continuation-sha256 <sha256> [--review-expired-registration]] --output <measurement-bindings> --write";

pub(crate) fn run(command: &RecoveryInputsCommand, root: &Path) -> Result<()> {
    let timings = match command {
        RecoveryInputsCommand::Reference(options) => options.timings,
        RecoveryInputsCommand::Product(options) => options.timings,
        _ => false,
    };
    if timings {
        return super::timing::with_report(true, || dispatch(command, root));
    }
    dispatch(command, root)
}

fn dispatch(command: &RecoveryInputsCommand, root: &Path) -> Result<()> {
    #[cfg(windows)]
    if let Some(result) = publish_independent(command, root) {
        return result;
    }
    let (operation, output, value) = match command {
        RecoveryInputsCommand::ReconcileInterruptedLocks {
            registration,
            output,
        } => {
            #[cfg(windows)]
            return interrupted::locks::run(root, registration, output.as_deref());
            #[cfg(not(windows))]
            {
                let _ = (registration, output);
                return Err("中断锁核对仅限已登记的 Windows 恢复现场".into());
            }
        }
        RecoveryInputsCommand::MeasurementBindings(options) => {
            return measurement::run(root, options);
        }
        RecoveryInputsCommand::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        RecoveryInputsCommand::Reference(options) => (
            "reference",
            options
                .publication
                .as_ref()
                .map(|value| value.output.as_path()),
            reference::build(root, options)?,
        ),
        RecoveryInputsCommand::CandidateBackupReference(options) => (
            "reference",
            options
                .publication
                .as_ref()
                .map(|value| value.output.as_path()),
            backup_reference::build(root, options)?,
        ),
        RecoveryInputsCommand::Product(options) => (
            "product",
            options
                .publication
                .as_ref()
                .map(|value| value.output.as_path()),
            product::build(root, options)?,
        ),
        RecoveryInputsCommand::ReviewInterruptedCopy {
            marker_close,
            output,
        } => {
            #[cfg(windows)]
            return interrupted::review(root, marker_close, output);
            #[cfg(not(windows))]
            {
                let _ = (marker_close, output);
                return Err("续传审阅仅支持原 Windows 测量主机".into());
            }
        }
        RecoveryInputsCommand::ContinueInterruptedCopy {
            approval,
            approval_sha256,
            output,
        } => {
            return interrupted::continue_authorized(root, approval, approval_sha256, output);
        }
        RecoveryInputsCommand::VerifyInterruptedProjection {
            approval,
            approval_sha256,
            output,
        } => {
            return interrupted::verify_projection(root, approval, approval_sha256, output);
        }
        RecoveryInputsCommand::ObserveInterruptedCopy { request, output } => {
            return interrupted::run(root, request, output);
        }
        RecoveryInputsCommand::Bindings(options) => (
            "bindings",
            options
                .publication
                .as_ref()
                .map(|value| value.output.as_path()),
            bindings::build(root, options)?,
        ),
    };
    if let Some(target) = output {
        crate::local_test_path::validate_local_test_path(
            target,
            root,
            crate::local_test_path::LocalTestPathKind::OutputFile,
        )?;
    }
    publish::finish(operation, output, &value, || rebuild(command, root))
}

// 仅这两条未占有工作目录的正式签发路径有三次重建。预览、历史比较和已发布目标继续单独核验。
#[cfg(windows)]
fn publish_independent(command: &RecoveryInputsCommand, root: &Path) -> Option<Result<()>> {
    use crate::cli::{ReferenceInputMode, RestoreInputSide, RestoreSources};

    match command {
        RecoveryInputsCommand::Reference(options)
            if options.side == RestoreInputSide::Candidate
                && matches!(options.mode, ReferenceInputMode::IndependentB1) =>
        {
            let target = &options.publication.as_ref()?.output;
            Some(publish::arm_plan(root, "reference", target, |scope| {
                reference::build_in(root, options, Some(scope))
            }))
        }
        RecoveryInputsCommand::Product(options)
            if options.side == RestoreInputSide::Candidate
                && matches!(options.sources, RestoreSources::Candidate(_)) =>
        {
            let target = &options.publication.as_ref()?.output;
            Some(publish::arm_plan(root, "product", target, |scope| {
                product::build_in(root, options, Some(scope))
            }))
        }
        _ => None,
    }
}

fn rebuild(command: &RecoveryInputsCommand, root: &Path) -> Result<Value> {
    match command {
        RecoveryInputsCommand::MeasurementBindings(_) => Err("测量现场观察不得自动重放".into()),
        RecoveryInputsCommand::Help => Err("恢复输入帮助没有可重建结果".into()),
        RecoveryInputsCommand::Reference(options) => reference::build(root, options),
        RecoveryInputsCommand::CandidateBackupReference(options) => {
            backup_reference::build(root, options)
        }
        RecoveryInputsCommand::Product(options) => product::build(root, options),
        RecoveryInputsCommand::ObserveInterruptedCopy { .. } => Err("禁止自动重放中断观察".into()),
        RecoveryInputsCommand::ReconcileInterruptedLocks { .. } => {
            Err("禁止自动重放中断锁核对或收口".into())
        }
        RecoveryInputsCommand::ReviewInterruptedCopy { .. } => Err("禁止自动重放续传审阅".into()),
        RecoveryInputsCommand::ContinueInterruptedCopy { .. } => Err("禁止自动重放对象接续".into()),
        RecoveryInputsCommand::VerifyInterruptedProjection { .. } => {
            Err("禁止自动重放对象接续投影核验".into())
        }
        RecoveryInputsCommand::Bindings(options) => bindings::build(root, options),
    }
}
