use std::path::PathBuf;

/// 性能身份准备的公开请求；所有写入都已由解析器确认显式 `--write`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PerformanceIdentitiesCommand {
    QuotaRefine {
        request: PathBuf,
    },
    QuotaExecution {
        request: PathBuf,
        sha256: String,
        reconcile: bool,
    },
    MeasurementInputs {
        request: PathBuf,
    },
    QuotaPlan {
        request: PathBuf,
    },
    QuotaObserve {
        request: PathBuf,
    },
    Plan {
        environment: PathBuf,
        output: PathBuf,
    },
    Apply {
        plan: PathBuf,
        state_dir: PathBuf,
    },
    Verify {
        plan: PathBuf,
        state_dir: PathBuf,
    },
}

impl PerformanceIdentitiesCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::QuotaExecution {
                reconcile: true, ..
            } => "quota-reconcile",
            Self::QuotaExecution {
                reconcile: false, ..
            } => "quota-apply",
            Self::MeasurementInputs { .. } => "measurement-inputs",
            Self::QuotaPlan { .. } => "quota-plan",
            Self::QuotaRefine { .. } => "quota-refine",
            Self::QuotaObserve { .. } => "quota-observe",
            Self::Plan { .. } => "plan",
            Self::Apply { .. } => "apply",
            Self::Verify { .. } => "verify",
        }
    }
}
