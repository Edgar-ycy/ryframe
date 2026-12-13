//! 直建候选只消费同一代封口运行收据，持原夹具与两角色互斥完成唯一 STOP。
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::{
            bridge::scope::Scope,
            export::{
                input::Context,
                transport::{SystemTransport, Transport},
            },
            json as document,
            lifecycle::lock::{ProcessGuard, RunLock},
            resources::common,
            s3::app_configuration,
            target_verify::guard::Inputs,
        },
        full_stack::worker::role::Role,
        source::evidence::{
            VerifiedCandidateRuntime, candidate_direct as admission, candidate_verified_runtime,
            environment,
            generation_request::configuration,
            images,
            resources::{Generation, Resources},
            session::OBJECT_BYTES,
        },
    },
    utc_timestamp::{now_rfc3339, rfc3339_order_key},
};

#[path = "candidate_direct/archive.rs"]
mod archive;
#[path = "candidate_direct/continuation.rs"]
mod continuation;
#[path = "candidate_direct/ledger.rs"]
mod ledger;
#[path = "candidate_direct/stopped.rs"]
mod stopped;

pub(in crate::recovery) use stopped::{StoppedCandidate, verify_frozen_stop, with_stopped};

const ROLE_GUARDS: [&str; 2] = ["api-control.guard", "worker-control.guard"];

pub(in crate::recovery) fn run(backend: &Path, descriptor: &Value, write: bool) -> Result<Value> {
    let selection = Selection::read(backend, descriptor)?;
    if !write {
        return ledger::status(&selection);
    }
    run_selected(selection)
}

pub(in crate::recovery) fn resume(backend: &Path, descriptor: &Value) -> Result<Value> {
    let mut selection = Selection::read(backend, descriptor)?;
    selection.select_continuation()?;
    run_selected(selection)
}

fn run_selected(selection: Selection<'_>) -> Result<Value> {
    ledger::require_new(&selection.closeout)?;
    let locks = Locks::acquire(&selection)?;
    let mut ledger = None;
    let result = stop(&selection, &locks, &SystemTransport, &mut ledger);
    let checked = selection
        .check()
        .and_then(|()| locks.check(&selection))
        .and_then(|()| {
            ledger
                .as_ref()
                .map_or(Ok(()), ledger::Ledger::check_terminal)
        })
        .and_then(|()| locks.fixture_owner.release());
    let released = checked.and_then(|()| ledger.as_ref().map_or(Ok(()), ledger::Ledger::release));
    let result = finish(result, released)?;
    let binding = common::binding(&selection.closeout.join("results/0001.json"))?;
    if common::read_bound(selection.backend, &binding, "候选刚发布 STOP 结果")? != result {
        return Err("候选 STOP 结果在释放控制锁后变化".into());
    }
    ledger::read_passed(&selection, &binding)?;
    Ok(json!({"status":"candidate_direct_source_stopped","result":binding}))
}

fn stop<T: Transport + Sync>(
    selection: &Selection<'_>,
    locks: &Locks,
    transport: &T,
    ledger: &mut Option<ledger::Ledger>,
) -> Result<Value> {
    let frame = Frame::open(selection, locks, transport)?;
    frame.check()?;
    if selection.previous.is_none() {
        frame.verified.admission.observe_role(Role::Worker)?;
    }
    frame.verified.admission.observe_role(Role::Api)?;
    if selection.previous.is_some() {
        continuation::preflight(&frame)?;
    }
    *ledger = Some(ledger::Ledger::start(selection)?);
    let ledger = ledger.as_ref().ok_or("候选 STOP 缺少已创建账本")?;
    let result = execute(&frame, ledger);
    match frame.check() {
        Ok(()) => ledger.finish(selection, result),
        Err(check) => finish(result, Err(check)),
    }
}

