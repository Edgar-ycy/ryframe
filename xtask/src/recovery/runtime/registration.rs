//! 在原控制锁内登记恢复目标的三端零进程状态。
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde_json::{Number, Value, json};

use super::{
    bind::{
        control::runtime_target,
        ownership::{Owner, control_root},
        validate_output,
    },
    dataset_authority::{
        configuration_registration, path,
        reads::{self, Window},
    },
    verify::same_path,
};
use crate::{
    Result,
    cli::RuntimeRegistrationOptions,
    local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path},
    recovery::{
        clone::native::{resources::common, target_verify::authority::require_closed},
        fixture_control::{git_root, portable_path},
        inputs::{
            RestoreChecks,
            bindings::with_completed_target,
            document::{self, Document},
            independent_b1::Verified,
            publish::publish_verified,
            reference::{self, CheckWorkOwner},
            target::TargetRequest,
            target_plan::{self, evidence::Frame, independent},
        },
        source::evidence::reference_workflow::with_begun_independent_target,
    },
};

const ROLES: [&str; 3] = ["api", "worker", "frontend"];

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    directory: PathBuf,
    configuration: configuration_registration::Source,
    receipt: Value,
    independent_b1: bool,
}

pub(super) fn run(root: &Path, options: &RuntimeRegistrationOptions) -> Result<Value> {
    let backend = backend_root(root)?;
    register(&backend, &options.output, |pass| {
        Snapshot::observe_for_register(&backend, options, pass)
    })
}

pub(super) fn backend_root(root: &Path) -> Result<PathBuf> {
    let backend = git_root(root, "恢复运行登记后端")?;
    if backend != portable_path(&root.canonicalize()?) {
        return Err("恢复运行登记后端必须是实际 Git 工作树根".into());
    }
    Ok(backend)
}

pub(super) fn verify_not_started(
    backend: &Path,
    reference: &Path,
    target: &Path,
    registration_path: &Path,
    registration: &Value,
) -> Result<()> {
    verify_not_started_with_checks(
        backend,
        reference,
        target,
        registration_path,
        registration,
        RestoreChecks::default(),
    )
}

pub(super) fn verify_not_started_with_checks(
    backend: &Path,
    reference: &Path,
    target: &Path,
    registration_path: &Path,
    registration: &Value,
    checks: RestoreChecks<'_>,
) -> Result<()> {
    Snapshot::observe(backend, reference, target, checks)?.verify_registered(
        backend,
        registration_path,
        registration,
    )
}

pub(super) fn verify_independent_not_started(
    backend: &Path,
    reference: &Document,
    target: &Document,
    registration: &Document,
    check_owner: &CheckWorkOwner<'_>,
    checks: RestoreChecks<'_>,
) -> Result<()> {
    if !reference::is_independent_b1(&reference.value) {
        return Err("独立 B1 开始登记必须使用原独立参考计划".into());
    }
    let frame = Frame::published(backend, reference, target.clone())?;
    let (evidence, _) = independent::verify_owned(backend, &frame, check_owner, checks)?;
    verify_independent_projection(
        backend,
        reference,
        target,
        registration,
        evidence.reference_plan(),
        &evidence.arm.target_request,
    )?;
    evidence.check()?;
    frame.check()
}

pub(super) fn verify_independent_status(
    backend: &Path,
    reference: &Document,
    target: &Document,
    registration: &Document,
) -> Result<()> {
    let work = path(&reference.value["reference_plan"]["work_dir"])?;
    validate_local_test_path(&work, backend, LocalTestPathKind::StateDirectory)?;
    let check = |evidence: &Verified<'_>| {
        verify_independent_projection(
            backend,
            reference,
            target,
            registration,
            evidence.reference_plan(),
            &evidence.arm.target_request,
        )
    };
    if missing(&work)? {
        let frame = Frame::published(backend, reference, target.clone())?;
        let (evidence, _) = independent::verify(backend, &frame, None)?;
        check(&evidence)?;
        evidence.check()?;
        return frame.check();
    }
    if missing(&work.join("restore-candidate.json"))? {
        return with_begun_independent_target(backend, reference, target, registration, check);
    }
    let (_, backup) = document::bound_file(backend, &target.value["backup_receipt"], "原正式备份")?;
    with_completed_target(
        backend,
        reference,
        target,
        &backup,
        |evidence, completed| {
            if document::binding(completed.registration()) != document::binding(registration) {
                return Err("已完成还原的原运行登记与本次状态观察不同".into());
            }
            check(evidence)
        },
    )
}

