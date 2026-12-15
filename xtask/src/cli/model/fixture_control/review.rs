use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureReviewCommand {
    Help,
    Renew(FixtureReviewOptions),
    Candidate(FixtureReviewOptions),
    Measurement(FixtureReviewOptions, MeasurementDatabase),
    AfterReconcile(FixtureReconciledReview),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MeasurementDatabase {
    pub(crate) port: u16,
    pub(crate) server_uuid: uuid::Uuid,
    pub(crate) secrets_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureReconciledReview {
    pub(crate) workspace: PathBuf,
    pub(crate) execution_source: PathBuf,
    pub(crate) future_root: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureReviewOptions {
    pub(crate) template: PathBuf,
    pub(crate) execution_source: PathBuf,
    pub(crate) future_root: PathBuf,
    pub(crate) id: String,
    pub(crate) api_port: u16,
    pub(crate) worker_port: u16,
    pub(crate) frontend_port: u16,
    pub(crate) rustfs_api_port: u16,
    pub(crate) rustfs_console_port: u16,
    pub(crate) redis_port: u16,
    pub(crate) output: PathBuf,
}

impl FixtureReviewCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Renew(_) => "renew",
            Self::Candidate(_) => "candidate",
            Self::Measurement(..) => "measurement",
            Self::AfterReconcile(_) => "after-reconcile",
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        matches!(
            self,
            Self::Renew(_) | Self::Candidate(_) | Self::Measurement(..) | Self::AfterReconcile(_)
        )
    }
}
