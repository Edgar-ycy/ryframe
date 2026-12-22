//! 在原运行登记锁内确认恢复目标仍保持三端零进程状态。
#[cfg(windows)]
#[path = "restore_guard/interrupted.rs"]
pub(in crate::recovery) mod interrupted;

use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{
    bind::ownership::{Owner, control_root},
    dataset_authority::{inputs::Inputs, reads::Window, registration::read_binding},
    registration,
};
use crate::recovery::{
    clone::native::{
        cache::handoff::locks::{Storage, registered_target},
        export::frozen::HeldPayloads,
        lifecycle::state,
    },
    inputs::{backup::direct, bindings::with_completed_target, independent_b1::Verified},
    source::evidence::reference_workflow::CompletedIndependentRestore,
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::inputs::{
        RestoreChecks,
        document::{self, Document},
        reference::CheckWorkOwner,
    },
};

/// 检查点只在持有同一恢复控制 owner 的正文中可用。写入期间可传入已持有的备份产物和维护来源。
pub(in crate::recovery) fn registered_stopped_runtime<T>(
    backend: &Path,
    registration_path: &Path,
    target_binding: &Value,
    body: impl FnOnce(&dyn Fn(RestoreChecks<'_>) -> Result<Value>) -> Result<T>,
) -> Result<T> {
    let backend = registration::backend_root(backend)?;
    let mut inputs = Inputs::new(&backend);
    let bound = Bound::read(&backend, registration_path, target_binding, &mut inputs)?;
    bound.check(&backend, &inputs, None, RestoreChecks::default())?;
    let control = control_root(&backend)?;
    with_checked_owner(
        &control,
        &bound.binding,
        |owner, checks| bound.check(&backend, &inputs, Some(owner), checks),
        |_, checkpoint| body(checkpoint),
    )
}

/// 独立 B1 在同一目录归属及运行控制锁内核验停机，写入检查点可复用已持有的原件。
pub(in crate::recovery) fn registered_stopped_independent_runtime<T>(
    backend: &Path,
    registration_path: &Path,
    target_binding: &Value,
    check_work_owner: &CheckWorkOwner<'_>,
    body: impl FnOnce(&dyn Fn(RestoreChecks<'_>) -> Result<Value>) -> Result<T>,
) -> Result<T> {
    with_independent_entry(
        backend,
        registration_path,
        target_binding,
        check_work_owner,
        #[cfg(windows)]
        None,
        |_, checkpoint, _| body(checkpoint),
    )
}

/// 仅供同一运行锁内的独立复制正文入场时借用首检绑定。后续观察和写入须逐次重新核验。
pub(in crate::recovery) fn with_independent_entry<T>(
    backend: &Path,
    registration_path: &Path,
    target_binding: &Value,
    check_work_owner: &CheckWorkOwner<'_>,
    #[cfg(windows)] retained: Option<&HeldPayloads>,
    body: impl FnOnce(
        &Value,
        &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
        Option<&HeldPayloads>,
    ) -> Result<T>,
) -> Result<T> {
    with_session_entry(
        backend,
        registration_path,
        target_binding,
        check_work_owner,
        #[cfg(windows)]
        retained,
        #[cfg(windows)]
        || {},
        body,
    )
}

// 接管只表示终检责任转移。窗口拒绝、原件失败和终检完成由结果区分，均不重试。
pub(in crate::recovery) fn with_session_entry<T>(
    backend: &Path,
    registration_path: &Path,
    target_binding: &Value,
    check_work_owner: &CheckWorkOwner<'_>,
    #[cfg(windows)] retained: Option<&HeldPayloads>,
    #[cfg(windows)] delegate_end: impl FnOnce(),
    body: impl FnOnce(
        &Value,
        &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
        Option<&HeldPayloads>,
    ) -> Result<T>,
) -> Result<T> {
    let backend = registration::backend_root(backend)?;
    let mut inputs = Inputs::new(&backend);
    let bound = Bound::read(&backend, registration_path, target_binding, &mut inputs)?;
    let run = |export: Option<&HeldPayloads>| {
        bound.check_independent(
            &backend,
            &inputs,
            None,
            check_work_owner,
            RestoreChecks {
                export,
                ..Default::default()
            },
        )?;
        let control = control_root(&backend)?;
        with_checked_owner(
            &control,
            &bound.binding,
            |owner, checks| {
                // 存储锁内已有更窄的完整写入窗口时，仍用其原件。
                let checks = RestoreChecks {
                    export: checks.export.or(export),
                    ..checks
                };
                bound.check_independent(&backend, &inputs, Some(owner), check_work_owner, checks)
            },
            |entry, checkpoint| body(entry, checkpoint, export),
        )
    };
    #[cfg(windows)]
    if retained.is_some()
        || crate::recovery::inputs::backup::direct::is_direct(
            &bound.reference.value["source_export"],
        )
    {
        use crate::recovery::inputs::target_plan::{evidence::Frame, independent};
        let plan = &bound.reference.value["reference_plan"];
        let work = super::dataset_authority::path(&plan["work_dir"])?;
        let owner = || check_work_owner(&work, plan);
        if let Some(held) = retained {
            // 重新从当前登记和目标取三方导出描述，不允许借用失败时另开原件。
            return borrowed_entry(
                owner,
                || {
                    let frame = Frame::published(&backend, &bound.reference, bound.target.clone())?;
                    frame.check()?;
                    let window = Window::direct()?;
                    let verified = (|| {
                        let descriptor = independent::export_descriptor(&frame)?
                            .ok_or("借用来源导出必须重验原直建候选目标")?;
                        crate::recovery::clone::native::export::frozen::verify_with_payloads(
                            &backend,
                            descriptor,
                            Some(held),
                        )
                        .map(drop)
                    })();
                    window.finish(verified)?;
                    Ok(frame)
                },
                || run(Some(held)),
                || {
                    delegate_end();
                    finish_session_export(|| held.check_end())
                },
                Frame::check,
            );
        }
        owner()?;
        let frame = Frame::published(&backend, &bound.reference, bound.target.clone())?;
        frame.check()?;
        let window = Window::direct()?;
        let held = match independent::hold_export(&backend, &frame) {
            Ok(held) => held,
            Err(error) => return window.finish(Err(error)),
        };
        let before = window.finish(Ok(()));
        drop(window);
        if let Some(held) = held {
            return checked_interval(
                || {
                    before
                        .and_then(|()| owner())
                        .and_then(|()| run(Some(&held)))
                },
                || {
                    let end = Window::direct()?;
                    let checked = end.finish(held.check_end());
                    checked.and(frame.check()).and(owner())
                },
            );
        }
        before?;
    }
    run(None)
}

// 保留原始错误类型，供中断会话逐项脱敏。正常调用者仍收到完整的错误链。
#[cfg(windows)]
#[derive(Debug)]
pub(in crate::recovery) struct TerminalFailure {
    pub(in crate::recovery) first: Option<Box<dyn Error>>,
    pub(in crate::recovery) label: &'static str,
    pub(in crate::recovery) cause: Box<dyn Error>,
}

#[cfg(windows)]
impl fmt::Display for TerminalFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(first) = &self.first {
            write!(formatter, "{first}；")?;
        }
        write!(formatter, "{}：{}", self.label, self.cause)
    }
}

#[cfg(windows)]
impl Error for TerminalFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.first.as_deref().unwrap_or(self.cause.as_ref()))
    }
}

