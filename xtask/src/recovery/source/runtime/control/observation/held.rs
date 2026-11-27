//! Windows 来源观察持续持有已验证构建，运行角色和物理资源仍逐次观察。
use super::Observation;
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::transport::Transport, json as document, resources::common,
            target_verify::guard::Inputs,
        },
        fixture_control::artifact,
        source::evidence::running::{
            builds::held::HeldBuilds,
            roles,
            start_failure::{self, HeldStep, InnerStep, ObservedRole, RoleStep},
        },
    },
};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Before,
    Running,
    AfterPrelaunch,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::Running => "running",
            Self::AfterPrelaunch => "after",
        }
    }

    fn requires_quiet(self) -> bool {
        self != Self::Running
    }

    fn check<T>(self, step: HeldStep, result: Result<T>) -> Result<T> {
        if self == Self::Running {
            InnerStep::Held { step }.check(result)
        } else {
            result
        }
    }
}

pub(super) fn capture<T: Transport + Sync>(
    observation: &Observation<'_, '_, T>,
    phase: Phase,
) -> Result<(Value, Value)> {
    let expected = phase.check(HeldStep::EntryFull, observation.full_checkpoint())?;
    let opened = (|| {
        if phase.requires_quiet() {
            observation.predecessor_quiet()?;
        }
        HeldObservation::open(observation, phase, &expected)
    })();
    let held = match opened {
        Ok(held) => held,
        Err(error) => return combine(phase, Err(error), finish_boundary(observation, phase)),
    };
    let checkpoint = || held.checkpoint(observation);
    let result = checkpoint().and_then(|()| {
        phase.check(
            HeldStep::CaptureImage,
            observation.capture_with(phase.name(), &checkpoint),
        )
    });
    let result = combine(phase, result, checkpoint());
    let result = combine(
        phase,
        result,
        phase.check(HeldStep::FinishInputs, held.inputs.check()),
    );
    let result = combine(
        phase,
        result,
        phase.check(
            HeldStep::FinishBuilds,
            held.builds.finish(
                observation.frame.backend,
                &observation.prepared.facts["request"],
            ),
        ),
    );
    let result = combine(phase, result, finish_boundary(observation, phase));
    combine(phase, result, checkpoint())
}

fn finish_boundary<T: Transport + Sync>(
    observation: &Observation<'_, '_, T>,
    phase: Phase,
) -> Result<()> {
    let quiet = if phase.requires_quiet() {
        observation.predecessor_quiet()
    } else {
        Ok(())
    };
    combine(
        phase,
        quiet,
        phase.check(
            HeldStep::FinishFull,
            observation.full_checkpoint().map(drop),
        ),
    )
}

struct HeldObservation {
    builds: HeldBuilds,
    inputs: Inputs,
    runtime: PathBuf,
    roles: RoleCheck,
    phase: Phase,
}

impl HeldObservation {
    fn open<T: Transport + Sync>(
        observation: &Observation<'_, '_, T>,
        phase: Phase,
        expected: &Value,
    ) -> Result<Self> {
        let output = phase.check(HeldStep::StaticPaths, observation.output())?;
        let runtime = output.join("runtime");
        let (inputs, roles) =
            phase.check(HeldStep::RoleInputs, role_inputs(output, &runtime, phase))?;
        let builds = phase.check(
            HeldStep::BuildWindow,
            HeldBuilds::open(
                observation.frame.backend,
                &observation.prepared.facts["request"],
                expected,
            ),
        )?;
        phase.check(HeldStep::InputBytes, inputs.check())?;
        Ok(Self {
            builds,
            inputs,
            runtime,
            roles,
            phase,
        })
    }

    fn checkpoint<T: Transport + Sync>(&self, observation: &Observation<'_, '_, T>) -> Result<()> {
        let phase = self.phase;
        phase.check(HeldStep::InputIdentity, self.inputs.check_identities())?;
        phase.check(
            HeldStep::StaticPaths,
            observation
                .output()
                .and_then(|output| self.check_paths(output)),
        )?;
        phase.check(
            HeldStep::RuntimeStorage,
            observation.checkpoint_with(
                || phase.check(HeldStep::Frame, observation.frame.checkpoint()),
                |backend, request| {
                    phase.check(
                        HeldStep::BuildCheckpoint,
                        self.builds.checkpoint(backend, request),
                    )
                },
                |execution, runtime| {
                    phase.check(
                        HeldStep::RuntimeConfiguration,
                        artifact::runtime::verify_configuration(execution, runtime)
                            .map(|binding| binding.receipt),
                    )
                },
            ),
        )?;
        let facts = &observation.prepared.facts;
        phase.check(
            HeldStep::RoleObservation,
            self.roles.check(
                observation.frame.backend,
                &self.runtime,
                &facts["selected"],
                &observation.contract,
            ),
        )?;
        phase.check(
            HeldStep::StaticPaths,
            observation
                .output()
                .and_then(|output| self.check_paths(output)),
        )?;
        phase.check(HeldStep::InputIdentity, self.inputs.check_identities())
    }

    fn check_paths(&self, output: &Path) -> Result<()> {
        if self.phase == Phase::AfterPrelaunch {
            require_prelaunch_output(output)?;
        }
        require_generation_runtime(&self.runtime)
    }
}

