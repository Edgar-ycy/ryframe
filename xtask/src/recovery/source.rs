use std::path::Path;

use crate::recovery::clone::native::export::candidate_direct as candidate_export;

use crate::{
    Result,
    cli::{
        SOURCE_USAGE, SourceCandidateCaptureOptions, SourceCommand, SourceComparisonCaptureOptions,
        is_candidate_export_ledger, is_candidate_export_successor, is_source_runtime_output,
        is_source_runtime_resume_output, is_source_runtime_retry_output,
    },
    local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path},
};
#[path = "source/evidence.rs"]
pub(crate) mod evidence;

pub(super) fn run(command: &SourceCommand, root: &Path) -> Result<()> {
    if let SourceCommand::Help(operation) = command {
        if let Some(operation) = operation {
            println!("source {}\n\n{SOURCE_USAGE}", operation.as_str());
        } else {
            println!("{SOURCE_USAGE}");
        }
        return Ok(());
    }
    validate_command(command, root)?;
    let value = match command {
        SourceCommand::Verify(options) => {
            evidence::execution::run(root, &options.source_generation, &options.output, false)?
        }
        SourceCommand::VerifyRecover(options) => {
            evidence::execution::run(root, &options.source_generation, &options.output, true)?
        }
        SourceCommand::VerifyBeforeRetry(options) => evidence::source_runtime_verify_retry(
            root,
            &options.source_generation,
            &options.predecessor,
            &options.output,
        )?,
        SourceCommand::VerifyBeforeResume(options) => evidence::execution::run_resume(
            root,
            &options.source_generation,
            &options.predecessor,
            &options.output,
        )?,
        SourceCommand::VerifyBeforeRetryPlan => evidence::source_runtime_verify_retry_plan()?,
        SourceCommand::ComparisonCapture(options) => {
            evidence::comparison::run_capture(root, options)?
        }
        SourceCommand::ComparisonVerify { receipt } => {
            evidence::comparison::run_verify(root, receipt)?
        }
        SourceCommand::CandidateStop { receipt, write } => {
            let binding = crate::recovery::clone::native::resources::common::binding(receipt)?;
            evidence::control::candidate_direct::run(root, &binding, *write)?
        }
        SourceCommand::CandidateStopResume { receipt } => {
            let binding = crate::recovery::clone::native::resources::common::binding(receipt)?;
            evidence::control::candidate_direct::resume(root, &binding)?
        }
        SourceCommand::CandidateExport { receipt } => {
            let binding = crate::recovery::clone::native::resources::common::binding(receipt)?;
            candidate_export::run(root, &binding)?
        }
        SourceCommand::CandidateExportInspect { ledger } => {
            candidate_export::inspect_complete(root, ledger)?
        }
        SourceCommand::CandidateExportIncident { ledger, review } => {
            candidate_export::inspect_failed(root, ledger, review.as_deref())?
        }
        SourceCommand::CandidateExportRestartRustfs { ledger, review } => {
            candidate_export::restart_rustfs(root, ledger, review)?
        }
        SourceCommand::CandidateExportResume { ledger, successor } => {
            candidate_export::resume(root, ledger, successor)?
        }
        SourceCommand::CandidateExportSeal { ledger, successor } => {
            candidate_export::seal(root, ledger, successor)?
        }
        SourceCommand::CandidateExportResumeInspect { ledger, successor } => {
            candidate_export::inspect_resume(root, ledger, successor)?
        }
        SourceCommand::CandidateRelationship(options) => {
            crate::recovery::clone::native::cache::binding::source::relationship::publish_direct(
                root,
                &options.review,
                &options.environment,
                &options.source_export_result,
                &options.id,
                &options.output,
            )?
        }
        SourceCommand::CandidateSuccessorRelationship(options, original, hash) => {
            crate::recovery::clone::native::cache::binding::source::relationship::publish_successor(
                root, options, original, hash,
            )?
        }
        SourceCommand::CandidateSuccessorRelationshipVerify {
            receipt,
            bytes,
            sha256,
        } => {
            let descriptor = serde_json::json!({"path":receipt,"bytes":bytes,"sha256":sha256});
            use crate::recovery::clone::native::cache::binding::source::relationship;
            let verified = relationship::read_successor(root, &descriptor)?;
            serde_json::json!({"status":"candidate_successor_relationship_verified","result":descriptor,
                "relationship_sha256":verified["relationship_sha256"],"ready_for_execution":false,
                "remote_writes":0,"restore_qualified":false})
        }
        SourceCommand::CandidateCapture(options) => evidence::comparison::publish_candidate(
            root,
            &options.source_export_result,
            &evidence::comparison::CandidateArmPaths {
                backend: &options.backend,
                frontend: &options.frontend,
                backend_build: &options.backend_build,
                backend_environment: &options.backend_environment,
                frontend_build: &options.frontend_build,
            },
            &options.output,
        )?,
        SourceCommand::Help(_) => unreachable!("帮助已处理"),
    };
    println!("{}", serde_json::to_string(&value)?);
    Ok(())
}
pub(crate) fn validate_command(command: &SourceCommand, root: &Path) -> Result<()> {
    match command {
        SourceCommand::Verify(options) => {
            local(
                &options.source_generation,
                root,
                LocalTestPathKind::ExistingFile,
            )?;
            local(&options.output, root, LocalTestPathKind::OutputFile)?;
            if is_source_runtime_output(&options.output) {
                Ok(())
            } else {
                Err("来源验证收据必须使用同代 verification/source-runtime.json".into())
            }
        }
        SourceCommand::VerifyRecover(options) => {
            local(
                &options.source_generation,
                root,
                LocalTestPathKind::ExistingFile,
            )?;
            local(&options.output, root, LocalTestPathKind::OutputFile)?;
            local(
                options
                    .output
                    .parent()
                    .ok_or("来源恢复收据缺少 verification 父目录")?,
                root,
                LocalTestPathKind::ExistingDirectory,
            )?;
            if is_source_runtime_output(&options.output) {
                Ok(())
            } else {
                Err("来源恢复收据必须使用同代 verification/source-runtime.json".into())
            }
        }
        SourceCommand::VerifyBeforeRetry(options) => {
            local(
                &options.source_generation,
                root,
                LocalTestPathKind::ExistingFile,
            )?;
            local(&options.predecessor, root, LocalTestPathKind::ExistingFile)?;
            local(&options.output, root, LocalTestPathKind::OutputFile)?;
            if is_source_runtime_retry_output(&options.output) {
                Ok(())
            } else {
                Err("来源接续收据必须使用同代 verification-retry/source-runtime.json".into())
            }
        }
        SourceCommand::VerifyBeforeResume(options) => {
            local(
                &options.source_generation,
                root,
                LocalTestPathKind::ExistingFile,
            )?;
            local(&options.output, root, LocalTestPathKind::OutputFile)?;
            validate_absolute_path(&options.predecessor, LocalTestPathKind::ExistingFile)?;
            if options
                .predecessor
                .file_name()
                .is_none_or(|name| name != "exit.json")
                || !is_source_runtime_resume_output(&options.output)
            {
                return Err("来源续采必须使用原外层 exit.json 和同代 verification-retry-resume/source-runtime.json".into());
            }
            Ok(())
        }
        SourceCommand::VerifyBeforeRetryPlan => Ok(()),
        SourceCommand::ComparisonCapture(options) => validate_capture(options, root),
        SourceCommand::ComparisonVerify { receipt } => {
            local(receipt, root, LocalTestPathKind::ExistingFile)
        }
        SourceCommand::CandidateStop { receipt, .. }
        | SourceCommand::CandidateStopResume { receipt } => {
            local(receipt, root, LocalTestPathKind::ExistingFile)?;
            if is_source_runtime_output(receipt) {
                Ok(())
            } else {
                Err("候选来源停止只接受同代 verification/source-runtime.json".into())
            }
        }
        SourceCommand::CandidateExport { receipt } => {
            local(receipt, root, LocalTestPathKind::ExistingFile)
        }
        SourceCommand::CandidateExportInspect { ledger }
        | SourceCommand::CandidateExportIncident {
            ledger,
            review: None,
        } => local(ledger, root, LocalTestPathKind::ExistingDirectory),
        SourceCommand::CandidateExportResume { ledger, successor }
        | SourceCommand::CandidateExportSeal { ledger, successor }
        | SourceCommand::CandidateExportResumeInspect { ledger, successor } => {
            local(ledger, root, LocalTestPathKind::ExistingDirectory)?;
            local(successor, root, LocalTestPathKind::ExistingFile)?;
            if !is_candidate_export_successor(ledger, successor) {
                return Err("导出接续只接受原 candidate-source-export 账本下的 rustfs-successor/results/0001.json".into());
            }
            Ok(())
        }
        SourceCommand::CandidateExportIncident {
            ledger,
            review: Some(review),
        }
        | SourceCommand::CandidateExportRestartRustfs { ledger, review } => {
            local(ledger, root, LocalTestPathKind::ExistingDirectory)?;
            if matches!(command, SourceCommand::CandidateExportRestartRustfs { .. })
                && !is_candidate_export_ledger(ledger)
            {
                return Err("RustFS 接续只接受原 candidate-source-export 账本目录".into());
            }
            local(review, root, LocalTestPathKind::ExistingFile)
        }
        SourceCommand::CandidateRelationship(options)
        | SourceCommand::CandidateSuccessorRelationship(options, ..) => {
            if let SourceCommand::CandidateSuccessorRelationship(_, original, _) = command {
                local(original, root, LocalTestPathKind::ExistingFile)?;
            }
            local(&options.review, root, LocalTestPathKind::ExistingFile)?;
            local(&options.environment, root, LocalTestPathKind::ExistingFile)?;
            local(
                &options.source_export_result,
                root,
                LocalTestPathKind::ExistingFile,
            )?;
            local(&options.output, root, LocalTestPathKind::OutputFile)
        }
        SourceCommand::CandidateSuccessorRelationshipVerify { receipt, .. } => {
            local(receipt, root, LocalTestPathKind::ExistingFile)
        }
        SourceCommand::CandidateCapture(options) => validate_candidate_capture(options, root),
        SourceCommand::Help(_) => Err("source 帮助没有可执行请求".into()),
    }
}