#[cfg(windows)]
pub(in crate::recovery) fn finish_session_export(check: impl FnOnce() -> Result<()>) -> Result<()> {
    let failure = |label: &'static str, cause: Box<dyn Error>| -> Box<dyn Error> {
        TerminalFailure {
            first: None,
            label,
            cause,
        }
        .into()
    };
    let window =
        Window::direct().map_err(|error| failure("持有导出终检未执行，读取窗口打开失败", error))?;
    let result = check().map_err(|error| failure("持有导出终检执行失败", error));
    let label = if result.is_ok() {
        "持有导出原件已核对，读取窗口终检失败"
    } else {
        "读取窗口终检失败"
    };
    // 分别保留原件和窗口的错误，避免窗口终检把两项合并成无法脱敏的字符串。
    checked_interval(
        || result,
        || window.finish(Ok(())).map_err(|error| failure(label, error)),
    )
}

#[cfg(windows)]
pub(in crate::recovery) fn borrowed_entry<F, T>(
    owner: impl Fn() -> Result<()>,
    verify: impl FnOnce() -> Result<F>,
    run: impl FnOnce() -> Result<T>,
    finish: impl FnOnce() -> Result<()>,
    check_frame: impl FnOnce(&F) -> Result<()>,
) -> Result<T> {
    let frame = match owner().and_then(|()| verify()) {
        Ok(frame) => frame,
        Err(error) => return checked_interval(|| Err(error), || checked_interval(finish, owner)),
    };
    checked_interval(
        || owner().and_then(|()| run()),
        || checked_interval(|| checked_interval(finish, || check_frame(&frame)), &owner),
    )
}

