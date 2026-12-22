//! 在同一互斥下复用已完成 STOP 的原件并复核现场闭口。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    Frame, Locks, Selection, VerifiedCandidateRuntime, archive, finish, ledger, require_same_image,
};
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::{candidate_direct::Continuation, transport::SystemTransport},
            json as document,
            lifecycle::lock::owner_observation,
            resources::common,
            target_verify::guard::Inputs,
        },
        source::evidence::{
            images,
            ready::policy::receipts::{candidate_schema, verify_seal},
            session::OBJECT_BYTES,
        },
    },
    utc_timestamp::rfc3339_order_key,
};

pub(in crate::recovery) fn with_stopped<T>(
    backend: &Path,
    descriptor: &Value,
    successor: Option<&Value>,
    body: impl FnOnce(&StoppedCandidate<'_>) -> Result<T>,
) -> Result<T> {
    let stop = common::read_bound(backend, descriptor, "原候选正式 STOP 收据")?;
    let selection = Selection::read(backend, &stop["source_runtime"])?;
    ledger::read_passed(&selection, descriptor)?;
    let locks = Locks::acquire(&selection)?;
    let operation = || {
        let frame = Frame::open(&selection, &locks, &SystemTransport)?;
        let stopped = StoppedCandidate::open(frame, descriptor, &stop, successor)?;
        stopped.boundary()?;
        let result = body(&stopped);
        finish(result, stopped.boundary())
    };
    // 只有两个角色与夹具同时持锁时，已核实的同一份退出证明才能跨边界复用。
    // 每次仍检查原件、监督器、产品进程及存储。异常终检也必须早于解锁。
    #[cfg(windows)]
    let result = crate::recovery::full_stack::worker::sealed::with_history(operation);
    #[cfg(not(windows))]
    let result = operation();
    let checked = selection
        .check()
        .and_then(|()| locks.check(&selection))
        .and_then(|()| locks.fixture_owner.release());
    finish(result, checked)
}

/// 复核已发布 STOP 账本与两个原角色的终态，不要求原存储服务在线。
pub(in crate::recovery) fn verify_frozen_stop(
    backend: &Path,
    descriptor: &Value,
    held: Option<&crate::recovery::fixture_control::artifact::runtime::HeldRuntime>,
) -> Result<Value> {
    use crate::recovery::timing::projection::at;
    let stop = at(
        "STOP 冻结原件",
        common::read_bound(backend, descriptor, "候选冻结 STOP"),
    )?;
    let selection = at(
        "STOP 原运行登记",
        Selection::read(backend, &stop["source_runtime"]),
    )?;
    let stage = at(
        "STOP 已签收账本",
        ledger::read_passed(&selection, descriptor),
    )?;
    let source_runtime = common::read_bound(backend, selection.descriptor, "候选冻结 v4 封口")?;
    let directory = selection
        .source
        .parent()
        .ok_or("候选冻结 v4 缺少原验证目录")?;
    candidate_schema(
        &json!({"backend":backend,"directory":directory,"value":source_runtime}),
        false,
    )?;
    verify_seal(
        backend,
        directory,
        &source_runtime,
        &selection.intent["controller"],
    )?;
    require_result(&selection, &source_runtime, &stop)?;
    let runtime = common::read_bound(
        backend,
        &selection.intent["admission"]["runtime"],
        "候选原生运行归档",
    )?;
    let execution = Path::new(document::text(&runtime["backend_root"], "原候选执行后端")?);
    let guards = at(
        "STOP 原 API 与 Worker 角色互斥",
        crate::recovery::timing::measure(crate::recovery::timing::Phase::Lock, || {
            Locks::acquire_roles(&selection)
        }),
    )?;
    let checkpoint = || {
        if ledger::read_passed(&selection, descriptor)? != stage {
            return Err("候选冻结 STOP 原账本变化".into());
        }
        Ok(())
    };
    if at(
        "STOP 原 API 与 Worker 退出归档",
        crate::recovery::timing::measure(crate::recovery::timing::Phase::Identity, || {
            archive::verify_pair(
                &selection,
                execution,
                &guards,
                &checkpoint,
                Some(&stop["runtime_roles"]),
                held,
            )
        }),
    )? != stop["runtime_roles"]
    {
        return Err("候选冻结 STOP 与两角色完整退出归档不同".into());
    }
    verify_seal(
        backend,
        directory,
        &source_runtime,
        &selection.intent["controller"],
    )?;
    checkpoint()?;
    Ok(stop)
}

pub(in crate::recovery) struct StoppedCandidate<'a> {
    frame: Frame<'a, SystemTransport>,
    descriptor: &'a Value,
    stop: &'a Value,
    stage_state: Value,
    pub(in crate::recovery) continuation: Option<Continuation>,
    protected: Inputs,
    #[cfg(windows)]
    storage_tools: std::sync::Arc<Inputs>,
    before: Value,
    after: Value,
}

