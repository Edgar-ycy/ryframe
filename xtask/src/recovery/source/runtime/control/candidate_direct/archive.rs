//! STOP 只登记并核对同一候选角色的原生停止操作和完整退出证据。
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{Selection, ledger};
use crate::{
    Result,
    recovery::{
        clone::native::{
            json as document,
            lifecycle::{identity, lock::ProcessGuard},
            resources::common,
            target_verify::authority::require_closed,
        },
        fixture_control::services::lifecycle::readonly::NativeRuntime,
        full_stack::worker::{controller, role::Role},
    },
};

pub(super) fn stop(
    selection: &Selection<'_>,
    execution: &Path,
    role: Role,
    guard: &ProcessGuard,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let frame = RoleFrame::read(selection, execution, role)?;
    checkpoint()?;
    let result = controller::stop_bound_recorded(
        role,
        execution,
        &selection.runtime,
        60.0,
        &selection.intent["private_environment"],
        controller::StopTarget {
            generation: frame.generation()?,
            held_guard: Some(guard),
            record: &|id| {
                checkpoint()?;
                frame.record(id)?;
                checkpoint()
            },
            publish: &|| {
                let proof = frame.verify_native(guard, checkpoint, None)?;
                document::write_new(&frame.receipt(), &proof)?;
                checkpoint()
            },
        },
    )?;
    if result["state"] != "stopped" || result["outcome"] != "succeeded" {
        return Err("候选停止未取得原生角色成功终态，保留现场".into());
    }
    frame.verify_saved(guard, checkpoint, None)?;
    Ok(())
}

pub(super) fn worker_proof(
    selection: &Selection<'_>,
    execution: &Path,
    guard: &ProcessGuard,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    RoleFrame::read(selection, execution, Role::Worker)?.verify_native(guard, checkpoint, None)
}

pub(super) fn adopt_worker(
    selection: &Selection<'_>,
    execution: &Path,
    guard: &ProcessGuard,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let frame = RoleFrame::read(selection, execution, Role::Worker)?;
    let proof = frame.verify_native(guard, checkpoint, None)?;
    document::write_new(&frame.receipt(), &proof)?;
    frame.verify_saved(guard, checkpoint, None)?;
    Ok(())
}

pub(super) fn verify_pair(
    selection: &Selection<'_>,
    execution: &Path,
    guards: &[ProcessGuard; 2],
    checkpoint: &dyn Fn() -> Result<()>,
    sealed_roles: Option<&Value>,
    held: Option<&crate::recovery::fixture_control::artifact::runtime::HeldRuntime>,
) -> Result<Value> {
    let verify = || {
        let mut proofs = Map::new();
        for (role, guard) in [Role::Api, Role::Worker].into_iter().zip(guards) {
            let mut frame = RoleFrame::read(selection, execution, role)?;
            frame.runtime = held;
            let proof = frame.verify_saved(
                guard,
                checkpoint,
                sealed_roles.map(|roles| &roles[role.name()]),
            )?;
            proofs.insert(role.name().to_owned(), proof);
        }
        Ok(Value::Object(proofs))
    };
    match held {
        Some(runtime) => runtime.verify_archive(verify),
        None => verify(),
    }
}

pub(super) fn check_closed(
    selection: &Selection<'_>,
    execution: &Path,
    roles: &Value,
    source: &Value,
    sealed: bool,
) -> Result<()> {
    let backend = selection.backend;
    let runtime = common::read_bound(
        backend,
        &selection.intent["admission"]["runtime"],
        "候选原两角色运行",
    )?;
    for (role, endpoint) in [
        (Role::Api, &source["api_url"]),
        (Role::Worker, &runtime["worker_ready_url"]),
    ] {
        let frame = RoleFrame::read(selection, execution, role)?;
        let value = common::read_bound(backend, &roles[role.name()], "候选原退出归档")?;
        let completion = if sealed && cfg!(windows) {
            frame.check_completion(&value["completion"])?;
            value["completion"].clone()
        } else {
            NativeRuntime::new(execution).complete_registered_tree(&frame.tree)?
        };
        if value["start_tree"] != frame.original["tree"] || completion != value["completion"] {
            return Err("候选角色实际完整退出证据与已封存 STOP 不同".into());
        }
        require_closed(document::text(endpoint, "候选角色端口")?)?;
    }
    Ok(())
}

struct RoleFrame<'a> {
    selection: &'a Selection<'a>,
    execution: &'a Path,
    role: Role,
    original: &'a Value,
    tree: Value,
    runtime: Option<&'a crate::recovery::fixture_control::artifact::runtime::HeldRuntime>,
}

impl<'a> RoleFrame<'a> {
    fn read(selection: &'a Selection<'a>, execution: &'a Path, role: Role) -> Result<Self> {
        let original = &selection.intent["admission"]["roles"][role.name()];
        let tree = common::read_bound(execution, &original["tree"], "原候选角色树")?;
        let process = common::read_bound(execution, &original["process"], "原候选角色进程")?;
        if tree["runtime_directory"] != json!(selection.runtime)
            || tree["role"] != role.name()
            || tree["scope_id"] != selection.intent["admission"]["scope_id"]
            || tree["process"] != process["identity"]
        {
            return Err("候选停止的原角色、目录或内核身份不同".into());
        }
        Ok(Self {
            selection,
            execution,
            role,
            original,
            tree,
            runtime: None,
        })
    }