#[cfg(windows)]
fn checked_interval<T>(
    run: impl FnOnce() -> Result<T>,
    after: impl FnOnce() -> Result<()>,
) -> Result<T> {
    match (run(), after()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(TerminalFailure {
            first: Some(error),
            label: "恢复工作目录或导出终检也失败",
            cause: after,
        }
        .into()),
    }
}

/// 只观察旧正式候选。回调不可嵌套读取窗口，也不在原恢复目录内发布新文件。
pub(in crate::recovery) fn with_completed_candidate<T>(
    backend: &Path,
    registration_path: &Path,
    visit: impl FnOnce(
        &Verified<'_>,
        &CompletedIndependentRestore<'_>,
        &dyn Fn() -> Result<()>,
    ) -> Result<T>,
) -> Result<T> {
    with_completed_storage(
        backend,
        registration_path,
        CopyUse::Recovery,
        |verified, completed, _, check| visit(verified, completed, check),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum CopyUse {
    Recovery,
    Measurement,
}

pub(in crate::recovery) fn with_completed_measurement<T>(
    backend: &Path,
    registration_path: &Path,
    visit: impl FnOnce(
        &Verified<'_>,
        &CompletedIndependentRestore<'_>,
        &Storage,
        &dyn Fn() -> Result<()>,
    ) -> Result<T>,
) -> Result<T> {
    with_completed_storage(backend, registration_path, CopyUse::Measurement, visit)
}

fn with_completed_storage<T>(
    backend: &Path,
    registration_path: &Path,
    purpose: CopyUse,
    visit: impl FnOnce(
        &Verified<'_>,
        &CompletedIndependentRestore<'_>,
        &Storage,
        &dyn Fn() -> Result<()>,
    ) -> Result<T>,
) -> Result<T> {
    let backend = registration::backend_root(backend)?;
    let mut inputs = Inputs::new(&backend);
    let path = registration::protocol_path(registration_path)?;
    validate_local_test_path(&path, &backend, LocalTestPathKind::ExistingFile)?;
    let registration = inputs.read(&path)?;
    let bound = Bound::read(
        &backend,
        &path,
        &registration.value["target_plan"],
        &mut inputs,
    )?;
    let backup = inputs.bound(&bound.target.value["backup_receipt"])?;
    let observe = CompletedCandidate {
        purpose,
        backend: &backend,
        inputs: &inputs,
        bound: &bound,
        backup: &backup,
    };
    // 先证明旧复制完整封口且原工作锁已释放，再使用该次 ARM 给出的唯一存储。
    let original = observe.read(None, |verified, completed, _| {
        CandidateOrigin::from_verified(&backend, verified, completed, purpose)
    })?;
    let operation = format!(
        "restore:{}:{}",
        bound.registration.sha256(),
        bound.target.sha256()
    );
    Owner::with(&control_root(&backend)?, &operation, |owner| {
        owner.check()?;
        inputs.finish(Ok(()))?;
        let storage = Storage::acquire_independent_target(
            &backend,
            &original.work,
            &original.registration,
            &original.generation,
        )?;
        let locks = Some((owner, &storage, &original));
        let result = observe.read(locks, |e, c, check| visit(e, c, &storage, check));
        // 即使观察失败，仍在同一对锁下重开完整窗口，复核原件与动态现场。
        let after = observe.read(locks, |_, _, _| Ok(()));
        storage.finish(finish_candidate(result, after))
    })
}

fn finish_candidate<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(format!("{error}；已完成候选终检也失败：{after}").into()),
    }
}