impl<'a> StoppedCandidate<'a> {
    fn open(
        frame: Frame<'a, SystemTransport>,
        descriptor: &'a Value,
        stop: &'a Value,
        successor: Option<&Value>,
    ) -> Result<Self> {
        let selection = frame.selection;
        require_result(selection, &frame.verified.receipt, stop)?;
        let stage_state = ledger::read_passed(selection, descriptor)?;
        let held_paths = [
            descriptor,
            &stage_state,
            &stop["stop_before"],
            &stop["after"],
            &stop["runtime_evidence"],
            &stop["runtime_roles"]["api"],
            &stop["runtime_roles"]["worker"],
        ]
        .map(|binding| common::bound_file(selection.backend, binding, "候选 STOP 原只读输入"));
        let protected = Inputs::open(held_paths.into_iter().collect::<Result<Vec<_>>>()?)?;
        let authority = images::Authority::Candidate {
            admission: &selection.authority,
            max_object_bytes: OBJECT_BYTES,
        };
        let read_image = |field| {
            images::verify_authority(
                selection.backend,
                &stop[field],
                &frame.verified.selected,
                authority,
            )
        };
        let before = read_image("stop_before")?;
        let after = read_image("after")?;
        require_same_image(&frame.verified.after, &before)?;
        require_same_image(&before, &after)?;
        #[cfg(windows)]
        let storage_tools = std::sync::Arc::new(held_storage_tools(
            selection.backend,
            &selection.intent,
            &after["image"]["storage"],
        )?);
        let continuation = successor
            .map(|binding| -> Result<Continuation> {
                let seed = &frame.verified.admission.initialized.storage;
                let proof = Continuation::open(
                    selection.backend,
                    &seed.join("candidate-source-export"),
                    binding,
                )?;
                proof.require_stop(seed, descriptor, &after["image"]["storage"])?;
                Ok(proof)
            })
            .transpose()?;
        Ok(Self {
            continuation,
            #[cfg(windows)]
            storage_tools,
            frame,
            descriptor,
            stop,
            stage_state,
            protected,
            before,
            after,
        })
    }

    pub(in crate::recovery) fn runtime(&self) -> &VerifiedCandidateRuntime {
        &self.frame.verified
    }

    pub(in crate::recovery) fn stop(&self) -> &Value {
        self.stop
    }

    pub(in crate::recovery) fn before(&self) -> &Value {
        &self.before
    }

    pub(in crate::recovery) fn after(&self) -> &Value {
        &self.after
    }

    pub(in crate::recovery) fn checkpoint(&self) -> Result<()> {
        let selection = self.frame.selection;
        #[cfg(windows)]
        {
            // 原封口、准入及两组影像在首尾验证完整摘要，窗口内同时复核句柄和路径。
            self.frame.locks.check(selection)?;
            super::continuation::unchanged(selection)?;
            if super::directory_identity(selection.backend, &selection.generation)?
                != selection.generation_identity
            {
                return Err("候选 STOP 的原代次目录变化".into());
            }
            self.frame.protected.check_identities()?;
            self.protected.check_identities()?;
            self.frame.check_live_inputs()?;
        }
        #[cfg(not(windows))]
        {
            self.frame.check()?;
            self.protected.check()?;
        }
        if owner_observation(&selection.closeout)?.is_some() {
            return Err("原 STOP 账本出现其他控制器".into());
        }
        archive::check_closed(
            selection,
            &self.runtime().admission.runtime.execution,
            &self.stop["runtime_roles"],
            &self.runtime().selected,
            true,
        )?;
        self.frame.locks.check(selection)
    }