fn missing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            reads::optional(path)?;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

pub(in crate::recovery) fn verify_independent_projection(
    backend: &Path,
    reference: &Document,
    target: &Document,
    registration: &Document,
    plan: &Value,
    request: &TargetRequest,
) -> Result<()> {
    Snapshot::from_verified(backend, reference, target, plan, request, require_closed)?
        .verify_registered(backend, &registration.path, &registration.value)?;
    verify_runtime_observation(backend, plan, &target.value, &registration.value)
}

pub(super) fn verify_runtime_observation(
    backend: &Path,
    reference: &Value,
    target: &Value,
    registration: &Value,
) -> Result<()> {
    let (runtime, _) = runtime_target(reference, target)?;
    let (_, observed) = runtime_observation(backend, &runtime)?;
    if observed != registration["observation"]["runtime"] {
        return Err("恢复运行目录在三端口核验期间偏离原登记".into());
    }
    Ok(())
}

/// 仅运行登记使用。锁前只传递是否适配和原有观察结果，不传保护句柄。
enum RegisterPass {
    Before,
    Locked { protected: bool },
}

impl RegisterPass {
    fn observe<T>(
        self,
        selected: bool,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<(T, bool)> {
        let value = match self {
            Self::Before => registration_reads(selected, operation)?,
            Self::Locked { protected } if protected == selected => operation()?,
            Self::Locked { .. } => return Err("恢复运行登记在取锁期间切换了独立候选来源".into()),
        };
        Ok((value, selected))
    }
}

fn registration_reads<T>(protected: bool, operation: impl FnOnce() -> Result<T>) -> Result<T> {
    if protected {
        // 仅已发布、直建且三份来源一致的 r4 后继能选中本段。每次 independent::verify
        // 自行持有并终检导出，关系窗口由本次显式持有者独占。
        crate::recovery::fixture_control::successor::arm_input::with_registration_history(operation)
    } else {
        operation()
    }
}

#[cfg(windows)]
fn r4_candidate(reference: &Value, target: &Value) -> bool {
    const SCOPE: &str = "fixture-candidate-v1p14r4next";
    const RESULT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";
    reference::is_independent_b1(reference)
        && reference["reference_plan"]["target_side"] == "candidate"
        && reference["reference_plan"]["target"]["scope_id"] == SCOPE
        && reference["source_export"]["result"]["sha256"] == RESULT
        && target["target_side"] == "candidate"
        && target["product_plan"]["scope_id"] == SCOPE
        && target["format_version"] == 2
        && target["candidate_sources"].is_object()
}

fn register(
    backend: &Path,
    selected_output: &Path,
    observe: impl Fn(RegisterPass) -> Result<(Snapshot, bool)>,
) -> Result<Value> {
    let window = Window::direct()?;
    let result = (|| {
        let (before, protected) = observe(RegisterPass::Before)?;
        let output = validate_output(backend, selected_output)?;
        require_outside_runtime(&output, &before.directory)?;
        let configuration = configuration_registration::sidecar(&output)?;
        require_outside_runtime(&configuration, &before.directory)?;
        require_outside_runtime(&before.directory, &configuration)?;
        let control = control_root(backend)?;
        let digest = document::digest(&before.receipt["target_plan"]["sha256"], "目标计划摘要")?;
        Owner::with(&control, &format!("register:{digest}"), |owner| {
            // 锁前窗口已经完整关闭。锁内两次观察仍独立重建现场，仅共享本次 ARM 原件。
            let result = registration_reads(protected, || {
                register_locked(backend, &output, &before, owner, &window, &|| {
                    observe(RegisterPass::Locked { protected }).map(|(snapshot, _)| snapshot)
                })
            });
            window.finish(result)
        })
    })();
    window.finish(result)
}

fn register_locked(
    backend: &Path,
    output: &Path,
    before: &Snapshot,
    owner: &Owner,
    window: &Window,
    observe: &impl Fn() -> Result<Snapshot>,
) -> Result<Value> {
    owner.check()?;
    if before.independent_b1 {
        // 私有侧件同样是写入。保持原资料和两个原预留路径已核验的缺席。
        window.finish(Ok(()))?;
        owner.check()?;
    }
    let environment = before.configuration.publish(backend, output)?;
    let mut receipt = before.receipt.clone();
    receipt["runtime_environment"] = environment.clone();
    let mut published = false;
    publish_verified(output, &receipt, || {
        owner.check()?;
        let current = observe().map_err(|error| -> Box<dyn std::error::Error> {
            if published {
                format!("恢复运行登记发布后复核失败，保留登记文件：{error}").into()
            } else {
                error
            }
        })?;
        owner.check()?;
        if current != *before {
            return Ok(false);
        }
        configuration_registration::verify(backend, output, &environment, &current.configuration)?;
        if !published {
            if validate_output(backend, output)? != output {
                return Err("恢复运行登记输出路径在持锁期间发生变化".into());
            }
            published = true;
        }
        window.finish(Ok(true))
    })?;
    let current = document::read(output, backend, "恢复运行登记")?;
    if current.raw != document::canonical_bytes(&receipt)? {
        return Err("恢复运行登记发布后字节变化，保留现场".into());
    }
    owner.check()?;
    Ok(json!({
        "status":"runtime_registered_not_started",
        "registration":document::binding(&current),
    }))
}

impl Snapshot {
    fn verify_registered(
        mut self,
        backend: &Path,
        registration_path: &Path,
        registration: &Value,
    ) -> Result<()> {
        let environment = &registration["runtime_environment"];
        self.receipt["runtime_environment"] = environment.clone();
        if self.receipt != *registration {
            return Err("fresh target 运行目录或三端口不再保持登记的零进程状态".into());
        }
        configuration_registration::verify(
            backend,
            registration_path,
            environment,
            &self.configuration,
        )
    }

