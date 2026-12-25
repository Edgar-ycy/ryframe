mod checkpoint;
pub(crate) mod model;
pub(crate) mod process;
pub(crate) mod registered;
pub(super) mod retained_h;
mod source_fixture;

use checkpoint::Point;
pub(crate) use checkpoint::diagnostic;
pub(in crate::recovery) use retained_h::verify_failed_r100;
pub(in crate::recovery) use retained_h::verify_result as verify_retained_h_result;

use std::path::Path;

use serde_json::{Value, json};

use super::{
    super::{
        digest,
        lifecycle::{lock::ProcessGuard, manifest::fixture_storage, state},
    },
    common, producers,
};
use crate::{
    Result,
    cli::{CloneSide, StorageOperation, StorageOptions},
};

pub(crate) fn preflight(backend: &Path, run_dir: &Path, options: &StorageOptions) -> Result<()> {
    if retained_h::selected(run_dir, options) {
        retained_h::preflight(backend, run_dir)?;
    }
    preflight_resources(backend, run_dir, options)
}

fn preflight_resources(backend: &Path, run_dir: &Path, options: &StorageOptions) -> Result<()> {
    common::local_directory(backend, run_dir, "复制运行目录")?;
    let manifest = manifest(run_dir)?;
    let _ = state::load(run_dir, true)?;
    match options.operation {
        StorageOperation::Restart => {
            if run_dir.join(registered::stage(options.side)).exists() {
                let (request, descriptor) =
                    registered::registration(backend, run_dir, options.side)?;
                if let Some(filename) = &options.request {
                    let supplied = serde_json::from_slice::<Value>(&std::fs::read(
                        common::common_file(backend, filename, "存储重启请求")?,
                    )?)?;
                    if supplied != request {
                        return Err("不能替换同一存储运行的固定请求".into());
                    }
                }
                preflight_source(backend, run_dir, &manifest, options.side, &request)?;
                transferred(backend, run_dir, &manifest, options.side, &request, true)?;
                registered::require_previous_stopped(backend, run_dir, &request, &descriptor, None)
            } else {
                let filename = options
                    .request
                    .as_deref()
                    .ok_or("首次存储重启必须显式提供请求")?;
                let request = common::read_bound(
                    backend,
                    &json!({
                        "path": common::path_text(filename, "存储重启请求")?,
                        "bytes": digest::file(&common::common_file(
                            backend,
                            filename,
                            "存储重启请求",
                        )?)?.bytes,
                        "sha256": digest::file(&common::common_file(
                            backend,
                            filename,
                            "存储重启请求",
                        )?)?.sha256,
                    }),
                    "存储重启请求",
                )?;
                preflight_source(backend, run_dir, &manifest, options.side, &request)?;
                transferred(backend, run_dir, &manifest, options.side, &request, true)?;
                for key in ["api_url", "console_url"] {
                    common::require_closed_port(
                        request
                            .get(key)
                            .and_then(Value::as_str)
                            .ok_or("存储请求缺少监听地址")?,
                    )?;
                }
                Ok(())
            }
        }
        StorageOperation::Stop | StorageOperation::Recover => {
            if options.request.is_some() {
                return Err("清理和观察不能重新登记或更换存储请求".into());
            }
            let _ = registered::registration(backend, run_dir, options.side)?;
            Ok(())
        }
        StorageOperation::Status => Err("storage status 不应进入阶段执行".into()),
    }
}

fn preflight_source(
    backend: &Path,
    run: &Path,
    manifest: &Value,
    side: CloneSide,
    request: &Value,
) -> Result<()> {
    if let Some(source) = model::validate(backend, run, manifest, side, request)?.source_fixture {
        source.require_stopped(backend)?;
    }
    Ok(())
}

