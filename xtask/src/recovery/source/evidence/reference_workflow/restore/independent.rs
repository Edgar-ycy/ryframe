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
    runtime::restore_guard::registered_stopped_independent_runtime,
};

pub(super) fn run(backend: &Path, request: &Value) -> Result<Value> {
    let selection = RegisteredSelection::read(backend, request)?;
    let pending = PendingApply::read(backend, request, selection)?;
    let claim = pending.claim(backend)?;
    let snapshot = pending.verify(backend, request, &claim)?;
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
    let result = registered_stopped_independent_runtime(
        backend,
        &snapshot.registration().path,
        &document::binding(snapshot.target()),
        &owner,
        |checkpoint| {
            execute(
                &stage,
                request,
                &snapshot,
                &claim,
                checkpoint,
                &mut evidence,
            )
        },
    );
    check_owner()?;
    finish(&started, result, evidence)
}

fn execute(
    stage: &Stage<'_>,
    request: &Value,
    snapshot: &ApplySnapshot,
    claim: &OwnedWork,
    checkpoint: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
    evidence: &mut Map<String, Value>,
) -> Result<Value> {
    let runtime = checkpoint(RestoreChecks::default())?;
    snapshot.check_runtime(&runtime)?;
    stage.check()?;
    let plan = snapshot.plan();
    let manifest = snapshot.manifest();
    let tasks = model::resources(&json!({
        "plan":plan,"root":snapshot.root(),"manifest":manifest.value,
    }))?;
    let scope = Scope::load(stage.backend, snapshot.build_bridges(), &[])?;
    let binding = snapshot.binding();
    let storage = Storage::acquire_independent_target(
        stage.backend,
        stage.work,
        &binding.registration,
        &binding.generation,
    )?;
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
            check_inputs: &|| snapshot.assert_unchanged(),
            target: &target,
            scope: &scope,
        };
        #[cfg(windows)]
        let history =
            crate::recovery::clone::native::export::candidate_direct::RestoreHistory::open(
                stage.backend,
                &storage.directory,
                snapshot.candidate(),
            )?;
        #[cfg(windows)]
        let compared = std::cell::Cell::new(false);
        let guarded = |checks: RestoreChecks<'_>| {
            #[cfg(windows)]
            if checks.export.is_some()
                && let Some(history) = &history
            {
                let protected = || {
                    history.checkpoint(|| match checks.source {
                        Some(source) => source.with_restore_checkpoint(|| checkpoint(checks)),
                        None => checkpoint(checks),
                    })
                };
                if !compared.get() {
                    let start = std::time::Instant::now();
                    let original = checkpoint(checks)?;
                    let full = start.elapsed();
                    let start = std::time::Instant::now();
                    let observed = protected()?;
                    if observed != original {
                        return Err("首次恢复写入前持有证明与完整检查结果不同".into());
                    }
                    eprintln!(
                        "independent-restore full_ms={} held_ms={}",
                        full.as_millis(),
                        start.elapsed().as_millis()
                    );
                    compared.set(true);
                    return Ok(observed);
                }
                return protected();
            }
            checkpoint(checks)
        };
        let result = run_writes(&window, &tasks, snapshot, &guarded, evidence, || {
            snapshot.check_final(stage.backend, request, claim)
        });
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
    storage.finish(combine(result, scope.assert_unchanged()))
}

fn run_writes(
    window: &Execution<'_>,
    tasks: &Value,
    snapshot: &ApplySnapshot,
    checkpoint: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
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
    #[cfg(windows)]
    let export = {
        let direct = snapshot.candidate().is_some_and(|value| {
            value["source_export"]["kind"]
                == crate::recovery::clone::native::export::candidate_direct::IDENTIFICATION
        });
        HeldPayloads::for_restore(window.stage.backend, snapshot.source_export(), direct).map(Some)
    };
    #[cfg(not(windows))]
    let export: Result<Option<HeldPayloads>> = Ok(None);
    // 打开导出原件失败时仍须核验已持有的备份原件。
    let result = export.and_then(|export| {
        // 来源打开失败也要对已持有的导出和备份执行完整后验。
        let result =
            super::with_source(window.stage.backend, snapshot.target_request(), |source| {
                #[cfg(windows)]
                let candidate = snapshot
                    .candidate()
                    .map(crate::recovery::source::evidence::comparison::HeldCandidate::open)
                    .transpose()?;
                let result = window.run(
                    tasks,
                    &|checks| snapshot.check_runtime(&checkpoint(checks)?),
                    RestoreChecks {
                        backup: backup.as_ref(),
                        export: export.as_ref(),
                        #[cfg(windows)]
                        candidate: candidate.as_ref(),
                        source,
                    },
                    evidence,
                    verify_final,
                );
                #[cfg(windows)]
                let result = combine(
                    result,
                    candidate.as_ref().map_or(Ok(()), |held| held.check_end()),
                );
                result
            });
        combine(
            result,
            export.as_ref().map_or(Ok(()), HeldPayloads::check_end),
        )
    });
    combine(
        result,
        backup.as_ref().map_or(Ok(()), HeldArtifacts::check_end),
    )
}
