//! 用同一独立 B1 开始登记的运行记录，在原工作目录持新锁完成外部恢复。
use std::path::Path;

use serde_json::{Map, Value, json};

use super::super::local::OwnedWork;
use super::{
    CopyInputs, Execution, ReferenceTarget, Result, Scope, Stage, Storage,
    begin::{ApplySnapshot, PendingApply},
    combine, document, finish,
    inputs::{self, RegisteredSelection},
    model, path, receipts,
};
use crate::recovery::{
    clone::native::export::frozen::HeldPayloads,
    inputs::{RestoreChecks, inventory::HeldArtifacts},
    runtime::restore_guard::with_independent_entry,
};

#[cfg(any(windows, test))]
#[path = "checkpoints.rs"]
pub(super) mod checkpoints;

pub(super) fn run(backend: &Path, request: &Value) -> Result<Value> {
    let selection = RegisteredSelection::read(backend, request)?;
    let pending = PendingApply::read(backend, request, selection)?;
    let claim = pending.claim(backend)?;
    #[cfg(windows)]
    let mut retained = None;
    let snapshot = pending.verify(
        backend,
        request,
        &claim,
        #[cfg(windows)]
        Some(&mut retained),
    )?;
    let plan = snapshot.plan();
    let work = path(&plan["work_dir"])?;
    let output = inputs::output(backend, plan, &snapshot.target().value, snapshot.root())?;
    let owner = |selected: &Path, reference: &Value| claim.check(selected, reference);
    let check_owner = || owner(work, plan);
    check_owner()?;
    snapshot.assert_unchanged()?;
    let started = receipts::start(&json!({
        "plan":plan,"command":"restore","copy_id":null,"root":snapshot.root(),
        "receipt":output,"bindings":snapshot.bindings(),
    }))?;
    let stage = Stage {
        backend,
        work,
        check_owner: &check_owner,
        started: &started,
    };
    let mut evidence = Map::new();
    let result = with_independent_entry(
        backend,
        &snapshot.registration().path,
        &document::binding(snapshot.target()),
        &owner,
        #[cfg(windows)]
        retained.as_ref(),
        |runtime, checkpoint, export| {
            execute(
                &stage,
                request,
                &WriteInputs {
                    snapshot: &snapshot,
                    export,
                },
                &claim,
                runtime,
                checkpoint,
                &mut evidence,
            )
        },
    );
    check_owner()?;
    finish(&started, result, evidence)
}

struct WriteInputs<'a> {
    snapshot: &'a ApplySnapshot,
    export: Option<&'a HeldPayloads>,
}