pub(super) fn execute(
    backend: &Path,
    run_dir: &Path,
    number: u64,
    options: &StorageOptions,
    retained: Option<&retained_h::Held>,
) -> Result<Value> {
    if retained_h::selected(run_dir, options) && retained.is_none() {
        return Err("R100 缺少入账前持有的双账本准入".into());
    }
    if let Some(retained) = retained {
        retained.check(backend, run_dir)?;
    }
    let mode = options.operation.as_str();
    let controller = Point::Controller.check(registered::active(
        backend,
        run_dir,
        mode,
        number,
        options.side,
    ))?;
    let _guard = Point::Lock.check(ProcessGuard::acquire_named(
        run_dir,
        &format!("{}.guard", registered::stage(options.side)),
    ))?;
    let manifest = manifest(run_dir)?;
    let (request, descriptor, private) = if options.operation == StorageOperation::Restart {
        Point::Registration.check(registered::register(
            backend,
            run_dir,
            &manifest,
            options.side,
            options.request.as_deref(),
        ))?
    } else {
        if options.request.is_some() {
            return Err("清理和观察不能重新登记或更换存储请求".into());
        }
        let (request, descriptor) = registered::registration(backend, run_dir, options.side)?;
        (
            request,
            descriptor,
            model::Validated {
                private: Default::default(),
                source_fixture: None,
            },
        )
    };
    let output = run_dir
        .join(registered::stage(options.side))
        .join(format!("a{number:04}"));
    common::ensure_new_directory(backend, &output, "存储阶段目录")?;
    if options.operation != StorageOperation::Restart {
        return registered::observe_or_stop(
            backend,
            run_dir,
            &request,
            &descriptor,
            &output,
            mode,
            number,
        );
    }
    restart(
        Restart {
            backend,
            run_dir,
            manifest: &manifest,
            side: options.side,
            request: &request,
            descriptor: &descriptor,
            controller: &controller,
            output: &output,
            number,
            retained,
        },
        private,
    )
}

struct Restart<'a> {
    backend: &'a Path,
    run_dir: &'a Path,
    manifest: &'a Value,
    side: CloneSide,
    request: &'a Value,
    descriptor: &'a Value,
    controller: &'a Value,
    output: &'a Path,
    number: u64,
    retained: Option<&'a retained_h::Held>,
}

fn restart(args: Restart<'_>, private: model::Validated) -> Result<Value> {
    let Restart {
        backend,
        run_dir,
        manifest,
        side,
        request,
        descriptor,
        controller,
        output,
        number,
        retained,
    } = args;
    let private_environment = private.private;
    let source = private.source_fixture;
    let source_guard =
        Point::Lock.check(source.as_ref().map(source_fixture::Proof::lock).transpose())?;
    if let Some(source) = &source {
        Point::Source.check(source.require_stopped(backend))?;
    }
    let handoff = transferred(backend, run_dir, manifest, side, request, true)?;
    let handoff_guard = if retained.is_none() {
        handoff
            .as_ref()
            .map(fixture_storage::RustfsHandoff::lock)
            .transpose()?
    } else {
        None
    };
    if let Some(handoff) = &handoff {
        handoff.check(backend)?;
        #[cfg(windows)]
        match retained {
            Some(retained) => {
                handoff.require_stopped_after_reboot(backend, retained.admission())?
            }
            None => handoff.require_stopped(backend)?,
        }
        #[cfg(not(windows))]
        handoff.require_stopped(backend)?;
    }
    let mut guard = || {
        if let Some(retained) = retained {
            retained.check(backend, run_dir)?;
        }
        if &registered::active(backend, run_dir, "restart", number, side)? != controller
            || registered::registration(backend, run_dir, side)?
                != (request.clone(), descriptor.clone())
        {
            return Err("存储控制器或固定登记变化".into());
        }
        let checked = model::validate(backend, run_dir, manifest, side, request)?;
        if checked.private != private_environment {
            return Err("存储启动期间私有环境变化".into());
        }
        if checked
            .source_fixture
            .as_ref()
            .map(source_fixture::Proof::binding)
            != source.as_ref().map(source_fixture::Proof::binding)
        {
            return Err("存储启动期间原来源夹具绑定变化".into());
        }
        if let Some((source, lock)) = source.as_ref().zip(source_guard.as_ref()) {
            lock.check()?;
            source.check(backend)?;
        }
        Point::Producers.check(producers::stopped(backend, run_dir, manifest))?;
        common::directory_identity(backend, &request["data_directory"])?;
        if let Some(handoff) = &handoff {
            if let Some(lock) = &handoff_guard {
                lock.check()?;
            }
            handoff.check(backend)?;
        }
        Ok(())
    };
    Point::Guard.check(guard())?;
    Point::Guard.check(registered::require_previous_stopped(
        backend,
        run_dir,
        request,
        descriptor,
        Some(number),
    ))?;
    let storage = Point::Launch.check(process::start(
        request,
        &private_environment,
        output,
        process::StartAuthority {
            registration: descriptor,
            controller,
            number,
            require_owned_ports: source.is_some(),
        },
        &mut guard,
    ))?;
    let handoff_binding = handoff.map(|handoff| handoff.binding);
    if let Some(binding) = &handoff_binding {
        common::bound_file(backend, binding, "存储重启的 RustFS 移交结果")?;
    }
    args.result(
        storage,
        handoff_binding,
        source.map(|source| source.binding()),
    )
}

