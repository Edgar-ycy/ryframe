use std::path::{Path, PathBuf};

pub(crate) const SOURCE_USAGE: &str = "用法：cargo xtask check recovery source verify --source-generation <同代启动收据> --output <新验证收据> --write\n  cargo xtask check recovery source verify-recover --source-generation <同代启动收据> --output <失败现场内待新建的 source-runtime.json> --write\n  cargo xtask check recovery source verify-before-retry --source-generation <同代启动收据绝对路径> --predecessor <已登记前驱文件绝对路径> --output <同代 verification-retry/source-runtime.json 绝对路径> --write\n  cargo xtask check recovery source verify-before-retry --plan\n  cargo xtask check recovery source verify-before-resume --source-generation <同代启动收据绝对路径> --predecessor <原外层受管退出收据 exit.json 的绝对路径> --output <同代 verification-retry-resume/source-runtime.json 绝对路径> --write\n  cargo xtask check recovery source comparison-capture --b0-backend <绝对目录> --b0-adapter-backend <绝对目录> --b0-frontend <绝对目录> --b0-backend-build <收据> --b0-backend-environment <配置> --b0-frontend-build <收据> --b1-backend <绝对目录> --b1-frontend <绝对目录> --b1-backend-build <收据> --b1-backend-environment <配置> --b1-frontend-build <收据> --source-export-result <导出结果> --output <新来源清单> --write\n  cargo xtask check recovery source comparison-verify --receipt <来源清单>\n  cargo xtask check recovery source candidate-stop --receipt <同代 verification/source-runtime.json> [--write]\n  cargo xtask check recovery source candidate-stop-resume --receipt <同代原封口 verification/source-runtime.json> --write\n  cargo xtask check recovery source candidate-export --receipt <已通过候选 STOP 收据> --write\n  cargo xtask check recovery source candidate-export-inspect --ledger <同一候选导出账本目录>\n  cargo xtask check recovery source candidate-export-incident --ledger <同一候选导出账本目录> [--review <原卷事故核验文件>]\n  cargo xtask check recovery source candidate-export-restart-rustfs --ledger <原 candidate-source-export 账本目录> --review <原卷事故核验文件> --write\n  cargo xtask check recovery source candidate-export-resume --ledger <原 candidate-source-export 账本目录> --successor <同账本 rustfs-successor/results/0001.json> --write\n  cargo xtask check recovery source candidate-export-seal --ledger <原 candidate-source-export 账本目录> --successor <同账本 rustfs-successor/results/0001.json> --write\n  cargo xtask check recovery source candidate-export-resume-inspect --ledger <原 candidate-source-export 账本目录> --successor <同账本 rustfs-successor/results/0001.json>\n  cargo xtask check recovery source candidate-successor-relationship-verify --receipt <原关系路径> --relationship-bytes <原文件字节数> --relationship-sha256 <原文件摘要>\n  cargo xtask check recovery source candidate-successor-relationship --original-relationship <原直建关系> --review <后继审阅> --candidate-environment <后继配置收据> --environment-sha256 <原收据摘要> --source-export-result <原正式导出> --id <新ID> --output <新关系> --write\n  cargo xtask check recovery source candidate-relationship --review <候选审阅> --candidate-environment <候选挂接配置> --source-export-result <正式导出> --id <ID> --output <新关系> --write\n  cargo xtask check recovery source candidate-capture --candidate-backend <绝对目录> --candidate-frontend <绝对目录> --candidate-backend-build <收据> --candidate-backend-environment <配置> --candidate-frontend-build <收据> --source-export-result <导出结果> --output <新来源清单> --write";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceOperation {
    Verify,
    VerifyRecover,
    VerifyBeforeRetry,
    VerifyBeforeResume,
    CandidateStop,
    CandidateStopResume,
    CandidateExport,
    CandidateExportInspect,
    CandidateExportIncident,
    CandidateExportRestartRustfs,
    CandidateExportResume,
    CandidateExportSeal,
    CandidateExportResumeInspect,
    CandidateRelationship,
    CandidateSuccessorRelationship,
    CandidateSuccessorRelationshipVerify,
    ComparisonCapture,
    ComparisonVerify,
    CandidateCapture,
}