fn execute<T: Transport + Sync>(frame: &Frame<'_, T>, ledger: &ledger::Ledger) -> Result<Value> {
    let selection = frame.selection;
    let execution = &frame.verified.admission.runtime.execution;
    let checkpoint = || {
        frame.check()?;
        ledger.check_active(selection)
    };
    let (before, before_image) =
        frame.capture(&selection.closeout.join("stop-before"), &checkpoint)?;
    require_same_image(&frame.verified.after, &before_image)?;
    frame.verified.admission.observe_role(Role::Api)?;
    if selection.previous.is_some() {
        archive::adopt_worker(
            selection,
            execution,
            frame.locks.role(Role::Worker)?,
            &checkpoint,
        )?;
    } else {
        frame.verified.admission.observe_role(Role::Worker)?;
        archive::stop(
            selection,
            execution,
            Role::Worker,
            frame.locks.role(Role::Worker)?,
            &checkpoint,
        )?;
    }
    {
        let role = Role::Api;
        let guard = frame.locks.role(role)?;
        frame.verified.admission.observe_role(role)?;
        archive::stop(selection, execution, role, guard, &checkpoint)?;
    }
    let roles = archive::verify_pair(
        selection,
        execution,
        &frame.locks.roles,
        &checkpoint,
        None,
        None,
    )?;
    let check_stopped = || {
        checkpoint()?;
        archive::check_closed(
            selection,
            execution,
            &roles,
            &frame.verified.selected,
            false,
        )
    };
    let (after, after_image) = frame.capture(&selection.closeout.join("after"), &check_stopped)?;
    require_same_image(&before_image, &after_image)?;
    if archive::verify_pair(
        selection,
        execution,
        &frame.locks.roles,
        &checkpoint,
        None,
        None,
    )? != roles
    {
        return Err("候选 STOP 的原角色退出证明在后像采集期间变化".into());
    }
    frame.verified.admission.observe_storage()?;
    frame.scope.assert_unchanged()?;
    checkpoint()?;
    let observed_stopped_at = now_rfc3339();
    let sealed = document::text(
        &frame.verified.receipt["candidate_closure"]["verified_at"],
        "原候选封口时刻",
    )?;
    if rfc3339_order_key(&observed_stopped_at)? < rfc3339_order_key(sealed)? {
        return Err("候选停止实际时刻早于 v4 封口，禁止发布".into());
    }
    let runtime_evidence = selection.closeout.join("runtime-evidence.json");
    document::write_new(
        &runtime_evidence,
        &json!({
            "format_version":1,"kind":"restore-candidate-direct-quiescence",
            "source_runtime":selection.descriptor,"candidate_admission":selection.authority,
            "runtime":selection.intent["admission"]["runtime"],"roles":roles,
            "ports_idle":["api","worker"],"observed_stopped_at":observed_stopped_at,
        }),
    )?;
    checkpoint()?;
    Ok(
        json!({"format_version":1,"kind":"restore-candidate-direct-source-stop",
        "status":"candidate_direct_source_stopped","source_runtime":selection.descriptor,
        "candidate_admission":selection.authority,"dataset_lineage":frame.verified.receipt["dataset_lineage"],
        "stop_before":before,"after":after,"runtime_evidence":common::binding(&runtime_evidence)?,
        "runtime_roles":roles,"remote_writes":0,"restore_qualified":false}),
    )
}

fn require_same_image(expected: &Value, actual: &Value) -> Result<()> {
    if !expected["image"].is_object() || expected["image"] != actual["image"] {
        return Err(
            "候选来源验证后或停止期间四库、五桶或 Redis 完整像变化；保留现场，禁止继续或重放"
                .into(),
        );
    }
    Ok(())
}

struct Selection<'a> {
    backend: &'a Path,
    descriptor: &'a Value,
    source: PathBuf,
    generation: PathBuf,
    generation_identity: (u64, u64),
    closeout: PathBuf,
    previous: Option<Value>,
    authority: Value,
    intent: Value,
    fixture: PathBuf,
    runtime: PathBuf,
}