impl Restart<'_> {
    fn result(
        &self,
        storage: Value,
        handoff: Option<Value>,
        source: Option<Value>,
    ) -> Result<Value> {
        let request = self.request;
        let mut result = json!({
            "status": "storage_restarted",
            "side": self.side.as_str(),
            "request": self.descriptor,
            "attempt": self.number,
            "storage": storage,
            "ready": common::binding(&self.output.join("ready.json"))?,
            "data_directory": request["data_directory"],
            "api_url": request["api_url"],
            "console_url": request["console_url"],
            "object_api_calls": 0,
            "database_calls": 0,
            "storage_startup_may_write_files": true,
            "reconciliation_required": true,
            "resources_deleted": false,
            "restore_qualified": false,
        });
        if let Some(handoff) = handoff {
            result["fixture_handoff"] = handoff;
        }
        if let Some(source) = source {
            result["source_fixture"] = source;
        }
        if let Some(retained) = self.retained {
            retained.check(self.backend, self.run_dir)?;
            result[retained_h::FIELD] = retained.proof();
        }
        Ok(result)
    }
}

pub(super) fn transferred(
    backend: &Path,
    run: &Path,
    manifest: &Value,
    side: CloneSide,
    request: &Value,
    require_open: bool,
) -> Result<Option<fixture_storage::RustfsHandoff>> {
    if side == CloneSide::Target && manifest["copy_stage"] == "source_to_seed" {
        fixture_storage::rustfs_handoff(backend, run, manifest, request, require_open)
    } else {
        Ok(None)
    }
}

pub(crate) fn status(backend: &Path, run_dir: &Path, side: CloneSide) -> Result<Value> {
    common::local_directory(backend, run_dir, "复制运行目录")?;
    let initial = common::binding(&run_dir.join("state.json"))?;
    let selected = registered::records(run_dir, side, false)?;
    let state = state::load(run_dir, false)?;
    if state::running_attempt(&state)?.is_some() {
        return Err("统一运行仍有控制器动作，暂不能形成稳定存储状态".into());
    }
    if !run_dir.join(registered::stage(side)).exists() && selected.is_empty() {
        return Ok(registered::unregistered(side));
    }
    let (request, descriptor) = registered::registration(backend, run_dir, side)?;
    let result = registered::observe_or_stop(
        backend,
        run_dir,
        &request,
        &descriptor,
        run_dir,
        "status",
        state::attempts(&state)?.len() as u64 + 1,
    )?;
    if common::binding(&run_dir.join("state.json"))? != initial
        || registered::registration(backend, run_dir, side)? != (request.clone(), descriptor)
    {
        return Err("存储只读观察期间登记或阶段记录变化".into());
    }
    let mut result = result;
    result["copy_usable"] = Value::Bool(false);
    if let Some(attempt) = retained_h::pending_attempt(run_dir, &initial)
        && side == CloneSide::Target
    {
        let options = StorageOptions {
            run_dir: run_dir.to_owned(),
            side,
            operation: StorageOperation::Restart,
            request: None,
        };
        super::super::lifecycle::manifest::load(backend, &run_dir.join("manifest.json"))
            .map_err(|error| format!("R{attempt} 固定清单预检：{error}"))?;
        if attempt == 100 {
            retained_h::preflight(backend, run_dir)?;
        } else {
            verify_failed_r100(backend, run_dir, &initial)?;
            for number in [100, 101, 102] {
                if run_dir.join(format!("g{number:04}")).try_exists()? {
                    return Err("R101 前已有来源产品目录，禁止接管".into());
                }
            }
            if run_dir.join("storage-target/a0101").try_exists()? {
                return Err("R101 已有存储输出目录，禁止接管".into());
            }
        }
        preflight_resources(backend, run_dir, &options)
            .map_err(|error| format!("R{attempt} 存储重启预检：{error}"))?;
        let observation = retained_h::observe_restart(backend, run_dir)
            .map_err(|error| format!("R{attempt} 只读准入：{error}"))?;
        #[cfg(windows)]
        transferred(backend, run_dir, &manifest(run_dir)?, side, &request, true)?
            .ok_or("原 RustFS 移交缺失")?
            .require_stopped_after_reboot(backend, &observation["admission"])?;
        common::bound_file(backend, &observation["owner"], "跨启动观察的原服务账本")?;
        if common::binding(&run_dir.join("state.json"))? != initial {
            return Err("只读观察期间复制账本变化".into());
        }
        result["restart_preflight"] = json!({"attempt":attempt,"observation_passed":true});
    }
    Ok(result)
}

fn manifest(run_dir: &Path) -> Result<Value> {
    super::super::json::read(&run_dir.join("manifest.json"))
}