    fn observe(
        backend: &Path,
        reference: &Path,
        target: &Path,
        checks: RestoreChecks<'_>,
    ) -> Result<Self> {
        let reference_path = protocol_path(reference)?;
        let reference = document::read(&reference_path, backend, "参考恢复计划")?;
        Self::observe_ordinary(backend, reference, target, checks)
    }

    fn observe_for_register(
        backend: &Path,
        options: &RuntimeRegistrationOptions,
        pass: RegisterPass,
    ) -> Result<(Self, bool)> {
        let reference_path = protocol_path(&options.plan)?;
        let reference = document::read(&reference_path, backend, "参考恢复计划")?;
        if !reference::is_independent_b1(&reference.value) {
            return pass.observe(false, || {
                Self::observe_ordinary(
                    backend,
                    reference,
                    &options.target_plan,
                    RestoreChecks::default(),
                )
            });
        }
        let target_path = protocol_path(&options.target_plan)?;
        let target = document::read(&target_path, backend, "正式恢复目标计划")?;
        let frame = Frame::published(backend, &reference, target)?;
        // 先按三份原件核对同一正式导出。完整投影、目录、零进程和配置仍在每次观察内验证。
        #[cfg(windows)]
        let selected = frame
            .target
            .as_ref()
            .is_some_and(|target| r4_candidate(&reference.value, &target.value))
            && independent::export_descriptor(&frame)?.is_some();
        #[cfg(not(windows))]
        let selected = false;
        pass.observe(selected, || {
            let (evidence, _) = independent::verify(backend, &frame, None)?;
            let sidecar = configuration_registration::sidecar(&options.output)?;
            independent::registration_paths(&evidence, &frame, &options.output, &sidecar)?;
            let target = frame
                .target
                .as_ref()
                .ok_or("独立 B1 登记缺少原正式目标计划")?;
            let observed = Self::from_verified(
                backend,
                &reference,
                target,
                evidence.reference_plan(),
                &evidence.arm.target_request,
                require_closed,
            )?;
            evidence.check()?;
            frame.check()?;
            Ok(observed)
        })
    }

    fn observe_ordinary(
        backend: &Path,
        reference: Document,
        target: &Path,
        checks: RestoreChecks<'_>,
    ) -> Result<Self> {
        let target_path = protocol_path(target)?;
        let target = document::read(&target_path, backend, "正式恢复目标计划")?;
        let (chain, verified, _) =
            target_plan::verify_with_checks(backend, reference, &target.path, checks)?;
        if verified != target.value {
            return Err("正式恢复目标计划核验结果与登记文件不同".into());
        }
        Self::from_verified(
            backend,
            &chain.reference,
            &target,
            &chain.reference.value,
            &chain.arm.target,
            require_closed,
        )
    }