#[derive(PartialEq)]
struct CandidateOrigin {
    work: PathBuf,
    registration: Value,
    generation: Value,
    observation: Value,
}

impl CandidateOrigin {
    fn from_verified(
        backend: &Path,
        evidence: &Verified<'_>,
        completed: &CompletedIndependentRestore<'_>,
        purpose: CopyUse,
    ) -> Result<Self> {
        let arm = &evidence.arm;
        let target = arm.observed_target();
        let export = arm.source_export();
        if purpose == CopyUse::Measurement {
            crate::recovery::inputs::measurement::require_target(backend, evidence)?;
            return Ok(Self {
                work: super::dataset_authority::path(&evidence.reference_plan()["work_dir"])?,
                registration: target.registration.clone(),
                generation: target.generation.clone(),
                observation: completed.completion_observation()?,
            });
        }
        // ARM 读取已按类型重验 CandidateRecovery 与关系，测量请求不能携带该绑定。
        if !direct::is_direct(export)
            || target.side != "candidate"
            || !arm.target_request.document.value["candidate_relationship"].is_object()
        {
            return Err("超时观察只接受已绑定正式关系的直建候选".into());
        }
        let run = registered_target(backend, &target.registration, &target.generation)?;
        let root = run.join("candidate-source-export");
        let result = document::binding_shape(&export["result"], "候选原导出结果")?;
        if result.path != state::result_path(&root, 1)
            && result.path != state::result_path(&root.join("resumed"), 1)
        {
            return Err("正式候选原导出与旧目标未共用同一存储账本".into());
        }
        Ok(Self {
            work: super::dataset_authority::path(&evidence.reference_plan()["work_dir"])?,
            registration: target.registration.clone(),
            generation: target.generation.clone(),
            observation: completed.completion_observation()?,
        })
    }
}

struct CompletedCandidate<'a> {
    purpose: CopyUse,
    backend: &'a Path,
    inputs: &'a Inputs,
    bound: &'a Bound,
    backup: &'a Document,
}

impl CompletedCandidate<'_> {
    fn read<T>(
        &self,
        locks: Option<(&Owner, &Storage, &CandidateOrigin)>,
        visit: impl FnOnce(
            &Verified<'_>,
            &CompletedIndependentRestore<'_>,
            &dyn Fn() -> Result<()>,
        ) -> Result<T>,
    ) -> Result<T> {
        let check = || {
            if let Some((owner, storage, _)) = locks {
                owner.check()?;
                storage.check()?;
            }
            self.inputs.finish(Ok(()))
        };
        check()?;
        let window = Window::direct()?;
        let bound = self.bound;
        let result = with_completed_target(
            self.backend,
            &bound.reference,
            &bound.target,
            self.backup,
            |evidence, completed| {
                if document::binding(completed.registration()) != bound.binding["registration"] {
                    return Err("候选完成收据与指定原运行登记不同".into());
                }
                if let Some((_, _, original)) = locks
                    && CandidateOrigin::from_verified(
                        self.backend,
                        evidence,
                        completed,
                        self.purpose,
                    )? != *original
                {
                    return Err("候选原完成收据或共享存储在取锁期间变化".into());
                }
                let checkpoint = || {
                    check()?;
                    if let Some((_, _, original)) = locks {
                        completed.check_work(&original.work, evidence.reference_plan())?;
                    }
                    registration::verify_independent_projection(
                        self.backend,
                        &bound.reference,
                        &bound.target,
                        &bound.registration,
                        evidence.reference_plan(),
                        &evidence.arm.target_request,
                    )?;
                    check()
                };
                checkpoint()?;
                visit(evidence, completed, &checkpoint)
            },
        );
        let result = match locks {
            Some((owner, _, _)) => window.finish_runtime_owner(owner, result),
            None => window.finish(result),
        };
        drop(window);
        finish_candidate(result, check())
    }
}

struct Bound {
    registration: Document,
    reference: Document,
    target: Document,
    binding: Value,
}

