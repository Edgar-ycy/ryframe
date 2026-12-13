//! 正式候选 ARM 在原 STOP 与唯一导出上绑定同源功能目标或独立测量目标。
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{
    arm_target::IndependentB1Review, common, document, native, require_disjoint_paths, value_path,
};
use crate::{
    Result,
    cli::FixtureArmMode,
    recovery::{
        clone::native::{
            cache::binding::source::relationship,
            export::{candidate_direct, frozen::HeldPayloads},
            lifecycle::lock::owner_observation,
            target_verify::guard::Inputs,
        },
        inputs::target::{validate_b1_measurement, validate_candidate_recovery},
    },
};

pub(in super::super) const FUNCTIONAL_KIND: &str = "ryframe-candidate-direct-recovery-arm-input";
pub(in super::super) const MEASUREMENT_KIND: &str =
    "ryframe-candidate-direct-measurement-arm-input";
const RELATIONSHIP_KIND: &str = "ryframe-candidate-direct-relationship";
const FIELDS: &[&str] = &[
    "format_version",
    "kind",
    "id",
    "direct_relationship",
    "source_export",
    "initialized",
    "target_registration",
    "target_initialized_files",
    "target_environment",
    "copy_directory",
    "build_bridges",
    "independent_b1_review",
    "independent_b1_collision_projection",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Mode {
    Functional,
    Measurement,
}

impl Mode {
    pub(in super::super) fn from_options(mode: FixtureArmMode) -> Result<Self> {
        match mode {
            FixtureArmMode::CandidateRecovery => Ok(Self::Functional),
            FixtureArmMode::B1Measurement => Ok(Self::Measurement),
            FixtureArmMode::Historical => Err("直建候选 ARM 必须显式选择功能恢复或独立测量".into()),
        }
    }

    pub(super) fn from_request(request: &Value) -> Option<Self> {
        match request["kind"].as_str() {
            Some(FUNCTIONAL_KIND) => Some(Self::Functional),
            Some(MEASUREMENT_KIND) => Some(Self::Measurement),
            _ => None,
        }
    }

    pub(in super::super) fn kind(self) -> &'static str {
        match self {
            Self::Functional => FUNCTIONAL_KIND,
            Self::Measurement => MEASUREMENT_KIND,
        }
    }
}

pub(in super::super) fn recognizes(backend: &Path, descriptor: &Value) -> Result<bool> {
    let relationship = common::read_bound(backend, descriptor, "ARM 审阅关系")?;
    Ok(relationship["kind"] == RELATIONSHIP_KIND)
}

pub(super) fn validate_request(value: &Value) -> Result<()> {
    native::exact(value, FIELDS, "直建候选 ARM 请求")?;
    Ok(())
}

pub(in super::super) struct Source {
    pub(in super::super) identity: Value,
    pub(in super::super) state: Value,
    pub(in super::super) request: Value,
    relation: Value,
    run: PathBuf,
    directory: Value,
    inputs: Inputs,
    binding: Value,
}

impl Source {
    pub(in super::super) fn read(
        backend: &Path,
        binding: &Value,
        result: &Value,
        held: Option<&HeldPayloads>,
    ) -> Result<Self> {
        let result_path = common::bound_file(backend, result, "直建 ARM 原导出发布")?;
        let run = result_path
            .parent()
            .and_then(Path::parent)
            .ok_or("直建 ARM 导出缺少固定账本")?;
        let run = common::local_directory(backend, run, "直建 ARM 固定导出账本")?;
        let (device, inode) = common::device_inode_for(&run, &fs::symlink_metadata(&run)?)?;
        let directory = json!({"path":run,"device":device,"inode":inode});
        let state = common::binding(&run.join("state.json"))?;
        let published = candidate_direct::read_published_with_payloads(backend, result, held)?;
        let relation = relationship::direct_bound(backend, binding, &published)?;
        if relation["kind"] != RELATIONSHIP_KIND || relation["source_export"] != published.identity
        {
            return Err("直建 ARM 关系与原候选唯一导出不同".into());
        }
        let mut paths = vec![result_path];
        for descriptor in [
            binding,
            &state,
            &published.identity["source_generation"],
            &published.identity["source_request"],
            &published.identity["export"],
        ] {
            paths.push(common::bound_file(backend, descriptor, "直建 ARM 原件")?);
        }
        let source = Self {
            identity: published.identity,
            state,
            request: published.request,
            relation,
            run,
            directory,
            inputs: Inputs::open(paths)?,
            binding: binding.clone(),
        };
        source.check(backend)?;
        Ok(source)
    }

    pub(in super::super) fn check(&self, backend: &Path) -> Result<()> {
        self.inputs.check()?;
        for descriptor in [
            &self.binding,
            &self.state,
            &self.identity["result"],
            &self.identity["source_request"],
            &self.identity["source_generation"],
            &self.identity["export"],
        ] {
            common::bound_file(backend, descriptor, "直建 ARM 原件")?;
        }
        if common::directory_identity(backend, &self.directory)? != self.run
            || owner_observation(&self.run)?.is_some()
        {
            return Err("直建 ARM 原导出账本目录变化或仍由控制器持有".into());
        }
        Ok(())
    }

