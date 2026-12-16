use std::path::PathBuf;

use super::{FixtureFileOutput, FixtureSide};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureEnvironmentInputs {
    pub(crate) review: PathBuf,
    pub(crate) execution_source: PathBuf,
    pub(crate) maintenance_build: PathBuf,
    pub(crate) side: FixtureSide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureSecretCredential {
    Administrator,
    Jwt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureEnvironmentCommand {
    Help,
    Plan(FixtureEnvironmentInputs),
    PrepareSuccessor(SuccessorEnvironment),
    PrepareSuccessorRuntime(SuccessorRuntimeEnvironment),
    Prepare {
        inputs: FixtureEnvironmentInputs,
        output: PathBuf,
        secrets_dir: Option<PathBuf>,
    },
    Review {
        review: PathBuf,
        output: FixtureFileOutput,
    },
    MeasurementSecrets {
        execution_source: PathBuf,
        mysql_client: PathBuf,
        output: PathBuf,
    },
    RotateSecrets {
        fixture: PathBuf,
        output: PathBuf,
        credential: FixtureSecretCredential,
        secrets_dir: Option<PathBuf>,
    },
    BootstrapSecrets {
        source_fixture: PathBuf,
        source_secrets: PathBuf,
        fixture: PathBuf,
    },
}

impl FixtureEnvironmentCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Plan(_) => "plan",
            Self::PrepareSuccessor(_) => "prepare-successor",
            Self::PrepareSuccessorRuntime(_) => "prepare-successor-runtime",
            Self::Prepare { .. } => "prepare",
            Self::Review { .. } => "review",
            Self::MeasurementSecrets { .. } => "measurement-secrets",
            Self::RotateSecrets { .. } => "rotate-secrets",
            Self::BootstrapSecrets { .. } => "bootstrap-secrets",
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        !matches!(self, Self::Help | Self::Plan(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuccessorRuntimeEnvironment {
    pub(crate) relationship: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuccessorEnvironment {
    pub(crate) review: PathBuf,
    pub(crate) execution_source: PathBuf,
    pub(crate) maintenance_build: PathBuf,
    pub(crate) secrets_dir: PathBuf,
    pub(crate) output: PathBuf,
}