impl SourceOperation {
    pub(crate) const fn requires_export_successor(self) -> bool {
        matches!(
            self,
            Self::CandidateExportResume
                | Self::CandidateExportSeal
                | Self::CandidateExportResumeInspect
        )
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Verify => "verify",
            Self::VerifyRecover => "verify-recover",
            Self::VerifyBeforeRetry => "verify-before-retry",
            Self::VerifyBeforeResume => "verify-before-resume",
            Self::ComparisonCapture => "comparison-capture",
            Self::ComparisonVerify => "comparison-verify",
            Self::CandidateStop => "candidate-stop",
            Self::CandidateStopResume => "candidate-stop-resume",
            Self::CandidateExport => "candidate-export",
            Self::CandidateExportInspect => "candidate-export-inspect",
            Self::CandidateExportIncident => "candidate-export-incident",
            Self::CandidateExportRestartRustfs => "candidate-export-restart-rustfs",
            Self::CandidateExportResume => "candidate-export-resume",
            Self::CandidateExportSeal => "candidate-export-seal",
            Self::CandidateExportResumeInspect => "candidate-export-resume-inspect",
            Self::CandidateRelationship => "candidate-relationship",
            Self::CandidateSuccessorRelationship => "candidate-successor-relationship",
            Self::CandidateSuccessorRelationshipVerify => "candidate-successor-relationship-verify",
            Self::CandidateCapture => "candidate-capture",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceVerifyOptions {
    pub(crate) source_generation: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceVerifyRetryOptions {
    pub(crate) source_generation: PathBuf,
    pub(crate) predecessor: PathBuf,
    pub(crate) output: PathBuf,
}

pub(crate) fn is_candidate_export_ledger(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "candidate-source-export")
}

pub(crate) fn is_candidate_export_successor(ledger: &Path, successor: &Path) -> bool {
    is_candidate_export_ledger(ledger)
        && ledger.join("rustfs-successor/results/0001.json") == successor
}

pub(crate) fn is_source_runtime_output(output: &Path) -> bool {
    output
        .file_name()
        .is_some_and(|name| name == "source-runtime.json")
        && output
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "verification")
}

pub(crate) fn is_source_runtime_retry_output(output: &Path) -> bool {
    output
        .file_name()
        .is_some_and(|name| name == "source-runtime.json")
        && output
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "verification-retry")
}

pub(crate) fn is_source_runtime_resume_output(output: &Path) -> bool {
    output
        .file_name()
        .is_some_and(|name| name == "source-runtime.json")
        && output
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "verification-retry-resume")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceComparisonCaptureOptions {
    pub(crate) b0_backend: PathBuf,
    pub(crate) b0_adapter_backend: PathBuf,
    pub(crate) b0_frontend: PathBuf,
    pub(crate) b0_backend_build: PathBuf,
    pub(crate) b0_backend_environment: PathBuf,
    pub(crate) b0_frontend_build: PathBuf,
    pub(crate) b1_backend: PathBuf,
    pub(crate) b1_frontend: PathBuf,
    pub(crate) b1_backend_build: PathBuf,
    pub(crate) b1_backend_environment: PathBuf,
    pub(crate) b1_frontend_build: PathBuf,
    pub(crate) source_export_result: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceCandidateRelationshipOptions {
    pub(crate) review: PathBuf,
    pub(crate) environment: PathBuf,
    pub(crate) source_export_result: PathBuf,
    pub(crate) id: String,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceCandidateCaptureOptions {
    pub(crate) backend: PathBuf,
    pub(crate) frontend: PathBuf,
    pub(crate) backend_build: PathBuf,
    pub(crate) backend_environment: PathBuf,
    pub(crate) frontend_build: PathBuf,
    pub(crate) source_export_result: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceCommand {
    Help(Option<SourceOperation>),
    Verify(SourceVerifyOptions),
    VerifyRecover(SourceVerifyOptions),
    VerifyBeforeRetry(SourceVerifyRetryOptions),
    VerifyBeforeResume(SourceVerifyRetryOptions),
    VerifyBeforeRetryPlan,
    ComparisonCapture(Box<SourceComparisonCaptureOptions>),
    ComparisonVerify {
        receipt: PathBuf,
    },
    CandidateStop {
        receipt: PathBuf,
        write: bool,
    },
    CandidateStopResume {
        receipt: PathBuf,
    },
    CandidateExport {
        receipt: PathBuf,
    },
    CandidateExportInspect {
        ledger: PathBuf,
    },
    CandidateExportIncident {
        ledger: PathBuf,
        review: Option<PathBuf>,
    },
    CandidateExportRestartRustfs {
        ledger: PathBuf,
        review: PathBuf,
    },
    CandidateExportResume {
        ledger: PathBuf,
        successor: PathBuf,
    },
    CandidateExportSeal {
        ledger: PathBuf,
        successor: PathBuf,
    },
    CandidateExportResumeInspect {
        ledger: PathBuf,
        successor: PathBuf,
    },
    CandidateRelationship(SourceCandidateRelationshipOptions),
    CandidateSuccessorRelationship(SourceCandidateRelationshipOptions, PathBuf, String),
    CandidateSuccessorRelationshipVerify {
        receipt: PathBuf,
        bytes: u64,
        sha256: String,
    },
    CandidateCapture(Box<SourceCandidateCaptureOptions>),
}
