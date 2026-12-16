use std::path::PathBuf;

use super::{FixtureFileOutput, FixtureSide};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureRequestCommand {
    Help,
    Publish(FixtureRequestOptions),
    Successor(FixtureSuccessorRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureRequestOptions {
    pub(crate) environment: PathBuf,
    pub(crate) candidate_relationship: Option<PathBuf>,
    pub(crate) service_run: PathBuf,
    pub(crate) id: String,
    pub(crate) side: FixtureSide,
    pub(crate) output: FixtureFileOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureRequestFile {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorRequest {
    pub(crate) relationship: FixtureRequestFile,
    pub(crate) runtime: FixtureRequestFile,
    pub(crate) id: String,
    pub(crate) output: PathBuf,
}

impl FixtureRequestCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Publish(_) => "publish",
            Self::Successor(_) => "successor",
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        !matches!(self, Self::Help)
    }
}