fn execute(
    stage: &Stage<'_>,
    request: &Value,
    inputs: &WriteInputs<'_>,
    claim: &OwnedWork,
    runtime: &Value,
    checkpoint: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
    evidence: &mut Map<String, Value>,
) -> Result<Value> {
    let snapshot = inputs.snapshot;
    snapshot.check_runtime(runtime)?;
    stage.check()?;
    let plan = snapshot.plan();
    let manifest = snapshot.manifest();
    let tasks = model::resources(&json!({
        "plan":plan,"root":snapshot.root(),"manifest":manifest.value,
    }))?;
    let scope = Scope::load(stage.backend, snapshot.build_bridges(), &[])?;
    let binding = snapshot.binding();
    #[cfg(windows)]
    let source_storage = {
        use crate::recovery::clone::native::{
            cache::handoff::locks::registered_target, export::candidate_direct::RestoreWindow,
        };
        let target = registered_target(stage.backend, &binding.registration, &binding.generation)?;
        RestoreWindow::claim_independent_source(
            stage.backend,
            stage.work,
            &target,
            snapshot.candidate(),
        )?
    };
    let storage = Storage::acquire_independent_target(
        stage.backend,
        stage.work,
        &binding.registration,
        &binding.generation,
    );
    #[cfg(windows)]
    let storage = match storage {
        Ok(value) => value,
        Err(error) => {
            return match source_storage {
                Some(held) => held.finish(Err(error)),
                None => Err(error),
            };
        }
    };
    #[cfg(not(windows))]
    let storage = storage?;
    let result = (|| {
        let target = ReferenceTarget::open_independent(
            stage.backend,
            binding.clone(),
            &storage,
            stage.work,
            &scope,
        )?;
        let window = Execution {
            stage,
            inputs: CopyInputs {
                plan,
                root: snapshot.root(),
                target: snapshot.target(),
                manifest,
            },
            check_inputs: &|| snapshot.checkpoint(),
            target: &target,
            scope: &scope,
        };
        #[cfg(windows)]
        let history =
            crate::recovery::clone::native::export::candidate_direct::RestoreWindow::open(
                stage.backend,
                stage.work,
                &storage,
                source_storage.as_ref(),
                snapshot.candidate(),
            )?;
        #[cfg(windows)]
        let observations = checkpoints::Checkpoints::new("independent-image");
        #[cfg(windows)]
        let writes = checkpoints::Checkpoints::new("independent-restore");
        let guarded = |requested: RestoreChecks<'_>, held: RestoreChecks<'_>| {
            #[cfg(windows)]
            if let Some(history) = &history
                && held.export.is_some()
            {
                let phase = if requested.export.is_some() {
                    &writes
                } else {
                    &observations
                };
                return phase.check(
                    || {
                        checkpoint(RestoreChecks {
                            projection: None,
                            ..requested
                        })
                    },
                    || {
                        let check_source =
                            || source_storage.as_ref().map_or(Ok(()), Storage::check);
                        check_source()?;
                        let observed = history.checkpoint(|| match held.source {
                            Some(source) => source.with_restore_checkpoint(|| {
                                let target = snapshot.target_request();
                                if let Some(projection) = held.projection
                                    && target.document.value["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
                                {
                                    use crate::recovery::fixture_control::environment::SuccessorConfiguration;
                                    return SuccessorConfiguration::with_restore_maintenance(
                                        stage.backend, target, projection, &storage, || checkpoint(held),
                                    );
                                }
                                checkpoint(held)
                            }),
                            None => checkpoint(held),
                        });
                        combine(observed, check_source())
                    },
                );
            }
            let _ = held;
            checkpoint(requested)
        };
        let result = run_writes(
            &window,
            &tasks,
            inputs,
            #[cfg(windows)]
            history.as_ref().map(|_| &storage),
            &guarded,
            evidence,
            || snapshot.check_final(stage.backend, request, claim),
        );
        #[cfg(windows)]
        let result = combine(
            result,
            history.as_ref().map_or(Ok(()), |held| held.finish()),
        );
        result?;
        model::restore_result(&json!({
            "record":snapshot.record().value,"bindings":snapshot.bindings(),
            "runtime":runtime,"images":evidence,
        }))
    })();
    let result = combine(result, snapshot.assert_unchanged());
    let result = storage.finish(combine(result, scope.assert_unchanged()));
    #[cfg(windows)]
    let result = match source_storage {
        Some(held) => held.finish(result),
        None => result,
    };
    result
}

#[cfg(any(windows, test))]
pub(super) fn with_write_export<T>(
    borrowed: Option<&T>,
    direct: bool,
    open: impl FnOnce() -> Result<T>,
    verify: impl FnOnce(&T) -> Result<()>,
    finish: impl FnOnce(&T) -> Result<()>,
    write: impl FnOnce(&T) -> Result<()>,
) -> Result<()> {
    if let Some(held) = borrowed {
        let checked = if direct {
            verify(held)
        } else {
            Err("非直建目标不能借用运行登记持有的导出原件".into())
        };
        return combine(checked.and_then(|()| write(held)), finish(held));
    }
    let held = open()?;
    combine(write(&held), finish(&held))
}

fn run_writes(
    window: &Execution<'_>,
    tasks: &Value,
    inputs: &WriteInputs<'_>,
    #[cfg(windows)] protected_storage: Option<&Storage>,
    checkpoint: &dyn Fn(RestoreChecks<'_>, RestoreChecks<'_>) -> Result<Value>,
    evidence: &mut Map<String, Value>,
    verify_final: impl FnOnce() -> Result<()>,
) -> Result<()> {
    #[cfg(windows)]
    let backup = Some(HeldArtifacts::open(
        window.inputs.root,
        &window.inputs.manifest.value,
    )?);
    #[cfg(not(windows))]
    let backup: Option<HeldArtifacts> = None;
    let snapshot = inputs.snapshot;
    let write = |export: Option<&HeldPayloads>| {
        // 来源打开失败也要对已持有的导出和备份执行完整后验。
        super::with_source(window.stage.backend, snapshot.target_request(), |source| {
            #[cfg(windows)]
            let candidate = snapshot
                .candidate()
                .map(crate::recovery::source::evidence::comparison::HeldCandidate::open)
                .transpose()?;
            #[cfg(windows)]
            let projection = if let Some(storage) = protected_storage
                && source.is_some()
                && candidate.is_some()
                && snapshot.build_bridges().is_empty()
            {
                use crate::recovery::fixture_control::successor::arm_target::projection::Projection;
                match Projection::open(
                    window.stage.backend,
                    snapshot.target_request(),
                    snapshot.build_bridges(),
                )
                .and_then(|held| {
                    held.hold_prepare(
                        &snapshot.binding().initialized,
                        &snapshot.target_request().document.value,
                        storage,
                    )
                }) {
                    Ok(proof) => Some(proof),
                    Err(error) => {
                        return combine(
                            Err(error),
                            candidate.as_ref().map_or(Ok(()), |held| held.check_end()),
                        );
                    }
                }
            } else {
                None
            };
            let held = RestoreChecks {
                #[cfg(windows)]
                projection: projection.as_ref(),
                backup: backup.as_ref(),
                export,
                #[cfg(windows)]
                candidate: candidate.as_ref(),
                source,
            };
            let result = window.run(
                tasks,
                &|checks| {
                    let runtime = checkpoint(checks, held)?;
                    #[cfg(windows)]
                    let next = checks
                        .export
                        .zip(held.export)
                        .filter(|(requested, original)| {
                            std::ptr::eq(*requested, *original)
                                && std::ptr::eq(window.inputs.manifest, snapshot.manifest())
                                && std::ptr::eq(window.inputs.plan, snapshot.plan())
                                && window.inputs.root == snapshot.root()
                        })
                        .map(|_| window.inputs.target);
                    #[cfg(not(windows))]
                    let next = None;
                    check_runtime_step(
                        snapshot.registration(),
                        snapshot.target(),
                        &runtime,
                        next,
                        || snapshot.checkpoint(),
                    )
                },
                held,
                evidence,
                verify_final,
            );
            #[cfg(windows)]
            let result = combine(
                result,
                projection.as_ref().map_or(Ok(()), |held| held.check_end()),
            );
            #[cfg(windows)]
            let result = combine(
                result,
                candidate.as_ref().map_or(Ok(()), |held| held.check_end()),
            );
            result
        })
    };
    // 存储锁内仍独立终检，运行锁释放后的原件终检由外层负责。
    #[cfg(windows)]
    let result = {
        let direct = snapshot.candidate().is_some_and(|value| {
            value["source_export"]["kind"]
                == crate::recovery::clone::native::export::candidate_direct::IDENTIFICATION
        });
        let backend = window.stage.backend;
        let descriptor = snapshot.source_export();
        with_write_export(
            inputs.export,
            direct,
            || HeldPayloads::for_restore(backend, descriptor, direct),
            |held| {
                crate::recovery::clone::native::export::frozen::verify_with_payloads(
                    backend,
                    descriptor,
                    Some(held),
                )
                .map(drop)
            },
            HeldPayloads::check_end,
            |held| write(Some(held)),
        )
    };
    #[cfg(not(windows))]
    let result = write(inputs.export);
    combine(
        result,
        backup.as_ref().map_or(Ok(()), HeldArtifacts::check_end),
    )
}

// 仅独立写入在此回调成功后紧接 Execution::check。其只读阶段检查之后仍须
// 核对同一快照和目标存储。采集前后像及其他输入不能借用这个相邻检查点。
pub(super) fn check_runtime_step(
    registration: &document::Document,
    target: &document::Document,
    runtime: &Value,
    next: Option<&document::Document>,
    check_snapshot: impl FnOnce() -> Result<()>,
) -> Result<()> {
    inputs::check_runtime(registration, target, runtime)?;
    if next.is_some_and(|selected| std::ptr::eq(selected, target)) {
        return Ok(());
    }
    check_snapshot()
}
