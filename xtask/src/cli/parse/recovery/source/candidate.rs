use super::{
    BTreeMap, CliError, LocalTestPathKind, SourceCommand, ensure_only, external_directory,
    frontend_receipt, local_path, repository_receipt, required, root_dir,
};
use crate::cli::{SourceCandidateCaptureOptions, SourceCandidateRelationshipOptions};

pub(super) fn relationship(
    values: &BTreeMap<&str, &str>,
    successor: bool,
) -> Result<SourceCommand, CliError> {
    let mut fields = vec![
        "--review",
        "--candidate-environment",
        "--source-export-result",
        "--id",
        "--output",
    ];
    let operation = if successor {
        fields.extend(["--original-relationship", "--environment-sha256"]);
        "candidate-successor-relationship"
    } else {
        "candidate-relationship"
    };
    ensure_only(values, &fields, operation)?;
    let root = root_dir();
    let read = |name, label| {
        local_path(
            required(values, name)?,
            &root,
            LocalTestPathKind::ExistingFile,
            label,
        )
    };
    let options = SourceCandidateRelationshipOptions {
        review: read("--review", "候选直建审阅")?,
        environment: read("--candidate-environment", "候选直建私有环境")?,
        source_export_result: read("--source-export-result", "候选正式导出")?,
        id: required(values, "--id")?.to_owned(),
        output: local_path(
            required(values, "--output")?,
            &root,
            LocalTestPathKind::OutputFile,
            "候选直建关系",
        )?,
    };
    Ok(if successor {
        let hash = required(values, "--environment-sha256")?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CliError::new("后继配置收据须提供 64 位十六进制文件摘要"));
        }
        SourceCommand::CandidateSuccessorRelationship(
            options,
            read("--original-relationship", "旧候选关系")?,
            hash.to_ascii_lowercase(),
        )
    } else {
        SourceCommand::CandidateRelationship(options)
    })
}

pub(super) fn capture(values: &BTreeMap<&str, &str>) -> Result<SourceCommand, CliError> {
    ensure_only(
        values,
        &[
            "--candidate-backend",
            "--candidate-frontend",
            "--candidate-backend-build",
            "--candidate-backend-environment",
            "--candidate-frontend-build",
            "--source-export-result",
            "--output",
        ],
        "candidate-capture",
    )?;
    let root = root_dir();
    let backend = external_directory(required(values, "--candidate-backend")?, "候选后端")?;
    let frontend = external_directory(required(values, "--candidate-frontend")?, "候选前端")?;
    Ok(SourceCommand::CandidateCapture(Box::new(
        SourceCandidateCaptureOptions {
            backend_build: repository_receipt(
                required(values, "--candidate-backend-build")?,
                &root,
                &backend,
                LocalTestPathKind::ExistingFile,
                "候选后端构建收据",
            )?,
            backend_environment: local_path(
                required(values, "--candidate-backend-environment")?,
                &backend,
                LocalTestPathKind::ExistingFile,
                "候选后端构建环境",
            )?,
            frontend_build: frontend_receipt(
                required(values, "--candidate-frontend-build")?,
                &frontend,
                "候选前端构建收据",
            )?,
            source_export_result: local_path(
                required(values, "--source-export-result")?,
                &root,
                LocalTestPathKind::ExistingFile,
                "来源导出结果",
            )?,
            output: local_path(
                required(values, "--output")?,
                &root,
                LocalTestPathKind::OutputFile,
                "候选来源清单",
            )?,
            backend,
            frontend,
        },
    )))
}
