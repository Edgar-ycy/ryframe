use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreSources<T = PathBuf> {
    Comparison(T),
    Candidate(T),
}

impl<T> RestoreSources<T> {
    pub(crate) fn as_ref(&self) -> RestoreSources<&T> {
        match self {
            Self::Comparison(value) => RestoreSources::Comparison(value),
            Self::Candidate(value) => RestoreSources::Candidate(value),
        }
    }

    pub(crate) fn map<U>(self, map: impl FnOnce(T) -> U) -> RestoreSources<U> {
        match self {
            Self::Comparison(value) => RestoreSources::Comparison(map(value)),
            Self::Candidate(value) => RestoreSources::Candidate(map(value)),
        }
    }

    pub(crate) fn value(self) -> T {
        match self {
            Self::Comparison(value) | Self::Candidate(value) => value,
        }
    }

    pub(crate) fn field(&self) -> &'static str {
        match self {
            Self::Comparison(_) => "comparison_sources",
            Self::Candidate(_) => "candidate_sources",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreInputSide {
    Base,
    Candidate,
}

impl RestoreInputSide {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Candidate => "candidate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestoreInputPublication {
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReferenceInputMode {
    Successor { fresh_target_verify: PathBuf },
    IndependentB1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReferenceInputOptions {
    pub(crate) timings: bool,
    pub(crate) arm_input: PathBuf,
    pub(crate) mode: ReferenceInputMode,
    pub(crate) side: RestoreInputSide,
    pub(crate) id: String,
    pub(crate) work_dir: PathBuf,
    pub(crate) publication: Option<RestoreInputPublication>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CandidateBackupReferenceOptions {
    pub(crate) candidate_relationship: Option<PathBuf>,
    pub(crate) source_export_result: PathBuf,
    pub(crate) source_generation: PathBuf,
    pub(crate) inventory: PathBuf,
    pub(crate) id: String,
    pub(crate) work_dir: PathBuf,
    pub(crate) publication: Option<RestoreInputPublication>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProductInputOptions {
    pub(crate) timings: bool,
    pub(crate) reference_plan: PathBuf,
    pub(crate) backup_receipt: PathBuf,
    pub(crate) sources: RestoreSources,
    pub(crate) arm_input: PathBuf,
    pub(crate) fresh_target_verify: PathBuf,
    pub(crate) side: RestoreInputSide,
    pub(crate) id: String,
    pub(crate) fault_at: String,
    pub(crate) publication: Option<RestoreInputPublication>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingsInputOptions {
    pub(crate) reference_plan: PathBuf,
    pub(crate) target_plan: PathBuf,
    pub(crate) backup_receipt: PathBuf,
    pub(crate) record: PathBuf,
    pub(crate) publication: Option<RestoreInputPublication>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MeasurementInputOptions {
    pub(crate) reference_plan: PathBuf,
    pub(crate) target_plan: PathBuf,
    pub(crate) backup_receipt: PathBuf,
    pub(crate) runtime_registration: PathBuf,
    pub(crate) continuation: Option<(PathBuf, String)>,
    pub(crate) review_expired_registration: bool,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecoveryInputsCommand {
    MeasurementBindings(MeasurementInputOptions),
    Help,
    Reference(ReferenceInputOptions),
    CandidateBackupReference(CandidateBackupReferenceOptions),
    Product(ProductInputOptions),
    Bindings(BindingsInputOptions),
    ReviewInterruptedCopy {
        marker_close: PathBuf,
        output: PathBuf,
    },
    ObserveInterruptedCopy {
        request: PathBuf,
        output: PathBuf,
    },
    ReconcileInterruptedLocks {
        registration: PathBuf,
        output: Option<PathBuf>,
    },
    ContinueInterruptedCopy {
        approval: PathBuf,
        approval_sha256: String,
        output: PathBuf,
    },
    VerifyInterruptedProjection {
        approval: PathBuf,
        approval_sha256: String,
        output: PathBuf,
    },
}
