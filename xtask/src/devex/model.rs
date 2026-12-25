use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

#[path = "model/baseline.rs"]
mod baseline;
#[path = "model/execution_contract.rs"]
mod execution_contract;
#[path = "model/runtime.rs"]
mod runtime;
#[path = "model/steps.rs"]
mod steps;
use steps::*;

pub(crate) use baseline::{
    BaselineContract, BaselineProvenance, FrontendAdaptation, PairedWorkloadContract,
    SaveAdaptation,
};
pub(crate) use execution_contract::{
    RESOURCE_GATE_DECISION_TEMPLATE, RESOURCE_GATE_TARGETED_ACTIVATION,
};
pub(super) use steps::is_common_frontend_fast;
pub(super) use steps::{PAIRED_SAVE_OUTPUT, uses_historical_save_protocol};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum DevexSuite {
    RustColdBuild,
    RustIncremental,
    CargoDevSave,
    ResourceGenerator,
    ResourceGate,
    RustGate,
    RustSccache,
    FrontendFast,
    FrontendBuild,
    RuntimeHomepage,
    RuntimeApi,
    RuntimeJobs,
    RuntimeTenants,
}

impl DevexSuite {
    pub(crate) const ALL: [Self; 13] = [
        Self::RustColdBuild,
        Self::RustIncremental,
        Self::CargoDevSave,
        Self::ResourceGenerator,
        Self::ResourceGate,
        Self::RustGate,
        Self::RustSccache,
        Self::FrontendFast,
        Self::FrontendBuild,
        Self::RuntimeHomepage,
        Self::RuntimeApi,
        Self::RuntimeJobs,
        Self::RuntimeTenants,
    ];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|suite| suite.as_str() == value)
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RustColdBuild => "rust-cold-build",
            Self::RustIncremental => "rust-incremental",
            Self::CargoDevSave => "cargo-dev-save",
            Self::ResourceGenerator => "resource-generator",
            Self::ResourceGate => "resource-gate",
            Self::RustGate => "rust-gate",
            Self::RustSccache => "rust-sccache",
            Self::FrontendFast => "frontend-fast",
            Self::FrontendBuild => "frontend-build",
            Self::RuntimeHomepage => "runtime-homepage",
            Self::RuntimeApi => "runtime-api",
            Self::RuntimeJobs => "runtime-jobs",
            Self::RuntimeTenants => "runtime-tenants",
        }
    }

    pub(crate) fn definition(self, variant: &str) -> Result<SuiteDefinition, String> {
        match self {
            Self::RuntimeHomepage | Self::RuntimeApi | Self::RuntimeJobs | Self::RuntimeTenants => {
                runtime::definition(self, variant)
            }
            Self::RustColdBuild => Ok(SuiteDefinition {
                steps: rust_steps(variant, BuildProfile::Build)?,
                features: rust_features(variant)?,
                environment: &[("CARGO_INCREMENTAL", "0")],
                remove_environment: &[
                    "RUSTC_WRAPPER",
                    "SCCACHE_RECACHE",
                    "CMAKE_C_COMPILER_LAUNCHER",
                    "CMAKE_CXX_COMPILER_LAUNCHER",
                ],
                requirement: SuiteRequirement::Ready,
                requires_frontend: false,
            }),
            Self::RustIncremental => Ok(SuiteDefinition {
                steps: rust_steps(variant, BuildProfile::Check)?,
                features: rust_features(variant)?,
                environment: &[("CARGO_INCREMENTAL", "1")],
                remove_environment: &[],
                requirement: SuiteRequirement::Ready,
                requires_frontend: false,
            }),
            Self::CargoDevSave => Ok(SuiteDefinition {
                steps: save_steps(variant)?,
                features: &[],
                environment: &[],
                remove_environment: &[],
                requirement: SuiteRequirement::Ready,
                requires_frontend: false,
            }),
            Self::ResourceGenerator => Ok(SuiteDefinition {
                steps: resource_generator_steps(variant)?,
                features: &["resource"],
                environment: &[],
                remove_environment: &[],
                requirement: SuiteRequirement::FrontendFiles,
                requires_frontend: true,
            }),
            Self::ResourceGate => Ok(SuiteDefinition {
                steps: exact_variant(variant, "auto", RESOURCE_GATE, self)?,
                features: &["resource"],
                environment: &[],
                remove_environment: &[],
                requirement: SuiteRequirement::FrontendFiles,
                requires_frontend: true,
            }),
            Self::RustGate => Ok(SuiteDefinition {
                steps: exact_variant(variant, "default", RUST_GATE, self)?,
                features: &[],
                environment: &[("CARGO_INCREMENTAL", "0"), ("RUSTC_WRAPPER", "sccache")],
                remove_environment: &["SCCACHE_RECACHE"],
                requirement: SuiteRequirement::Executable("sccache"),
                requires_frontend: true,
            }),
            Self::RustSccache => Ok(SuiteDefinition {
                steps: rust_steps(variant, BuildProfile::Check)?,
                features: rust_features(variant)?,
                environment: &[("CARGO_INCREMENTAL", "0"), ("RUSTC_WRAPPER", "sccache")],
                remove_environment: &["SCCACHE_RECACHE"],
                requirement: SuiteRequirement::Executable("sccache"),
                requires_frontend: false,
            }),
            Self::FrontendFast => Ok(SuiteDefinition {
                steps: exact_variant(variant, "default", FRONTEND_FAST, self)?,
                features: &[],
                environment: &[("CI", "true"), ("FORCE_COLOR", "0"), ("NO_COLOR", "1")],
                remove_environment: &[],
                requirement: SuiteRequirement::Frontend,
                requires_frontend: true,
            }),
            Self::FrontendBuild => Ok(SuiteDefinition {
                steps: exact_variant(variant, "default", FRONTEND_BUILD, self)?,
                features: &[],
                environment: &[("CI", "true"), ("FORCE_COLOR", "0"), ("NO_COLOR", "1")],
                remove_environment: &[],
                requirement: SuiteRequirement::Frontend,
                requires_frontend: true,
            }),
        }
    }

    pub(crate) fn paired_definition(
        self,
        variant: &str,
        contract: Option<BaselineContract>,
        arm: PairedArm,
    ) -> Result<SuiteDefinition, String> {
        let mut definition = self.definition(variant)?;
        if self == Self::CargoDevSave
            && contract.is_some_and(BaselineContract::uses_common_toolchain)
        {
            definition.steps = match arm {
                PairedArm::Baseline => PAIRED_CARGO_DEV_SAVE_B0,
                PairedArm::Candidate => PAIRED_CARGO_DEV_SAVE_B1,
            };
        }
        if self == Self::FrontendFast {
            definition.steps = match (contract, arm) {
                (
                    Some(BaselineContract::StableReadinessB0CommonToolchainV1),
                    PairedArm::Baseline,
                ) => FRONTEND_FAST_COMMON_B0,
                (
                    Some(BaselineContract::StableReadinessB0CommonToolchainV1),
                    PairedArm::Candidate,
                ) => FRONTEND_FAST_COMMON_B1,
                (Some(BaselineContract::LegacyStableReadinessB0V1), PairedArm::Baseline) => {
                    FRONTEND_FAST_STABLE_READINESS_B0
                }
                _ => definition.steps,
            };
        }
        if self == Self::ResourceGate
            && contract.is_some_and(BaselineContract::uses_common_toolchain)
            && arm == PairedArm::Baseline
        {
            definition.steps = PAIRED_RESOURCE_GATE_B0;
        }
        Ok(definition)
    }

    pub(crate) const fn variant_help(self) -> &'static str {
        match self {
            Self::RustIncremental => "application、api、worker、migrate 或 workspace",
            Self::RustColdBuild | Self::RustSccache => "api、worker、migrate 或 workspace",
            Self::CargoDevSave => {
                "config-only、api-only、worker-only、shared-runtime、locales、migration-only、resource-manifest 或 cancellation"
            }
            Self::ResourceGenerator => "all、post 或 notice",
            Self::ResourceGate => "auto",
            Self::RustGate => "default",
            Self::FrontendFast | Self::FrontendBuild | Self::RuntimeHomepage => "default",
            Self::RuntimeApi | Self::RuntimeJobs | Self::RuntimeTenants => "10、50 或 100",
        }
    }

    pub(crate) fn incremental_source(self, variant: &str) -> Result<Option<&'static str>, String> {
        if self != Self::RustIncremental {
            return Ok(None);
        }
        let source = match variant {
            "application" => "crates/ryframe-application/src/lib.rs",
            "api" => "crates/ryframe-api/src/lib.rs",
            "worker" => "crates/ryframe/src/bin/ryframe_worker.rs",
            "migrate" => "crates/ryframe/src/bin/ryframe_migrate.rs",
            "workspace" => "crates/ryframe-kernel/src/lib.rs",
            _ => {
                return Err(
                    "rust-incremental 的 --variant 只允许 application、api、worker、migrate 或 workspace"
                        .into(),
                );
            }
        };
        Ok(Some(source))
    }

    pub(crate) const fn is_runtime(self) -> bool {
        matches!(
            self,
            Self::RuntimeHomepage | Self::RuntimeApi | Self::RuntimeJobs | Self::RuntimeTenants
        )
    }

    pub(crate) const fn uses_sccache(self) -> bool {
        matches!(self, Self::RustGate | Self::RustSccache)
    }
}
#[derive(Debug, Clone, Copy)]
enum BuildProfile {
    Build,
    Check,
}