    pub(in crate::recovery) fn observe_storage(&self) -> Result<Value> {
        self.checkpoint()?;
        if let Some(proof) = &self.continuation {
            let storage = proof.live(self.frame.selection.backend)?;
            self.checkpoint()?;
            return Ok(storage);
        }
        let storage = self.runtime().admission.observe_storage()?;
        if storage != self.after()["image"]["storage"] {
            return Err("候选 STOP 后原存储服务代次变化".into());
        }
        self.checkpoint()?;
        Ok(storage)
    }

    /// 仅用于本次 STOP 锁内的逐次观察，阶段边界仍读取全部原件。
    pub(in crate::recovery) fn observe_storage_in_window(&self) -> Result<Value> {
        #[cfg(windows)]
        return crate::recovery::clone::native::digest::held::observe(
            self.storage_tools.clone(),
            || self.observe_storage(),
        );
        #[cfg(not(windows))]
        self.observe_storage()
    }

    pub(in crate::recovery) fn boundary(&self) -> Result<()> {
        let selection = self.frame.selection;
        #[cfg(windows)]
        {
            self.storage_tools.check()?;
            self.frame.check()?;
            self.protected.check()?;
        }
        self.checkpoint()?;
        self.frame.scope.assert_unchanged()?;
        if ledger::read_passed(selection, self.descriptor)? != self.stage_state
            || common::read_bound(selection.backend, self.descriptor, "原候选 STOP 结果")?
                != *self.stop
            || archive::verify_pair(
                selection,
                &self.runtime().admission.runtime.execution,
                &self.frame.locks.roles,
                &|| self.checkpoint(),
                Some(&self.stop["runtime_roles"]),
                None,
            )? != self.stop["runtime_roles"]
        {
            return Err("原候选 STOP 账本或完整角色退出归档变化".into());
        }
        self.observe_storage()?;
        self.checkpoint()?;
        #[cfg(windows)]
        {
            self.protected.check()?;
            self.frame.check()?;
        }
        Ok(())
    }
}

#[cfg(windows)]
fn held_storage_tools(backend: &Path, admission: &Value, storage: &Value) -> Result<Inputs> {
    use std::path::PathBuf;

    let runtime = common::read_bound(
        backend,
        &admission["admission"]["storage_evidence"]["redis_runtime"],
        "候选原 Redis 运行收据",
    )?;
    let launch = common::read_bound(backend, &runtime["launch"], "候选原 Redis 启动请求")?;
    let tool = &storage["redis"]["tool"];
    if launch["request"]["tool"] != *tool {
        return Err("候选持有的 Redis 工具不同于原启动登记".into());
    }
    let redis = PathBuf::from(document::text(&tool["path"], "Redis 映像")?);
    let parent = redis.parent().ok_or("Redis 映像缺少父目录")?;
    let mut files = vec![
        PathBuf::from(document::text(
            &launch["coordinator"]["path"],
            "Redis 监督器",
        )?),
        PathBuf::from(document::text(
            &storage["rustfs"]["identity"]["executable"],
            "RustFS 映像",
        )?),
        redis.clone(),
    ];
    for name in document::object(&tool["dlls"], "Redis 依赖库")?.keys() {
        if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name)) {
            return Err("Redis 依赖库必须使用单个文件名".into());
        }
        files.push(parent.join(name));
    }
    Inputs::open(files)
}

