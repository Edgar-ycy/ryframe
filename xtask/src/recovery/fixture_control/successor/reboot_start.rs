//! 原工作锁已封存后，在选定的原服务旁启动唯一的新代次。
//! 此操作不接管数据、恢复标记或授予对象写入权限。
use super::reboot_terminal;
use crate::{
    Result,
    recovery::{
        clone::native::{
            json as strict,
            lifecycle::{
                lock::{ProcessGuard, RunLock, owner_observation},
                stage::failure_type,
                state,
            },
            resources::common,
            target_verify::guard::Inputs,
        },
        fixture_control::services::lifecycle::query::reboot_storage as storage,
        inputs::{
            document::{self, Document, binding},
            publish,
        },
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const CHILD: &str = "reboot-successor-0001";
const TERMINAL: &str = "interruption-close-0001.json";
const STAGE: &str = "storage-target";
const MODE: &str = "reboot-successor";
const TERMINAL_SHA: &str = "fdad49382463e0d6f625858b905a9eb341360379d3b4e70cd13960e752c17383";

fn finish<T>(result: Result<T>, end: Result<()>) -> Result<T> {
    match (result, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(other)) => Err(format!("{error}，存储后继终检也失败 {other}").into()),
    }
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法核验后继边界 {error}").into()),
        Ok(_) => Err("已有运行锁、发布或未决意图，禁止重放存储启动".into()),
    }
}

fn locked<T>(run: &Path, body: impl FnOnce(&RunLock) -> Result<T>) -> Result<T> {
    let owner = RunLock::claim(run)?;
    finish(body(&owner), owner.release())
}

fn terminal_path(backend: &Path) -> PathBuf {
    backend.join(".local-tests").join("p16r4").join(TERMINAL)
}

fn closing_evidence<'a>(closure: &'a Value, scope: &str) -> Result<&'a Value> {
    let side = match scope {
        "services-fixture-seed-v1p14r4" => "restore",
        "services-fixture-candidate-v1p16r4" => "measurement",
        _ => return Err("存储服务不属于本次主机中断".into()),
    };
    let evidence = &closure["evidence"][side];
    if closure["kind"] != "measurement-interruption-lock-closure"
        || closure["format_version"] != 1
        || closure["status"] != "locks_released"
        || closure["remote_writes_reconciled"] != false
        || closure["restart_authorized"] != false
        || evidence["scope_id"] != scope
        || evidence["restart_authorized"] != false
        || evidence.get("normal_shutdown_proof") != Some(&Value::Null)
        || evidence["remote_writes"] != 0
        || evidence["automatic_retry_permitted"] != false
        || evidence["status"] != "external_termination_observed"
    {
        return Err("收口文件未证明本侧旧控制器退出，禁止启动".into());
    }
    Ok(evidence)
}

struct History {
    terminal: Document,
    service: Value,
    held: Inputs,
    historical: Vec<PathBuf>,
}

impl History {
    fn read(backend: &Path, run: &Path) -> Result<Self> {
        let service = strict::read(&common::common_file(
            backend,
            &run.join("manifest.json"),
            "原服务清单",
        )?)?;
        let terminal = document::read(&terminal_path(backend), backend, "原中断收口")?;
        if terminal.sha256() != TERMINAL_SHA {
            return Err("中断锁收口摘要变化".into());
        }
        let proof = closing_evidence(
            &terminal.value,
            strict::text(&service["scope_id"], "原服务范围")?,
        )?;
        let (_, intent) = document::bound_file(backend, &terminal.value["intent"], "中断收口意图")?;
        let (_, archive) =
            document::bound_file(backend, &terminal.value["owner_archive"], "原控制权归档")?;
        if intent.path != terminal.path.with_added_extension("intent")
            || intent.value["result"] != json!(terminal.path)
            || intent.value["owner"] != archive.value["owner"]
            || archive.value["remote_writes_reconciled"] != false
            || intent.value["evidence"] != terminal.value["evidence"]
        {
            return Err("原锁收口意图、被替换的控制者或证据发生变化".into());
        }
        let (_, historical) = reboot_terminal::historical_inputs(backend, run, proof)?;
        let held = Inputs::open(historical.iter().cloned().chain([
            terminal.path.clone(),
            intent.path.clone(),
            archive.path.clone(),
        ]))?;
        terminal.assert_unchanged()?;
        intent.assert_unchanged()?;
        archive.assert_unchanged()?;
        let this = Self {
            terminal,
            service,
            held,
            historical,
        };
        this.check(backend, run)?;
        Ok(this)
    }

