//! 夹具 arm 只冻结原服务账本可证明的首代或后继代次。
use super::{bound_file, exact, json_io, text};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            lifecycle::{lock::ProcessGuard, state},
            resources::common,
        },
        fixture_control::services::{history, lifecycle::readonly::NativeRuntime},
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) struct Fixture {
    pub(in crate::recovery) run: PathBuf,
    pub(crate) binding: Value,
    current_state: Value,
    registration: Value,
}

impl Fixture {
    pub(in crate::recovery) fn state_binding(&self) -> &Value {
        &self.current_state
    }

    pub(crate) fn check(&self, backend: &Path) -> Result<()> {
        bound_file(backend, &self.registration, "arm fresh 原登记", true)?;
        bound_file(backend, &self.binding["manifest"], "arm 夹具清单", true)?;
        if bound_file(backend, &self.current_state, "arm 夹具账本", true)?
            != self.run.join("state.json")
        {
            return Err("arm 夹具账本不属于原运行目录".into());
        }
        Ok(())
    }
}

pub(in crate::recovery) struct RustfsHandoff {
    pub(in crate::recovery) binding: Value,
    service: PathBuf,
    state: Value,
    stopped: Value,
    registration: Value,
    selected: history::handoff::Selected,
    completion: Value,
    redis_available: bool,
    current_redis: Value,
}

impl RustfsHandoff {
    pub(in crate::recovery) fn retained_redis(&self) -> Result<&Value> {
        if !self.redis_available {
            return Err("RustFS 移交所保留的 Redis 已关闭或等待外部终止接续".into());
        }
        Ok(&self.current_redis)
    }

    pub(in crate::recovery) fn lock(&self) -> Result<ProcessGuard> {
        ProcessGuard::acquire(&self.service)
    }

    pub(in crate::recovery) fn check(&self, backend: &Path) -> Result<()> {
        for binding in [
            &self.state,
            &self.binding,
            &self.stopped,
            &self.selected.redis_binding,
            &self.registration,
            &self.selected.tree_binding,
            &self.selected.request_binding,
            &self.completion,
        ] {
            common::bound_file(backend, binding, "RustFS 接续原移交或关闭收据")?;
        }
        Ok(())
    }