#[cfg(all(windows, test))]
#[test]
fn stopped_storage_holds_registered_programs_only_until_window_closes() -> Result<()> {
    use std::fs;

    let backend = crate::workspace::root_dir();
    let base = backend.join(".local-tests");
    fs::create_dir_all(&base)?;
    let scope = tempfile::tempdir_in(base)?;
    let root = scope.path();
    let files =
        ["redis.exe", "redis.dll", "supervisor.exe", "rustfs.exe"].map(|name| root.join(name));
    for path in &files {
        fs::write(path, b"original")?;
    }
    let tool = json!({"path":files[0],"dlls":{"redis.dll":{}}});
    let launch = root.join("launch.json");
    let runtime = root.join("runtime.json");
    fs::write(
        &launch,
        serde_json::to_vec(&json!({
            "request":{"tool":tool},"coordinator":{"path":files[2]}
        }))?,
    )?;
    fs::write(
        &runtime,
        serde_json::to_vec(&json!({"launch":common::binding(&launch)?}))?,
    )?;
    let admission =
        json!({"admission":{"storage_evidence":{"redis_runtime":common::binding(&runtime)?}}});
    let mut storage = json!({"redis":{"tool":tool},"rustfs":{"identity":{"executable":files[3]}}});
    let held = held_storage_tools(&backend, &admission, &storage)?;
    for path in &files {
        assert!(fs::write(path, b"changed").is_err());
    }
    held.check()?;
    drop(held);
    for path in &files {
        fs::write(path, b"changed")?;
    }
    storage["redis"]["tool"]["dlls"] = json!({});
    assert!(held_storage_tools(&backend, &admission, &storage).is_err());
    Ok(())
}

fn require_result(selection: &Selection<'_>, receipt: &Value, stop: &Value) -> Result<()> {
    document::exact(
        stop,
        &[
            "format_version",
            "kind",
            "status",
            "source_runtime",
            "candidate_admission",
            "dataset_lineage",
            "stop_before",
            "after",
            "runtime_evidence",
            "runtime_roles",
            "remote_writes",
            "restore_qualified",
        ],
        "候选正式 STOP",
    )?;
    if stop["format_version"] != 1
        || stop["kind"] != "restore-candidate-direct-source-stop"
        || stop["status"] != "candidate_direct_source_stopped"
        || stop["source_runtime"] != *selection.descriptor
        || stop["candidate_admission"] != selection.authority
        || stop["dataset_lineage"] != receipt["dataset_lineage"]
        || stop["remote_writes"] != 0
        || stop["restore_qualified"] != false
    {
        return Err("候选 STOP 未绑定本次已封口运行与原数据血缘".into());
    }
    document::exact(&stop["runtime_roles"], &["api", "worker"], "候选停止角色")?;
    for (binding, path) in [
        (&stop["runtime_roles"]["api"], "api-stop.json"),
        (&stop["runtime_roles"]["worker"], "worker-stop.json"),
        (&stop["stop_before"], "stop-before/image.json"),
        (&stop["after"], "after/image.json"),
        (&stop["runtime_evidence"], "runtime-evidence.json"),
    ] {
        if common::bound_file(selection.backend, binding, "候选 STOP 固定证据")?
            != selection.closeout.join(path)
        {
            return Err("候选 STOP 证据不属于同一原生阶段目录".into());
        }
    }
    let quiescence =
        common::read_bound(selection.backend, &stop["runtime_evidence"], "候选停止观察")?;
    let observed = document::text(&quiescence["observed_stopped_at"], "候选停止实际时刻")?;
    let sealed = document::text(
        &receipt["candidate_closure"]["verified_at"],
        "原候选封口时刻",
    )?;
    let expected = json!({"format_version":1,"kind":"restore-candidate-direct-quiescence",
        "source_runtime":selection.descriptor,"candidate_admission":selection.authority,
        "runtime":selection.intent["admission"]["runtime"],"roles":stop["runtime_roles"],
        "ports_idle":["api","worker"],"observed_stopped_at":observed});
    if quiescence != expected || rfc3339_order_key(observed)? < rfc3339_order_key(sealed)? {
        return Err("候选关闭证据与运行代次或原封口时间不同".into());
    }
    Ok(())
}