fn rust_steps(variant: &str, profile: BuildProfile) -> Result<&'static [StepDefinition], String> {
    let steps = match (profile, variant) {
        (BuildProfile::Build, "api") => RUST_BUILD_API,
        (BuildProfile::Build, "worker") => RUST_BUILD_WORKER,
        (BuildProfile::Build, "migrate") => RUST_BUILD_MIGRATE,
        (BuildProfile::Build, "workspace") => RUST_BUILD_WORKSPACE,
        (BuildProfile::Check, "application") => RUST_CHECK_APPLICATION,
        (BuildProfile::Check, "api") => RUST_CHECK_API,
        (BuildProfile::Check, "worker") => RUST_CHECK_WORKER,
        (BuildProfile::Check, "migrate") => RUST_CHECK_MIGRATE,
        (BuildProfile::Check, "workspace") => RUST_CHECK_WORKSPACE,
        _ => return Err("Rust suite 的 --variant 只允许 api、worker、migrate 或 workspace".into()),
    };
    Ok(steps)
}

fn rust_features(variant: &str) -> Result<&'static [&'static str], String> {
    match variant {
        "application" => Ok(&["application"]),
        "api" => Ok(&["bin-api"]),
        "worker" => Ok(&["bin-worker"]),
        "migrate" => Ok(&["bin-migrate"]),
        "workspace" => Ok(&["workspace-default"]),
        _ => Err("Rust suite 的 --variant 只允许 api、worker、migrate 或 workspace".into()),
    }
}