    fn generation(&self) -> Result<controller::StopGeneration<'_>> {
        Ok(controller::StopGeneration {
            start_id: document::text(&self.tree["operation_id"], "候选原角色启动操作")?,
            identity: &self.tree["process"],
        })
    }

    fn intent_path(&self) -> PathBuf {
        if self.role == Role::Worker && self.selection.previous.is_some() {
            return self
                .selection
                .generation
                .join("candidate-closeout/worker-stop-intent.json");
        }
        self.selection
            .closeout
            .join(format!("{}-stop-intent.json", self.role.name()))
    }

    fn receipt(&self) -> PathBuf {
        self.selection
            .closeout
            .join(format!("{}-stop.json", self.role.name()))
    }

    fn intent(&self, id: &str, controller: &Value) -> Value {
        json!({"format_version":1,"kind":"restore-candidate-direct-role-stop-intent",
            "source_runtime":self.selection.descriptor,"candidate_admission":self.selection.authority,
            "role":self.role.name(),"controller":controller,"stop_operation":id,
            "start_operation":self.tree["operation_id"],"tree":self.original["tree"],
            "process":self.original["process"]})
    }

    fn record(&self, id: &str) -> Result<()> {
        let executor = identity::current()?;
        if executor != ledger::recorded_controller(self.selection)? {
            return Err("候选角色 STOP 不是该代账本的原执行者".into());
        }
        document::write_new(&self.intent_path(), &self.intent(id, &executor))
    }

    fn check_completion(&self, binding: &Value) -> Result<()> {
        let id = self.generation()?.start_id;
        let file = self
            .selection
            .runtime
            .join(format!("{}-members-{id}-stopped.json", self.role.name()));
        if id.len() != 32
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || binding["path"] != json!(file)
            || binding["bytes"]
                .as_u64()
                .is_none_or(|n| n > 4 * 1024 * 1024)
        {
            return Err("已封口的成员退出路径或长度无效".into());
        }
        let proof = common::read_bound(self.execution, binding, "原成员退出证明")?;
        crate::recovery::fixture_control::services::lifecycle::readonly::check_restore_completion(
            &self.tree, &proof,
        )?;
        let tool = crate::recovery::fixture_control::portable_path(&std::env::current_exe()?);
        crate::recovery::clone::native::seed::source_registration::quiet::require_stopped(
            self.execution,
            &self.tree["monitor"],
            &tool,
        )
    }

    fn verify_native(
        &self,
        guard: &ProcessGuard,
        checkpoint: &dyn Fn() -> Result<()>,
        sealed: Option<&Value>,
    ) -> Result<Value> {
        let selection = self.selection;
        let path = self.intent_path();
        let intent_binding = common::binding(&path)?;
        let intent = common::read_bound(selection.backend, &intent_binding, "候选原生 STOP 意图")?;
        let id = document::text(&intent["stop_operation"], "候选原生 STOP 操作")?;
        let previous = selection
            .previous
            .as_ref()
            .filter(|_| self.role == Role::Worker);
        let controller = match previous {
            Some(old) => old["controller"].clone(),
            None => ledger::recorded_controller(selection)?,
        };
        if intent != self.intent(id, &controller) {
            return Err("候选原生 STOP 意图与固定角色绑定不同".into());
        }
        let archived = controller::archived_stop_checked(
            self.role,
            self.execution,
            &selection.runtime,
            &selection.intent["private_environment"],
            &controller::ArchivedStop {
                executor: &intent["controller"],
                id,
                generation: self.generation()?,
                held_guard: Some(guard),
            },
            sealed.map(|completion| controller::SealedStop {
                completion,
                runtime: self.runtime,
            }),
            checkpoint,
        )?
        .ok_or("候选 STOP 缺少该预留操作的原生归档")?;
        let directory = selection.runtime.join(self.role.archive()).join(id);
        let result = common::binding(&directory.join("result.json"))?;
        if common::read_bound(self.execution, &result, "候选原角色停止结果")? != archived
            || common::binding(&path)? != intent_binding
        {
            return Err("候选原 STOP 操作退出或意图绑定在后验时变化".into());
        }
        let completion = if let Some(binding) = sealed.filter(|_| cfg!(windows)) {
            self.check_completion(binding)?;
            binding.clone()
        } else {
            NativeRuntime::new(self.execution).complete_registered_tree(&self.tree)?
        };
        checkpoint()?;
        let mut proof = json!({"format_version":1,"kind":"restore-candidate-direct-role-stopped",
            "role":self.role.name(),"intent":intent_binding,"start_tree":self.original["tree"],
            "native_owner":common::binding(&directory.join("owner.json"))?,
            "native_request":common::binding(&directory.join("request.json"))?,
            "native_result":result,"completion":completion});
        if let Some(old) = previous {
            proof["failed_stop"] = old.clone();
        }
        Ok(proof)
    }

    fn verify_saved(
        &self,
        guard: &ProcessGuard,
        checkpoint: &dyn Fn() -> Result<()>,
        sealed: Option<&Value>,
    ) -> Result<Value> {
        let path = self.receipt();
        let binding = common::binding(&path)?;
        if sealed.is_some_and(|original| original != &binding) {
            return Err("角色归档与原 STOP 封口绑定不同".into());
        }
        let saved = common::read_bound(self.selection.backend, &binding, "候选已封存角色停止结果")?;
        if saved != self.verify_native(guard, checkpoint, sealed.map(|_| &saved["completion"]))?
            || common::binding(&path)? != binding
        {
            return Err("候选已封存角色停止结果与原生完整退出不同".into());
        }
        Ok(binding)
    }
}