    fn check(&self, backend: &Path, run: &Path) -> Result<()> {
        self.held.check()?;
        let proof = closing_evidence(
            &self.terminal.value,
            strict::text(&self.service["scope_id"], "原服务范围")?,
        )?;
        if self.service != strict::read(&run.join("manifest.json"))?
            || self.historical != reboot_terminal::historical_inputs(backend, run, proof)?.1
        {
            return Err("存储前驱成员或清单已变化".into());
        }
        self.held.check_identities()
    }

    fn manifest(&self, run: &Path) -> Result<Value> {
        Ok(
            json!({"format_version":1,"kind":"fixture-reboot-storage-successor",
            "scope_id":self.service["scope_id"],"review":self.service["review"],"bootstrap":self.service["bootstrap"],
            "service_manifest":state::manifest_binding(run)?,"service_state":common::binding(&run.join("state.json"))?,
            "terminal":binding(&self.terminal),"tool":common::binding(&std::env::current_exe()?)?}),
        )
    }
}

pub(in crate::recovery) fn run(
    backend: &Path,
    run: &Path,
    receipt: &Path,
    expected: &str,
    write: bool,
) -> Result<Value> {
    let control = backend.join(".local-tests");
    if receipt != terminal_path(backend) || expected != TERMINAL_SHA {
        return Err("只接受本次原锁收口路径和已验摘要".into());
    }
    let run = common::local_directory(backend, run, "原服务账本")?;
    let run = run.as_path();
    let global =
        ProcessGuard::acquire_existing_named(&control, "restore-runtime-registration.guard")?;
    let parent = ProcessGuard::acquire_existing(run)?;
    let check = || {
        global.check_named(&control, "restore-runtime-registration.guard")?;
        absent(&control.join("restore-runtime-registration.lock"))?;
        absent(
            &control
                .join("p16r4")
                .join("restore-work-r2-a")
                .join(".reference-lock"),
        )?;
        parent.check()
    };
    check()?;
    absent(&run.join("run.lock"))?;
    let history = History::read(backend, run)?;
    let operation = (|| {
        let tool = common::binding(&std::env::current_exe()?)?;
        if tool["path"]
            != crate::recovery::clone::native::lifecycle::identity::current()?["executable"]
        {
            return Err("存储控制器路径和原生身份不一致".into());
        }
        storage::preflight(backend, run)?;
        check()?;
        if !write {
            return Ok(
                json!({"status":"reboot_storage_preflight_passed","terminal_sha256":expected,
                "scope_id":history.service["scope_id"],"launches":0,"remote_writes":0}),
            );
        }
        locked(run, |outer| {
            let guard = || {
                check()?;
                outer.verify()?;
                history.held.check_identities()
            };
            guard()?;
            storage::preflight(backend, run)?;
            let child = run.join(CHILD);
            common::ensure_new_directory(backend, &child, "本次唯一存储后继")?;
            crate::windows_acl::secure_directory(&child)?;
            let descriptor = history.manifest(run)?;
            strict::write_new(&child.join("manifest.json"), &descriptor)?;
            state::initialize(&child)?;
            let process = ProcessGuard::acquire(&child)?;
            locked(&child, |inner| {
                let held = Inputs::open([child.join("manifest.json")])?;
                let both = || {
                    guard()?;
                    process.check()?;
                    inner.verify()?;
                    held.check()
                };
                let sources = storage::prepare(backend, run, &both)?;
                both()?;
                if strict::read(&child.join("manifest.json"))? != descriptor {
                    return Err("新后继服务清单在准备期间变化".into());
                }
                execute(backend, run, &history, &sources, &both)
            })
        })
    })();
    finish(finish(operation, history.check(backend, run)), check())
}