impl Bound {
    fn read(
        backend: &Path,
        registration_path: &Path,
        target_binding: &Value,
        inputs: &mut Inputs,
    ) -> Result<Self> {
        let registration_path = registration::protocol_path(registration_path)?;
        validate_local_test_path(&registration_path, backend, LocalTestPathKind::ExistingFile)?;
        let registration = inputs.read(&registration_path)?;
        let target = inputs.bound(target_binding)?;
        let binding = json!({
            "registration":document::binding(&registration),
            "target_plan":target_binding,
        });
        let reference = read_binding(inputs, &binding, &target, &registration)?;
        Ok(Self {
            registration,
            reference,
            target,
            binding,
        })
    }

    fn check(
        &self,
        backend: &Path,
        inputs: &Inputs,
        owner: Option<&Owner>,
        checks: RestoreChecks<'_>,
    ) -> Result<()> {
        self.check_with(inputs, owner, || {
            registration::verify_not_started_with_checks(
                backend,
                &self.reference.path,
                &self.target.path,
                &self.registration.path,
                &self.registration.value,
                checks,
            )?;
            registration::verify_runtime_observation(
                backend,
                &self.reference.value,
                &self.target.value,
                &self.registration.value,
            )
        })
    }

    fn check_independent(
        &self,
        backend: &Path,
        inputs: &Inputs,
        owner: Option<&Owner>,
        check_work_owner: &CheckWorkOwner<'_>,
        checks: RestoreChecks<'_>,
    ) -> Result<()> {
        self.check_with(inputs, owner, || {
            registration::verify_independent_not_started(
                backend,
                &self.reference,
                &self.target,
                &self.registration,
                check_work_owner,
                checks,
            )
        })
    }

    fn check_with(
        &self,
        inputs: &Inputs,
        owner: Option<&Owner>,
        verify: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        // 每次只保护本次观测的文件，恢复正文可独占发布自己的阶段证据。
        let window = Window::direct()?;
        let result = (|| {
            if let Some(owner) = owner {
                owner.check()?;
            }
            inputs.finish(Ok(()))?;
            verify()?;
            inputs.finish(Ok(()))
        })();
        match owner {
            Some(owner) => window.finish_runtime_owner(owner, result),
            None => window.finish(result),
        }
    }
}

fn with_checked_owner<T>(
    control: &Path,
    binding: &Value,
    verify: impl Fn(&Owner, RestoreChecks<'_>) -> Result<()>,
    body: impl FnOnce(&Value, &dyn Fn(RestoreChecks<'_>) -> Result<Value>) -> Result<T>,
) -> Result<T> {
    let registration = document::digest(&binding["registration"]["sha256"], "运行登记摘要")?;
    let target = document::digest(&binding["target_plan"]["sha256"], "目标计划摘要")?;
    Owner::with(
        control,
        &format!("restore:{registration}:{target}"),
        |owner| {
            let checkpoint = |checks: RestoreChecks<'_>| {
                verify(owner, checks)?;
                Ok(binding.clone())
            };
            let entry = checkpoint(RestoreChecks::default())?;
            let result = body(&entry, &checkpoint);
            let checked = checkpoint(RestoreChecks::default());
            match (result, checked) {
                (Ok(value), Ok(_)) => Ok(value),
                (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(error),
                (Err(cause), Err(_)) => Err(AfterFailure { cause }.into()),
            }
        },
    )
}

#[cfg(any(windows, test))]
pub(crate) fn with_observation_owner<T>(
    control: &Path,
    binding: &Value,
    verify: impl Fn() -> Result<()>,
    body: impl FnOnce(&dyn Fn() -> Result<Value>) -> Result<T>,
) -> Result<T> {
    with_checked_owner(
        control,
        binding,
        |owner, _| {
            owner.check()?;
            verify()
        },
        |_, checkpoint| body(&|| checkpoint(RestoreChecks::default())),
    )
}

#[derive(Debug)]
struct AfterFailure {
    cause: Box<dyn Error>,
}

impl fmt::Display for AfterFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}；恢复失败后原登记或零进程状态复核也失败，保留现场",
            self.cause
        )
    }
}

impl Error for AfterFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/recovery/runtime/restore_guard.rs"]
mod tests;