impl<'a> Selection<'a> {
    fn read(backend: &'a Path, descriptor: &'a Value) -> Result<Self> {
        let source = common::bound_file(backend, descriptor, "候选已封口 source-runtime")?;
        let verification = source.parent().ok_or("候选运行缺少验证目录")?;
        let generation = verification
            .parent()
            .ok_or("候选验证缺少原代次")?
            .to_owned();
        if source != generation.join("verification/source-runtime.json") {
            return Err("候选 STOP 只接受原代次固定 verification/source-runtime.json".into());
        }
        let generation_identity = directory_identity(backend, &generation)?;
        let receipt = common::read_bound(backend, descriptor, "候选已封口 source-runtime")?;
        if receipt["kind"] != "restore-candidate-direct-source-runtime"
            || receipt["format_version"] != 4
        {
            return Err("候选 STOP 只接受直建候选的 v4 来源运行收据".into());
        }
        let authority = receipt["source_generation"].clone();
        if common::bound_file(backend, &authority, "候选同代准入")?
            != generation.join("candidate-admission.json")
        {
            return Err("候选 STOP 准入与运行收据不属于同一代次".into());
        }
        let intent = admission::read_intent(backend, &authority)?;
        let fixed_parent = |key: &str, name: &str| -> Result<PathBuf> {
            let path = common::bound_file(backend, &intent["admission"][key], "候选原锁根证据")?;
            let parent = path.parent().ok_or("候选锁根缺少原目录")?;
            if path != parent.join(name) {
                return Err("候选锁根不是原固定登记目录".into());
            }
            Ok(parent.to_owned())
        };
        let mut selection = Self {
            backend,
            descriptor,
            source,
            generation_identity,
            fixture: fixed_parent("service_manifest", "manifest.json")?,
            runtime: fixed_parent("runtime", "runtime.json")?,
            closeout: generation.join("candidate-closeout"),
            previous: None,
            generation,
            authority,
            intent,
        };
        if selection
            .generation
            .join(continuation::DIRECTORY)
            .try_exists()?
        {
            selection.select_continuation()?;
        }
        Ok(selection)
    }

    fn check(&self) -> Result<()> {
        continuation::unchanged(self)?;
        if directory_identity(self.backend, &self.generation)? != self.generation_identity
            || common::bound_file(self.backend, self.descriptor, "候选原 v4 封口")? != self.source
            || admission::read_intent(self.backend, &self.authority)? != self.intent
        {
            return Err("候选 STOP 的原代次根、封口收据或准入绑定变化".into());
        }
        Ok(())
    }
}

struct Locks {
    fixture: ProcessGuard,
    roles: [ProcessGuard; 2],
    fixture_owner: RunLock,
}

impl Locks {
    fn acquire(selection: &Selection<'_>) -> Result<Self> {
        let fixture = ProcessGuard::acquire_existing(&selection.fixture)?;
        let roles = Self::acquire_roles(selection)?;
        let fixture_owner = RunLock::claim(&selection.fixture)?;
        Ok(Self {
            fixture,
            roles,
            fixture_owner,
        })
    }

    fn acquire_roles(selection: &Selection<'_>) -> Result<[ProcessGuard; 2]> {
        let api = ProcessGuard::acquire_existing_named(&selection.runtime, ROLE_GUARDS[0])?;
        let worker = ProcessGuard::acquire_existing_named(&selection.runtime, ROLE_GUARDS[1])?;
        Ok([api, worker])
    }

    fn check(&self, selection: &Selection<'_>) -> Result<()> {
        self.fixture
            .check_named(&selection.fixture, "run-control.guard")?;
        for (guard, name) in self.roles.iter().zip(ROLE_GUARDS) {
            guard.check_named(&selection.runtime, name)?;
        }
        self.fixture_owner.verify()
    }

    fn role(&self, role: Role) -> Result<&ProcessGuard> {
        match role {
            Role::Api => Ok(&self.roles[0]),
            Role::Worker => Ok(&self.roles[1]),
            Role::Frontend => Err("候选 STOP 无前端长驻角色".into()),
        }
    }
}

struct Frame<'a, T> {
    selection: &'a Selection<'a>,
    locks: &'a Locks,
    verified: VerifiedCandidateRuntime,
    protected: Inputs,
    environment: BTreeMap<String, String>,
    scope: Scope,
    transport: &'a T,
}

impl<'a, T: Transport + Sync> Frame<'a, T> {
    fn open(selection: &'a Selection<'a>, locks: &'a Locks, transport: &'a T) -> Result<Self> {
        locks.check(selection)?;
        let verified = candidate_verified_runtime(selection.backend, selection.descriptor)?;
        if verified.authority != selection.authority
            || verified.admission.initialized.storage != selection.fixture
            || verified.admission.runtime.output != selection.runtime
            || verified.admission.initialized.environment != selection.intent["private_environment"]
        {
            return Err("候选 STOP 的锁不属于 v4 封口所核验的原始运行和存储".into());
        }
        let backend = selection.backend;
        let private_file = common::bound_file(
            backend,
            &selection.intent["private_environment"],
            "候选原私有配置",
        )?;
        let protected = Inputs::open([
            selection.source.clone(),
            private_file.clone(),
            common::bound_file(backend, &selection.authority, "候选原始准入")?,
            common::bound_file(
                backend,
                &verified.receipt["candidate_closure"]["pending"],
                "候选已封存运行原件",
            )?,
            common::bound_file(backend, &verified.receipt["after"], "候选运行结束像")?,
        ])?;
        let private = document::read(&private_file)?;
        document::exact(&private, &["environment"], "候选原私有环境")?;
        let environment =
            environment::configured(&serde_json::from_value(private["environment"].clone())?)?;
        let scope = Scope::load(backend, &[], &[])?;
        Ok(Self {
            selection,
            locks,
            verified,
            protected,
            environment,
            scope,
            transport,
        })
    }