    pub(in crate::recovery) fn require_stopped(&self, backend: &Path) -> Result<()> {
        for role in ["supervisor", "monitor", "process"] {
            common::require_recorded_stopped(&self.selected.tree[role])?;
        }
        let mut runtime = NativeRuntime::new(backend);
        if runtime.complete_registered_tree(&self.selected.tree)? != self.completion {
            return Err("RustFS 接续前的完整关闭证明与移交收据不同".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(in crate::recovery) fn require_stopped_after_reboot(
        &self,
        backend: &Path,
        admission: &Value,
    ) -> Result<()> {
        use crate::recovery::fixture_control::services::lifecycle::readonly;
        use crate::recovery::source::evidence::{host_boot_proof, verify_host_boot_proof};

        self.check(backend)?;
        let tree = &self.selected.tree;
        let root = Path::new(text(&tree["runtime_directory"], "原 RustFS 进程树目录")?);
        let (recorded, binding, completion) =
            readonly::read_rustfs_completion(backend, root, text(&tree["scope_id"], "移交范围")?)?;
        if recorded != *tree
            || binding != self.selected.tree_binding
            || completion != self.completion
        {
            return Err("重启后原 RustFS 进程树或完整关闭收据变化".into());
        }
        let admitted_boot = verify_host_boot_proof(&admission["boot_after"])?;
        let before = host_boot_proof()?;
        let boot_before = verify_host_boot_proof(&before)?;
        let tick = |proof: &Value| proof["observed_ticks"].as_u64().ok_or("缺少内核观察刻度");
        if boot_before.abs_diff(admitted_boot) > 60 * 10_000_000
            || tick(&before)? < tick(&admission["boot_after"])?
        {
            return Err("原 RustFS 移交核验不在已准入的启动窗口内".into());
        }
        for role in ["supervisor", "monitor", "process"] {
            let member = &tree[role];
            let pid = u32::try_from(member["pid"].as_u64().ok_or("原成员缺少 PID")?)?;
            let actual = common::process_identity(pid)?;
            let after = host_boot_proof()?;
            let boot_after = verify_host_boot_proof(&after)?;
            let observed = tick(&after)?;
            if boot_before
                .abs_diff(boot_after)
                .max(admitted_boot.abs_diff(boot_after))
                > 60 * 10_000_000
                || tick(&before)? > observed
            {
                return Err("原 RustFS 成员核对期间启动窗口变化".into());
            }
            check_reboot_member(member, actual.as_ref(), boot_before, boot_after, observed)?;
        }
        self.check(backend)
    }
}

#[cfg(all(test, windows))]
mod reboot_member_tests {
    use super::*;

    #[test]
    fn rustfs_handoff_accepts_only_pid_reuse_proven_after_both_boot_samples() {
        const TICKS: u64 = 10_000_000;
        let boot = 1_000 * TICKS;
        let after = boot + TICKS;
        let observed = after + 5 * TICKS;
        let member = |pid, started: u64| json!({"pid":pid,"started":started.to_string(),"executable":r"D:\fixture\monitor.exe"});
        let original = member(28936, boot - 300 * TICKS - 1);
        let reused = member(28936, after + 1);
        for actual in [None, Some(&reused)] {
            assert!(check_reboot_member(&original, actual, boot, after, observed).is_ok());
        }
        for actual in [
            original.clone(),
            member(28936, after),
            member(28936, observed + 1),
            member(28937, after + 1),
        ] {
            assert!(check_reboot_member(&original, Some(&actual), boot, after, observed).is_err());
        }
        let ambiguous = member(28936, boot - 300 * TICKS);
        assert!(check_reboot_member(&ambiguous, None, boot, after, observed).is_err());
    }
}

#[cfg(windows)]
fn check_reboot_member(
    recorded: &Value,
    actual: Option<&Value>,
    before: u64,
    after: u64,
    observed: u64,
) -> Result<()> {
    use crate::recovery::source::evidence::reboot_process_exited;

    if !reboot_process_exited(recorded, before)? || !reboot_process_exited(recorded, after)? {
        return Err("原 RustFS 成员创建时间不在本次 Windows 启动之前".into());
    }
    if let Some(actual) = actual {
        let actual = common::validate_process_identity(actual)?;
        let started: u64 = text(&actual["started"], "当前 PID 创建刻度")?.parse()?;
        if actual["pid"] != recorded["pid"] || started <= before.max(after) || started > observed {
            return Err("当前 PID 缺少本次 Windows 启动后的确切创建身份".into());
        }
    }
    Ok(())
}

/// 以原 RustFS 收据定位夹具，以活动代次和移交证明核定实际停止的进程树。
pub(in crate::recovery) fn rustfs_handoff(
    backend: &Path,
    copy: &Path,
    copy_manifest: &Value,
    request: &Value,
    require_open: bool,
) -> Result<Option<RustfsHandoff>> {
    let process = &request["previous"]["process_receipt"];
    let path = bound_file(backend, process, "存储重启原进程收据", true)?;
    let Some(service) = path
        .parent()
        .filter(|path| path.ends_with("rustfs"))
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    let manifest_path = service.join("manifest.json");
    let Some(manifest) =
        crate::recovery::clone::native::resources::origin::receipt_file(&manifest_path)?
    else {
        return Ok(None);
    };
    if manifest["kind"] != "reference-fixture-service-run" {
        return Ok(None);
    }
    history::validate_manifest(&manifest)?;
    let current = common::binding(&service.join("state.json"))?;
    let value = state::load(service, true)?;
    let fixture = history::validate(service, &value, true, true)?;
    let descriptor = &fixture["rustfs_handoff"];
    if descriptor.is_null() {
        if fixture["active_generation"]["kind"] != "initial" {
            return Err("已重启的夹具 RustFS 必须先移交至原复制账本".into());
        }
        return Ok(None);
    }
    let generation = &fixture["active_generation"];
    let registration =
        verify_fresh_origin(backend, service, &manifest_path, &manifest, copy_manifest)?;
    let handoff = common::read_bound(backend, descriptor, "RustFS 移交结果")?;
    if Path::new(text(&handoff["copy_state"]["path"], "移交复制账本")?) != copy.join("state.json")
    {
        return Err("RustFS 已移交其他复制账本".into());
    }
    let observed = state::historical(copy, &handoff["copy_state"], true)?;
    let stopped = &handoff["evidence"]["rustfs"];
    let proof = common::read_bound(backend, stopped, "RustFS 移交整树收据")?;
    let last = observed["historical_attempts"]
        .as_u64()
        .and_then(|count| count.checked_sub(1))
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| observed["state"]["attempts"].get(index))
        .ok_or("RustFS 移交的复制账本前缀无关闭结果")?;
    let selected = history::handoff::selected(service, generation)?;
    if (require_open && fixture["closed"] != false)
        || value["manifest"] != common::binding(&manifest_path)?
        || last["stage"] != "seed-runtime"
        || last["mode"] != "close"
        || last["status"] != "passed"
        || last["result"] != handoff["seed_close"]
        || proof["tree"] != selected.tree
        || !selected.matches_redis(&handoff["evidence"]["redis"])?
        || (generation["kind"] == "initial"
            && proof["tree"]["process"] != request["previous"]["identity"])
        || proof["data_directory"] != request["data_directory"]
        || !same_storage(&selected.rustfs_request, request)
        || common::binding(&service.join("state.json"))? != current
        || common::binding(&copy.join("state.json"))? != observed["current"]
    {
        return Err("RustFS 重启的原代次、数据目录或移交账本不一致".into());
    }
    let successor = &fixture["retained_redis_successor"];
    let current_redis = if successor.is_null() {
        selected.redis_runtime["redis"].clone()
    } else {
        history::retained_redis::runtime(service, successor)?["redis"].clone()
    };
    Ok(Some(RustfsHandoff {
        binding: descriptor.clone(),
        service: service.to_owned(),
        state: current,
        stopped: stopped.clone(),
        registration,
        selected,
        completion: proof["completion"].clone(),
        redis_available: fixture["closed"] == false && fixture["external_recovery"].is_null(),
        current_redis,
    }))
}

fn same_storage(registered: &Value, request: &Value) -> bool {
    ["scope_id", "api_url", "console_url", "credential_files"]
        .iter()
        .all(|field| registered[*field] == request[*field])
        && ["path", "sha256"]
            .iter()
            .all(|field| registered["executable"][*field] == request["executable"][*field])
}

fn verify_fresh_origin(
    backend: &Path,
    service: &Path,
    manifest_path: &Path,
    manifest: &Value,
    copy_manifest: &Value,
) -> Result<Value> {
    let initial = common::bound_file(backend, &copy_manifest["initialized"], "接续的原初始化")?;
    let target = initial.parent().ok_or("接续的原初始化缺少目标目录")?;
    let workspace = target.parent().ok_or("接续的原初始化缺少登记目录")?;
    let path = common::common_file(
        backend,
        &workspace.join("registration.json"),
        "接续的原 fresh 登记",
    )?;
    let binding = common::binding(&path)?;
    let registration = common::read_bound(backend, &binding, "接续的原 fresh 登记")?;
    let origin = exact(
        &registration["storage_run"],
        &["path", "manifest", "state"],
        "接续的原夹具登记",
    )?;
    let frozen = crate::recovery::clone::native::resources::origin::initialized(
        backend,
        &copy_manifest["initialized"],
    )?;
    let review = &frozen.request["review"];
    if registration["format_version"] != 1
        || registration["kind"] != "devex-clone-fresh-target-registration"
        || registration["target_directory"] != json!(target)
        || registration["environment"] != copy_manifest["target_environment"]
        || frozen.request["side"] != "seed"
        || origin["path"] != json!(service)
        || origin["manifest"] != common::binding(manifest_path)?
        || manifest["review"]
            != json!({"path":review["path"],"bytes":review["bytes"],"sha256":review["sha256"]})
        || common::binding(&path)? != binding
    {
        return Err("RustFS 接续未绑定同一原初始化及原夹具登记".into());
    }
    let prefix = state::historical(service, &origin["state"], true)?;
    if prefix["historical_attempts"]
        .as_u64()
        .is_none_or(|number| number < 3)
        || common::binding(&path)? != binding
    {
        return Err("RustFS 接续缺少原夹具首代追加历史".into());
    }
    Ok(binding)
}

/// None 只表示摘要已核定的清单不是夹具服务清单。
pub(crate) fn resolve(
    backend: &Path,
    registration: &Value,
    effective: Option<&Value>,
    active: bool,
) -> Result<Option<Fixture>> {
    let registration_path = bound_file(backend, registration, "arm fresh 原登记", true)?;
    let fresh = json_io::read(&registration_path)?;
    let historical = exact(
        &fresh["storage_run"],
        &["path", "manifest", "state"],
        "历史 target_storage_run",
    )?;
    let run = PathBuf::from(text(&historical["path"], "arm 目标存储路径")?);
    validate_local_test_path(&run, backend, LocalTestPathKind::ExistingDirectory)?;
    let manifest_path = bound_file(backend, &historical["manifest"], "arm 目标存储清单", true)?;
    if manifest_path != run.join("manifest.json") {
        return Err("arm 目标存储清单不属于原运行目录".into());
    }
    let manifest = json_io::read(&manifest_path)?;
    if manifest["kind"] != "reference-fixture-service-run" {
        bound_file(backend, registration, "arm fresh 原登记", true)?;
        bound_file(backend, &historical["manifest"], "arm 目标存储清单", true)?;
        return Ok(None);
    }
    exact(
        &fresh,
        &[
            "format_version",
            "kind",
            "request",
            "environment",
            "storage_run",
            "target_directory",
        ],
        "arm fresh 原登记",
    )?;
    if fresh["format_version"] != 1
        || fresh["kind"] != "devex-clone-fresh-target-registration"
        || registration_path
            .file_name()
            .is_none_or(|name| name != "registration.json")
        || registration_path
            .parent()
            .map(|parent| parent.join("target"))
            .as_deref()
            != Some(Path::new(text(
                &fresh["target_directory"],
                "arm fresh 目标目录",
            )?))
    {
        return Err("arm 夹具代次必须绑定原 fresh 目标登记".into());
    }
    history::validate_manifest(&manifest)?;
    let observed = state::historical(&run, &historical["state"], true)?;
    let binding = select(
        &run,
        &historical["path"],
        &historical["manifest"],
        &observed,
        effective,
        active,
    )?;
    let fixture = Fixture {
        run,
        binding,
        current_state: observed["current"].clone(),
        registration: registration.clone(),
    };
    fixture.check(backend)?;
    Ok(Some(fixture))
}

fn select(
    run: &Path,
    path: &Value,
    manifest: &Value,
    observed: &Value,
    effective: Option<&Value>,
    active: bool,
) -> Result<Value> {
    let state = &observed["state"];
    if state["manifest"] != *manifest {
        return Err("arm 夹具账本与原清单不同".into());
    }
    let count = observed["historical_attempts"]
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .ok_or("arm 夹具历史长度无效")?;
    let tail = state::attempts(state)?
        .get(count..)
        .ok_or("arm 夹具历史越界")?;
    let current = history::validate(run, state, true, true)?;
    let registered = if tail.is_empty() {
        current["active_generation"].clone()
    } else {
        let mut prefix = state.clone();
        prefix["attempts"]
            .as_array_mut()
            .ok_or("arm 夹具历史无阶段列表")?
            .truncate(count);
        history::validate(run, &prefix, true, true)?["active_generation"].clone()
    };
    let generation = if let Some(effective) = effective {
        let fields = exact(
            effective,
            &["path", "manifest", "generation"],
            "arm 夹具有效代次",
        )?;
        if fields["path"] != *path || fields["manifest"] != *manifest {
            return Err("arm 夹具有效代次不属于原运行目录".into());
        }
        let generation = &fields["generation"];
        if generation != &registered
            && !tail.iter().any(|attempt| {
                history::is_published_generation(attempt) && attempt["result"] == *generation
            })
        {
            return Err("arm 夹具代次不是登记首选代次或合法后继".into());
        }
        generation
    } else {
        &current["active_generation"]
    };
    if (active || effective.is_none())
        && (current["closed"] != false
            || !current["external_recovery"].is_null()
            || !current["rustfs_handoff"].is_null()
            || generation != &current["active_generation"])
    {
        return Err("arm 夹具当前代次不可用或与原有效代次不同".into());
    }
    Ok(json!({"path":path,"manifest":manifest,"generation":generation}))
}