    pub(in super::super) fn bridges(&self) -> &Value {
        &self.relation["build_bridges"]
    }

    pub(super) fn run(&self) -> &Path {
        &self.run
    }

    pub(super) fn verify_request(&self, request: &Value) -> Result<()> {
        verify_binding(request, &self.identity, self.bridges())
    }

    pub(in super::super) fn verify_target(
        &self,
        backend: &Path,
        target: &Value,
        registration: &Value,
        environment: &Value,
        mode: Mode,
    ) -> Result<IndependentB1Review> {
        let (_, request) = document::bound_file(backend, registration, "直建 ARM 原目标请求")?;
        if request.value != *target || target["side"] != "candidate" {
            return Err("直建 ARM 目标须来自原登记的 candidate 请求".into());
        }
        let review = &request.value["review"];
        let collision_projection = match mode {
            Mode::Functional => {
                if target["candidate_relationship"] != self.binding
                    || *review != self.relation["review"]
                {
                    return Err("直建 ARM 功能目标与原 seed/候选审阅关系不同".into());
                }
                let configured =
                    relationship::direct_candidate_environment(backend, &self.relation)?;
                let request = validate_candidate_recovery(backend, request, None)?;
                configured.check_request(&request.document.value, environment)?;
                self.relation["collision_projection"]["candidate"].clone()
            }
            Mode::Measurement => {
                let request = validate_b1_measurement(backend, request, None)?;
                let reviewed =
                    crate::recovery::clone::native::target_verify::input::request_review::read(
                        backend,
                        &request.document.value["review"],
                    )?;
                relationship::require_direct_measurement_disjoint(
                    backend,
                    &self.relation,
                    &reviewed,
                )?
            }
        };
        Ok(IndependentB1Review {
            binding: target["review"].clone(),
            collision_projection,
        })
    }

    pub(in super::super) fn protect_output(
        &self,
        output: &Path,
        review: &IndependentB1Review,
        mode: Mode,
    ) -> Result<()> {
        require_disjoint_paths(
            output,
            self.run.parent().ok_or("直建 ARM 缺少原 seed 目录")?,
        )?;
        let projection = &self.relation["collision_projection"];
        for role in ["seed", "candidate"] {
            protect_paths(
                output,
                &projection[role],
                (mode == Mode::Functional).then_some("direct-seed.future"),
            )?;
        }
        if mode == Mode::Measurement {
            protect_paths(
                output,
                &review.collision_projection,
                Some("measurement.future"),
            )?;
        }
        Ok(())
    }
}

fn protect_paths(output: &Path, projection: &Value, allowed: Option<&str>) -> Result<()> {
    for item in native::array(&projection["paths"], "直建 ARM 受保护路径")? {
        if !allowed.is_some_and(|allowed| item["owner"] == allowed) {
            require_disjoint_paths(output, value_path(&item["identity"])?)?;
        }
    }
    Ok(())
}

fn verify_binding(request: &Value, identity: &Value, bridges: &Value) -> Result<()> {
    if request["source_export"] != *identity || request["build_bridges"] != *bridges {
        return Err("直建 ARM 请求与原 STOP、唯一导出或构建桥接不同".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_arm_binds_exact_stop_and_export_without_historical_fields() {
        let export = json!({"result":{"path":"anchor/results/0001.json","bytes":7,"sha256":"same"},
            "source_generation":{"path":"stop/results/0001.json"},"source_request":{"path":"export/request.json"},
            "identity_sha256":"same"});
        let bridges = json!([]);
        let request = json!({"format_version":1,"kind":Mode::Functional.kind(),"id":"arm-candidate",
            "direct_relationship":{},"source_export":export,"initialized":{},"target_registration":{},
            "target_initialized_files":{},"target_environment":{},"copy_directory":"/copy",
            "build_bridges":bridges,"independent_b1_review":{},"independent_b1_collision_projection":{}});
        validate_request(&request).unwrap();
        verify_binding(&request, &export, &bridges).unwrap();
        for field in ["source_rebind", "review_successor", "source_registration"] {
            let mut historical = request.clone();
            historical[field] = json!({});
            assert!(validate_request(&historical).is_err());
        }
        let mut substituted = request;
        substituted["source_export"]["result"]["path"] = json!("other/results/0001.json");
        assert!(verify_binding(&substituted, &export, &bridges).is_err());
        substituted["source_export"]["result"]["path"] = export["result"]["path"].clone();
        substituted["source_export"]["source_generation"]["path"] = json!("other-stop.json");
        assert!(verify_binding(&substituted, &export, &bridges).is_err());
    }

    #[test]
    fn only_the_selected_review_future_root_allows_an_arm_output() {
        let root = std::env::current_dir().unwrap();
        let future = root.join("scheduled-target");
        let service = future.join("redis");
        let paths = json!({"paths":[
            {"owner":"measurement.future","identity":future},
            {"owner":"measurement.redis","identity":service},
        ]});
        protect_paths(&future.join("arm"), &paths, Some("measurement.future")).unwrap();
        assert!(protect_paths(&service.join("arm"), &paths, Some("measurement.future")).is_err());
        assert!(protect_paths(&future.join("arm"), &paths, None).is_err());
    }
}
