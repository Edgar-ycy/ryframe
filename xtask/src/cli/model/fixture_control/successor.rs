use std::path::PathBuf;

use super::FixtureSide;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureSuccessorCommand {
    Help,
    Relationship(FixtureSuccessorRelationship),
    GenerationRequest(FixtureSuccessorGeneration),
    ArmRequest(FixtureSuccessorArm),
    ArmInput(FixtureSuccessorArmInput),
    CloseExpired(FixtureSuccessorCloseExpired),
    MeasurementObserve(FixtureSuccessorMeasurementObserve),
    MeasurementRebind {
        inputs: FixtureSuccessorMeasurementObserve,
        observation: PathBuf,
    },
    DualReconcile {
        run_dir: PathBuf,
        write: bool,
    },
    RebootStorage {
        run_dir: PathBuf,
        registration: PathBuf,
        evidence: String,
        write: bool,
    },
    DualRestart {
        run_dir: PathBuf,
        registration: PathBuf,
        request: PathBuf,
        evidence: String,
    },
    DualTerminal {
        run_dir: PathBuf,
        registration: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorMeasurementObserve {
    pub(crate) run_dir: PathBuf,
    pub(crate) plan: PathBuf,
    pub(crate) report: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorCloseExpired {
    pub(crate) registration: PathBuf,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorRelationship {
    pub(crate) source_result: PathBuf,
    pub(crate) predecessor_review: PathBuf,
    pub(crate) predecessor_request: PathBuf,
    pub(crate) successor_review: PathBuf,
    pub(crate) mode: FixtureRelationshipMode,
    pub(crate) id: String,
    pub(crate) output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureRelationshipMode {
    Historical {
        seed: PathBuf,
        base: PathBuf,
        candidate: PathBuf,
    },
    CandidateRecovery {
        environment: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorGeneration {
    pub(crate) successor: PathBuf,
    pub(crate) source_backend: PathBuf,
    pub(crate) expected_head: String,
    pub(crate) backend_build: PathBuf,
    pub(crate) maintenance_build: PathBuf,
    pub(crate) source_environment: PathBuf,
    pub(crate) config_dir: PathBuf,
    pub(crate) execution_source: Option<PathBuf>,
    pub(crate) id: String,
    pub(crate) adapter_contract: Option<String>,
    pub(crate) product_backend: Option<PathBuf>,
    pub(crate) output: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorArm {
    pub(crate) successor: PathBuf,
    pub(crate) verification: Option<PathBuf>,
    pub(crate) source_export_result: PathBuf,
    pub(crate) workspace: PathBuf,
    pub(crate) id: String,
    pub(crate) side: FixtureSide,
    pub(crate) mode: FixtureArmMode,
    pub(crate) copy_directory: PathBuf,
    pub(crate) output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureArmMode {
    Historical,
    B1Measurement,
    CandidateRecovery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureSuccessorArmInput {
    pub(crate) timings: bool,
    pub(crate) request: PathBuf,
    pub(crate) run_dir: PathBuf,
}

impl FixtureSuccessorCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Relationship(_) => "relationship",
            Self::GenerationRequest(_) => "generation-request",
            Self::ArmRequest(_) => "arm-request",
            Self::ArmInput(_) => "arm-input",
            Self::CloseExpired(_) => "close-expired",
            Self::MeasurementObserve(_) => "measurement-observe",
            Self::MeasurementRebind { .. } => "measurement-rebind",
            Self::DualTerminal { .. } => "dual-terminal",
            Self::DualReconcile { .. } => "dual-reconcile",
            Self::RebootStorage { .. } => "reboot-storage",
            Self::DualRestart { .. } => "dual-restart",
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        match self {
            Self::DualReconcile { write, .. } | Self::RebootStorage { write, .. } => *write,
            Self::Help | Self::DualTerminal { .. } => false,
            Self::Relationship(_) | Self::DualRestart { .. } => true,
            Self::GenerationRequest(options) => options.output.is_some(),
            Self::ArmRequest(options) => options.output.is_some(),
            Self::ArmInput(_)
            | Self::CloseExpired(_)
            | Self::MeasurementObserve(_)
            | Self::MeasurementRebind { .. } => true,
        }
    }
}