    fn check(&self) -> Result<()> {
        let selection = self.selection;
        self.locks.check(selection)?;
        selection.check()?;
        self.protected.check()?;
        self.check_live_inputs()
    }

    fn check_live_inputs(&self) -> Result<()> {
        let selection = self.selection;
        self.verified.admission.check_current_inputs()?;
        for name in ["api_configuration", "worker_configuration"] {
            let expected = &selection.intent[name];
            let directory = Path::new(document::text(&expected["directory"], "原角色配置目录")?);
            if configuration::capture(selection.backend, directory)? != *expected {
                return Err("候选停止期间原角色配置变化".into());
            }
        }
        self.locks.check(selection)
    }

    fn capture(
        &self,
        output: &Path,
        checkpoint: &dyn Fn() -> Result<()>,
    ) -> Result<(Value, Value)> {
        let verified = &self.verified;
        let selection = self.selection;
        let request = &verified.admission.initialized.request;
        let resources = Resources {
            backend: selection.backend,
            execution: &verified.admission.runtime.execution,
            request,
            generation: Generation::Candidate(&verified.configuration),
            environment: &self.environment,
            output,
            transport: self.transport,
            checkpoint,
            resume: None,
        };
        let context = Context {
            backend: selection.backend.to_owned(),
            run_dir: selection.fixture.clone(),
            output_dir: output.to_owned(),
            mode: ledger::MODE.into(),
            attempt: 1,
            manifest: common::read_bound(
                selection.backend,
                &selection.intent["admission"]["service_manifest"],
                "候选原夹具清单",
            )?,
            request: json!({"id":request["id"],"source":verified.selected,
                "tools":verified.admission.dataset.plan.value["tools"],
                "backend_build":selection.intent["admission"]["backend_build"],
                "maintenance_build":request["maintenance_build"],"max_object_bytes":OBJECT_BYTES}),
            object_identity: app_configuration::public_configuration(
                selection.backend,
                &verified.configuration,
            )?,
            request_path: selection.generation.join("candidate-admission.json"),
            environment: self.environment.clone(),
            execution_backend: verified.admission.runtime.execution.clone(),
        };
        images::capture::candidate(
            &resources,
            &context,
            images::Authority::Candidate {
                admission: &selection.authority,
                max_object_bytes: OBJECT_BYTES,
            },
            &self.scope,
            &|| verified.admission.observe_storage(),
        )
    }
}

fn directory_identity(backend: &Path, path: &Path) -> Result<(u64, u64)> {
    let path = common::local_directory(backend, path, "候选 STOP 受管目录")?;
    common::device_inode_for(&path, &fs::symlink_metadata(&path)?)
}

fn finish<T>(result: Result<T>, checked: Result<()>) -> Result<T> {
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => {
            Err(format!("候选 STOP 失败：{error}；原收口未确认：{check}").into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_stop_requires_all_resource_images_to_remain_equal() {
        let original = json!({"image":{
            "databases":{"database":"old"},"schema":{"table":"old"},
            "objects":{"bucket":"old"},"owners":["old"],"redis":{"namespace":"old"},
            "storage":{"generation":1},
        }});
        require_same_image(&original, &original).unwrap();
        for field in [
            "databases",
            "schema",
            "objects",
            "owners",
            "redis",
            "storage",
        ] {
            let mut drifted = original.clone();
            drifted["image"][field] = Value::Null;
            assert!(require_same_image(&original, &drifted).is_err(), "{field}");
        }
        assert!(require_same_image(&Value::Null, &Value::Null).is_err());
    }
}