fn validate_candidate_capture(options: &SourceCandidateCaptureOptions, root: &Path) -> Result<()> {
    external(&options.backend, LocalTestPathKind::ExistingDirectory)?;
    external(&options.frontend, LocalTestPathKind::ExistingDirectory)?;
    local(
        &options.backend_build,
        &options.backend,
        LocalTestPathKind::ExistingFile,
    )?;
    local(
        &options.backend_environment,
        &options.backend,
        LocalTestPathKind::ExistingFile,
    )?;
    frontend_receipt(&options.frontend_build, &options.frontend)?;
    local(
        &options.source_export_result,
        root,
        LocalTestPathKind::ExistingFile,
    )?;
    local(&options.output, root, LocalTestPathKind::OutputFile)
}

fn validate_capture(options: &SourceComparisonCaptureOptions, root: &Path) -> Result<()> {
    let sources = [
        options.b0_backend.as_path(),
        options.b0_adapter_backend.as_path(),
        options.b0_frontend.as_path(),
        options.b1_backend.as_path(),
        options.b1_frontend.as_path(),
    ];
    for source in sources {
        external(source, LocalTestPathKind::ExistingDirectory)?;
    }
    local(
        &options.b0_backend_build,
        &options.b0_adapter_backend,
        LocalTestPathKind::ExistingFile,
    )?;
    local(
        &options.b1_backend_build,
        &options.b1_backend,
        LocalTestPathKind::ExistingFile,
    )?;
    local(
        &options.b0_backend_environment,
        &options.b0_adapter_backend,
        LocalTestPathKind::ExistingFile,
    )?;
    frontend_receipt(&options.b0_frontend_build, &options.b0_frontend)?;
    local(
        &options.b1_backend_environment,
        &options.b1_backend,
        LocalTestPathKind::ExistingFile,
    )?;
    frontend_receipt(&options.b1_frontend_build, &options.b1_frontend)?;
    local(
        &options.source_export_result,
        root,
        LocalTestPathKind::ExistingFile,
    )?;
    local(&options.output, root, LocalTestPathKind::OutputFile)?;
    distinct_sources(&sources)
}

fn frontend_receipt(receipt: &Path, frontend: &Path) -> Result<()> {
    external(receipt, LocalTestPathKind::ExistingFile)?;
    if receipt == frontend.join("dist/.vite/restore-build.json") {
        Ok(())
    } else {
        Err("前端恢复构建收据必须位于对应来源的 dist/.vite/restore-build.json".into())
    }
}

fn distinct_sources(sources: &[&Path; 5]) -> Result<()> {
    for (index, source) in sources.iter().enumerate() {
        if sources[..index].contains(source) {
            return Err("B0/B1 产品、适配和前端必须使用五个独立工作树".into());
        }
    }
    Ok(())
}

fn local(path: &Path, root: &Path, kind: LocalTestPathKind) -> Result<()> {
    validate_local_test_path(path, root, kind)
        .map(|_| ())
        .map_err(Into::into)
}

fn external(path: &Path, kind: LocalTestPathKind) -> Result<()> {
    validate_absolute_path(path, kind)
        .map(|_| ())
        .map_err(Into::into)
}