    fn from_verified(
        backend: &Path,
        reference: &Document,
        target: &Document,
        reference_plan: &Value,
        target_request: &TargetRequest,
        observe_port: impl Fn(&str) -> Result<()>,
    ) -> Result<Self> {
        let (runtime, endpoints) = runtime_target(reference_plan, &target.value)?;
        let (directory, runtime) = runtime_observation(backend, &runtime)?;
        let ports_idle = closed_roles(&endpoints, observe_port)?;
        reference.assert_unchanged()?;
        target.assert_unchanged()?;
        Ok(Self {
            directory,
            configuration: configuration_registration::Source::from_target(target_request)?,
            receipt: json!({
                "format_version":2, "kind":"restore-runtime-registration",
                "reference_plan":document::binding(reference),
                "target_plan":document::binding(target),
                "observation":{"runtime":runtime,"ports_idle":ports_idle},
                "remote_writes":0,
            }),
            independent_b1: reference::is_independent_b1(&reference.value),
        })
    }
}

pub(super) fn closed_roles(
    endpoints: &Value,
    require_closed: impl Fn(&str) -> Result<()>,
) -> Result<[&'static str; 3]> {
    for role in ROLES {
        require_closed(document::text(&endpoints[role], "恢复运行角色端点")?)?;
    }
    Ok(ROLES)
}

fn require_outside_runtime(output: &Path, directory: &Path) -> Result<()> {
    if output
        .ancestors()
        .any(|ancestor| same_path(ancestor, directory))
    {
        return Err("恢复运行登记不能写入需要证明为空的目标运行目录".into());
    }
    Ok(())
}

pub(super) fn runtime_observation(backend: &Path, runtime: &Path) -> Result<(PathBuf, Value)> {
    validate_local_test_path(runtime, backend, LocalTestPathKind::StateDirectory)?;
    let anchor = nearest_anchor(runtime)?;
    let exists = anchor == runtime;
    let before = directory_identity(anchor)?;
    let mut directory = portable_path(&anchor.canonicalize()?);
    if exists {
        if fs::read_dir(anchor)?.next().transpose()?.is_some() {
            return Err("fresh target 运行目录已出现 lifecycle、launch、进程树或未知文件".into());
        }
    } else {
        directory.push(runtime.strip_prefix(anchor)?);
    }
    validate_local_test_path(runtime, backend, LocalTestPathKind::StateDirectory)?;
    if nearest_anchor(runtime)? != anchor || directory_identity(anchor)? != before {
        return Err("fresh target 运行目录状态或身份在观察期间发生变化".into());
    }
    Ok((
        directory,
        json!({
            "exists":exists, "entries":[],
            "anchor":{"path":protocol_path(anchor)?, "device":before.0,
                "inode":before.1, "created_ns":time_number(before.2)?},
        }),
    ))
}

fn nearest_anchor(runtime: &Path) -> Result<&Path> {
    for path in runtime.ancestors() {
        match fs::symlink_metadata(path) {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err("fresh target 运行目录没有可信现有父目录".into())
}

fn directory_identity(path: &Path) -> Result<(u64, u64, i128)> {
    validate_absolute_path(path, LocalTestPathKind::ExistingDirectory)?;
    let metadata = fs::symlink_metadata(path)?;
    let (device, inode) = common::device_inode_for(path, &metadata)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // 与 Windows Python stat 的目录创建时间采用同一 Unix 纳秒纪元。
        let created = i128::from(metadata.creation_time()) * 100 - 11_644_473_600_000_000_000;
        Ok((device, inode, created))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let changed =
            i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec());
        Ok((device, inode, changed))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (device, inode);
        Err("当前平台无法核验恢复运行目录的时间身份".into())
    }
}

fn time_number(nanoseconds: i128) -> Result<Number> {
    if let Ok(value) = i64::try_from(nanoseconds) {
        return Ok(Number::from(value));
    }
    let value = u64::try_from(nanoseconds).map_err(|_| "恢复运行目录时间身份超出 JSON 整数范围")?;
    Ok(Number::from(value))
}

pub(super) fn protocol_path(path: &Path) -> Result<PathBuf> {
    let text = path.to_str().ok_or("恢复运行登记路径必须为 UTF-8")?;
    #[cfg(windows)]
    let text = text.replace('/', "\\");
    Ok(PathBuf::from(text))
}

#[cfg(test)]
#[path = "../../../tests/unit/recovery/runtime/registration.rs"]
mod tests;