fn resource_generator_steps(variant: &str) -> Result<&'static [StepDefinition], String> {
    match variant {
        "all" => Ok(RESOURCE_GENERATOR_ALL),
        "post" => Ok(RESOURCE_GENERATOR_POST),
        "notice" => Ok(RESOURCE_GENERATOR_NOTICE),
        _ => Err("resource-generator 的 --variant 只允许 all、post 或 notice".into()),
    }
}

fn save_steps(variant: &str) -> Result<&'static [StepDefinition], String> {
    crate::devex::save_measurement::SaveCase::parse(variant)
        .ok_or("cargo-dev-save 的 --variant 不是已登记保存场景")?;
    Ok(CARGO_DEV_SAVE)
}

pub(crate) fn step_arguments(step: &StepDefinition, variant: &str) -> Result<Vec<String>, String> {
    if step.args.contains(&"{variant}") {
        crate::devex::save_measurement::SaveCase::parse(variant)
            .ok_or("cargo-dev-save 的 --case 不是已校验保存场景")?;
    }
    Ok(step
        .args
        .iter()
        .map(|arg| arg.replace("{variant}", variant))
        .collect())
}

fn exact_variant(
    variant: &str,
    expected: &str,
    steps: &'static [StepDefinition],
    suite: DevexSuite,
) -> Result<&'static [StepDefinition], String> {
    if variant == expected {
        Ok(steps)
    } else {
        Err(format!("{} 的 --variant 只允许 {expected}", suite.as_str()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CacheState {
    Cold,
    Warm,
}

impl CacheState {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "cold" => Some(Self::Cold),
            "warm" => Some(Self::Warm),
            _ => None,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warm => "warm",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevexRunOptions {
    pub(crate) suite: DevexSuite,
    pub(crate) variant: String,
    pub(crate) cache_state: CacheState,
    pub(crate) runs: usize,
}

impl DevexRunOptions {
    pub(super) fn uses_windows_sccache_job(&self) -> bool {
        cfg!(windows)
            && self.suite == DevexSuite::RustSccache
            && self.variant == "migrate"
            && self.cache_state == CacheState::Warm
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PairedArm {
    Baseline,
    Candidate,
}

impl PairedArm {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Candidate => "candidate",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PairingMetadata {
    pub(crate) comparison_id: String,
    pub(crate) arm: PairedArm,
    #[serde(default)]
    pub(crate) baseline_contract: Option<BaselineContract>,
    #[serde(default)]
    pub(crate) baseline_provenance: Option<BaselineProvenance>,
    #[serde(default)]
    pub(crate) workload_contract: Option<PairedWorkloadContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) save_config: Option<SaveConfigBinding>,
}

impl PairingMetadata {
    pub(in crate::devex) fn targeted_pair(&self) -> Option<&super::targeted_source::TargetedPair> {
        self.baseline_provenance.as_ref()?.targeted_pair.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveConfigDirs {
    pub(super) baseline: PathBuf,
    pub(super) candidate: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveConfigBinding {
    pub(super) directory: PathBuf,
    pub(super) files: BTreeMap<String, SaveConfigFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveConfigFile {
    pub(super) bytes: usize,
    pub(super) sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevexPairedOptions {
    pub(crate) check_comparability: bool,
    pub(crate) run: DevexRunOptions,
    pub(crate) baseline_backend: PathBuf,
    pub(crate) candidate_backend: PathBuf,
    pub(crate) baseline_frontend: Option<PathBuf>,
    pub(crate) candidate_frontend: Option<PathBuf>,
    pub(crate) save_config_dirs: Option<Box<SaveConfigDirs>>,
    pub(crate) baseline_contract: Option<BaselineContract>,
    pub(crate) targeted_source: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DevexCommand {
    Prepare { request: PathBuf },
    Run(DevexRunOptions, Option<PathBuf>),
    Paired(DevexPairedOptions),
    Summarize { run: String },
    Compare { baseline: String, candidate: String },
    Cgroup(DevexCgroupOptions),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DevexCgroupOperation {
    Run,
    Cleanup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevexCgroupOptions {
    pub(crate) operation: DevexCgroupOperation,
    pub(crate) output: PathBuf,
    pub(crate) plan: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkingDirectory {
    Backend,
    Frontend,
    RunnerFrontend,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StepDefinition {
    pub(crate) working_directory: WorkingDirectory,
    pub(crate) program: &'static str,
    pub(crate) args: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SuiteRequirement {
    Ready,
    Frontend,
    FrontendFiles,
    Executable(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SuiteDefinition {
    pub(crate) steps: &'static [StepDefinition],
    pub(crate) features: &'static [&'static str],
    pub(crate) environment: &'static [(&'static str, &'static str)],
    pub(crate) remove_environment: &'static [&'static str],
    pub(crate) requirement: SuiteRequirement,
    pub(crate) requires_frontend: bool,
}