fn execute(
    backend: &Path,
    run: &Path,
    history: &History,
    sources: &Value,
    outer: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let child = run.join(CHILD);
    let (number, attempt) = state::begin(&child, STAGE, MODE, sources)?;
    let (_, owner) = owner_observation(&child)?.ok_or("新存储后继缺少子锁")?;
    if number != 1 || owner_observation(run)?.ok_or("父锁缺失")?.1["identity"] != owner["identity"]
    {
        return Err("存储后继不是同一控制器的唯一阶段".into());
    }
    state::bind_controller(&child, number, &owner, &attempt)?;
    let controller = common::binding(&state::controller_path(&child, number))?;
    let held = Inputs::open([
        state::controller_path(&child, number),
        child.join("rustfs").join("request.json"),
        child.join("redis").join("request.json"),
    ])?;
    let guard = || {
        outer()?;
        held.check()
    };
    let inner = || {
        guard()?;
        let value = storage::start(backend, run, &controller, &guard)?;
        let seal: Result<Value> = (|| {
            guard()?;
            state::finish(&child, number, Some(&value), None)?;
            let receipt = common::binding(&state::result_path(&child, number))?;
            if common::read_bound(backend, &receipt, "存储启动结果")? != value {
                return Err("存储启动结果变化".into());
            }
            storage::verify(backend, run, &value, &guard)?;
            history.check(backend, run)?;
            let evidence = sealed(&receipt);
            publish::publish_verified(&child.join("verified.json"), &evidence, || {
                guard().map(|()| true)
            })?;
            guard()?;
            if verified(backend, run)? != value {
                return Err("新存储代次的发布与消费核对不一致".into());
            }
            guard()?;
            Ok(
                json!({"status":"reboot_storage_started","receipt":receipt,"remote_writes":0,
                "verified":common::binding(&child.join("verified.json"))?,"marker_write_authorized":false}),
            )
        })();
        if let Err(error) = &seal {
            let cleanup = storage::cleanup(backend, run, &value, &guard);
            let failed = json!({"format_version":1,"kind":"fixture-reboot-storage-seal-failure",
                "stage":STAGE,"number":number,"error_type":failure_type(error.as_ref()),
                "cleanup_confirmed":cleanup.is_ok(),"automatic_retry_permitted":false});
            let record = guard()
                .and_then(|()| strict::write_new(&child.join("seal-failure-0001.json"), &failed));
            return finish(finish(seal, cleanup), record);
        }
        seal
    };
    let operation: Result<Value> = inner();
    if let Err(ref error) = operation {
        let failure = failure_type(error.as_ref());
        let record = (|| {
            outer()?;
            let current = state::load(&child, false)?;
            if state::running_attempt(&current)? == Some(&attempt) {
                state::record_failure(&child, number, STAGE, MODE, &failure)?;
                state::finish(&child, number, None, Some(&failure))?;
            }
            outer()
        })();
        return finish(operation, record);
    }
    finish(operation, guard())
}

fn sealed(receipt: &Value) -> Value {
    json!({"format_version":1,"kind":"fixture-reboot-storage-verified",
        "terminal_sha256":TERMINAL_SHA,"receipt":receipt,"remote_writes":0,"marker_write_authorized":false})
}

fn publication_complete(child: &Path) -> Result<()> {
    absent(&child.join("seal-failure-0001.json"))?;
    for entry in fs::read_dir(child)? {
        let name = entry?.file_name();
        let name = name.to_str().ok_or("后继文件名无法核对")?;
        if name.starts_with(".verified.json.") && name.ends_with(".pending") {
            return Err("存储启动签收仍有未决输出".into());
        }
    }
    Ok(())
}

pub(in crate::recovery) fn verified(backend: &Path, run: &Path) -> Result<Value> {
    let history = History::read(backend, run)?;
    let child = run.join(CHILD);
    publication_complete(&child)?;
    let stamp = document::read(&child.join("verified.json"), backend, "新代存储启动签收")?;
    let receipt = state::result_path(&child, 1);
    let record = document::read(&receipt, backend, "新代存储启动结果")?;
    let held = Inputs::open([stamp.path.clone(), record.path.clone()])?;
    let guard = || {
        publication_complete(&child)?;
        history.held.check_identities()?;
        held.check()
    };
    let result = (|| {
        guard()?;
        if stamp.value != sealed(&binding(&record))
            || record.value["terminal"] != binding(&history.terminal)
        {
            return Err("存储启动结果未绑定原中断或终检未签收".into());
        }
        stamp.assert_unchanged()?;
        record.assert_unchanged()?;
        storage::verify(backend, run, &record.value, &guard)?;
        Ok(record.value)
    })();
    finish(finish(result, guard()), history.check(backend, run))
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/reboot_start.rs"]
mod tests;