fn role_inputs(output: &Path, runtime: &Path, phase: Phase) -> Result<(Inputs, RoleCheck)> {
    let [binaries, contract] = [runtime.join("binaries.json"), runtime.join("runtime.json")];
    if phase == Phase::AfterPrelaunch {
        require_prelaunch_output(output)?;
        return Ok((Inputs::open([binaries, contract])?, RoleCheck::Closed));
    }
    let request = output.join("request.json");
    let intent = output.join("intent.json");
    let inputs = Inputs::open([request.clone(), intent.clone(), binaries, contract])?;
    let value = document::read(&intent)?;
    document::exact(
        &value,
        &[
            "format_version",
            "kind",
            "request",
            "runtime_directory",
            "operations",
        ],
        "源启动固定意图",
    )?;
    if value["format_version"] != 1
        || value["kind"] != "seed-source-runtime-intent"
        || value["request"] != common::binding(&request)?
        || value["runtime_directory"] != json!(runtime)
    {
        return Err("持有源启动意图与本次请求、代次或运行目录不同".into());
    }
    roles::directory(runtime, &value["operations"])?;
    let roles = if phase == Phase::Running {
        RoleCheck::running(runtime, value)?
    } else {
        RoleCheck::Closed
    };
    Ok((inputs, roles))
}

fn require_prelaunch_output(output: &Path) -> Result<()> {
    require_absent(
        output,
        &["request.json", "intent.json"],
        "未启动恢复观察目录出现启动请求或意图",
    )
}

fn require_generation_runtime(runtime: &Path) -> Result<()> {
    require_absent(
        runtime,
        &["source-pair.json", "runtime-evidence.json"],
        "源代次运行目录出现意外的全栈构建来源证据",
    )
}

fn require_absent(directory: &Path, names: &[&str], message: &str) -> Result<()> {
    for name in names {
        match std::fs::symlink_metadata(directory.join(name)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(message.to_owned().into()),
        }
    }
    Ok(())
}

enum RoleCheck {
    Closed,
    Running { intent: Value, evidence: Value },
}

impl RoleCheck {
    fn running(runtime: &Path, intent: Value) -> Result<Self> {
        let mut evidence = Map::new();
        for role in ObservedRole::ALL {
            let name = role.name();
            let binding = InnerStep::Role {
                role,
                step: RoleStep::Evidence,
            };
            evidence.insert(
                name.into(),
                json!({
                    "process":binding.check(common::binding(&runtime.join(format!("{name}.json"))))?,
                    "tree":binding.check(common::binding(&runtime.join(format!("{name}-tree.json"))))?,
                    "ready":true,
                }),
            );
        }
        Ok(Self::Running {
            intent,
            evidence: json!({"roles":evidence}),
        })
    }

    fn check(
        &self,
        backend: &Path,
        runtime: &Path,
        selected: &Value,
        contract: &Value,
    ) -> Result<()> {
        match self {
            Self::Closed => common::require_closed_runtime_ports(
                document::text(&selected["api_url"], "源 API")?,
                document::text(&contract["worker_ready_url"], "源 Worker ready")?,
            ),
            Self::Running { intent, evidence } => {
                roles::observe_held(runtime, evidence, intent, selected, contract)?;
                for role in ObservedRole::ALL {
                    for field in ["process", "tree"] {
                        InnerStep::Role {
                            role,
                            step: RoleStep::BoundFiles,
                        }
                        .check(common::bound_file(
                            backend,
                            &evidence["roles"][role.name()][field],
                            "持有源启动的原角色收据",
                        ))?;
                    }
                }
                Ok(())
            }
        }
    }
}

fn combine<T>(phase: Phase, result: Result<T>, checked: Result<()>) -> Result<T> {
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) if phase == Phase::Running => {
            Err(start_failure::join_held(error, check))
        }
        (Err(error), Err(check)) => {
            Err(format!("{error}。源代次观察收口复核同时失败：{check}").into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, net::TcpListener};

    #[test]
    fn held_start_checks_both_ports_again_after_ownership_changes() {
        let api = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let worker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let selected = json!({"api_url":format!("http://{}", api.local_addr().unwrap())});
        let contract =
            json!({"worker_ready_url":format!("http://{}/readyz", worker.local_addr().unwrap())});
        let before = RoleCheck::Closed;
        let path = Path::new(".");
        let check = || before.check(path, path, &selected, &contract);
        assert!(check().is_err());
        let api_addr = api.local_addr().unwrap();
        drop(api);
        assert!(check().is_err());
        drop(worker);
        check().unwrap();
        let successor = TcpListener::bind(api_addr).unwrap();
        assert!(check().is_err());
        drop(successor);
        check().unwrap();
    }

    #[test]
    fn held_start_rejects_new_full_stack_source_evidence() {
        let local = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        let runtime = tempfile::tempdir_in(local).unwrap();
        require_generation_runtime(runtime.path()).unwrap();
        for name in ["source-pair.json", "runtime-evidence.json"] {
            let path = runtime.path().join(name);
            fs::write(&path, b"{}").unwrap();
            assert!(require_generation_runtime(runtime.path()).is_err());
            fs::remove_file(path).unwrap();
        }
        require_generation_runtime(runtime.path()).unwrap();
    }

    #[test]
    fn held_prelaunch_after_requires_absent_start_records() {
        let local = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        let output = tempfile::tempdir_in(local).unwrap();
        let runtime = output.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        for name in ["binaries.json", "runtime.json"] {
            fs::write(runtime.join(name), b"{}").unwrap();
        }
        let (inputs, roles) = role_inputs(output.path(), &runtime, Phase::AfterPrelaunch).unwrap();
        assert!(matches!(roles, RoleCheck::Closed));
        inputs.check().unwrap();
        for name in ["request.json", "intent.json"] {
            let unexpected = output.path().join(name);
            fs::write(&unexpected, b"{}").unwrap();
            assert!(role_inputs(output.path(), &runtime, Phase::AfterPrelaunch).is_err());
            fs::remove_file(unexpected).unwrap();
        }
        require_prelaunch_output(output.path()).unwrap();
    }
}
