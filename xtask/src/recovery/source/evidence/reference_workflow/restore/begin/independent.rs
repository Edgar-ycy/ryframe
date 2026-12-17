use std::{cell::Cell, path::Path};

use serde_json::Value;

#[cfg(windows)]
use crate::recovery::clone::native::export::frozen::HeldPayloads;

use super::super::super::local::OwnedWork;
use super::super::inputs::{self, BoundBackup, RegisteredSelection};
use super::{
    Begin, BeginInputs, CopyWindow, Maintenance, Result, Scope, Storage, Timing, begin_copy,
    combine, common, document, finish, measure, output_file, path, receipt,
};
use crate::{
    cli::RestoreBeginOptions,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            copy_transfer::{IndependentTargetBinding, ReferenceTarget},
            target_verify::guard::Inputs,
        },
        inputs::{
            RestoreChecks,
            reference::CheckWorkOwner,
            target_plan::{evidence::Frame, independent},
        },
        runtime::{
            dataset_authority::reads::Window,
            restore_guard::registered_stopped_independent_runtime, verify_independent_projection,
        },
    },
};

#[cfg(windows)]
#[path = "held.rs"]
mod held;

pub(super) fn run(
    backend: &Path,
    options: &RestoreBeginOptions,
    request: &Value,
    selection: RegisteredSelection,
) -> Result<Value> {
    let plan = super::independent_plan(&selection.selected.reference, &selection.selected.target)?;
    begin_copy::independent_work(
        path(&plan["work_dir"])?,
        &options.backup_root,
        options.copy.as_ref(),
        options.preimage_retry.is_some(),
    )?;
    let mut retry = None;
    let snapshot = if let Some(ticket) = &options.preimage_retry {
        let original = receipt::directory_for(plan, &selection.selected.target.value)?;
        let prior = super::retry::Admission::before(backend, ticket, &original)?;
        let claim = OwnedWork::reenter(backend, plan, &prior.work)?;
        prior.locked(&options.output)?;
        let window = Window::direct()?;
        let owner = |selected: &Path, reference: &Value| claim.check(selected, reference);
        let snapshot = measure(Timing::Initialization, || {
            window.finish(Snapshot::from_plan(
                backend,
                request,
                selection,
                Some(&owner),
                #[cfg(windows)]
                None,
            ))
        })?;
        prior.matches(&receipt::bindings(&snapshot.inputs()))?;
        retry = Some((prior, claim));
        snapshot
    } else {
        measure(Timing::Initialization, || {
            Snapshot::read(backend, request, selection)
        })?
    };
    let inputs = snapshot.inputs();
    let work = path(&inputs.plan["work_dir"])?;
    let maintenance = Maintenance::open(&options.maintenance_root, &options.maintenance_build)?;
    let normal = receipt::directory(&inputs)?;
    let directory = match &options.copy {
        Some(copy) => begin_copy::directory(normal, copy, &inputs.product_plan.value)?,
        None => normal,
    };
    let output = output_file(backend, work, &inputs, &directory, &options.output)?;
    verify_output_name(work, &directory, &output)?;
    snapshot.check()?;
    // 副本必须在独立参考目录被认领前通过原发布者锁及完整内容验证。
    let copy_window = options
        .copy
        .as_ref()
        .map(|copy| CopyWindow::open(backend, &inputs, None, copy))
        .transpose()?;
    let (claim, retry, directory) = match retry {
        Some((prior, claim)) => {
            let child = prior.child();
            validate_local_test_path(&child, backend, LocalTestPathKind::NewDirectory)?;
            prior.locked(&output)?;
            (claim, Some(prior), child)
        }
        None => (
            claim_begin_work(backend, inputs.plan, &directory)?,
            None,
            directory,
        ),
    };
    let work_binding = claim.binding(backend, inputs.plan)?;
    let directory_created = Cell::new(false);
    let owner = |selected: &Path, reference: &Value| -> Result<()> {
        claim.check(selected, reference)?;
        if let Some(prior) = &retry {
            prior.locked(&output)?;
        }
        Ok(())
    };
    let active = Begin {
        backend,
        work,
        output: &output,
        directory: &directory,
        inputs: &inputs,
        maintenance: &maintenance,
        directory_created: &directory_created,
        copy: copy_window.as_ref().map(|window| &window.copy),
        work_binding: Some(&work_binding),
        retry: retry.as_ref(),
    };
    let result = (|| {
        output_file(backend, work, &inputs, &directory, &output)?;
        registered_stopped_independent_runtime(
            backend,
            &inputs.registration.path,
            &document::binding(inputs.target),
            &owner,
            |stopped| {
                run_with_storage(&active, &snapshot, &|checks| {
                    owner(work, inputs.plan)?;
                    if let Some(window) = &copy_window {
                        window.independent_checkpoint()?;
                    }
                    let runtime = stopped(checks)?;
                    snapshot.check_runtime(&runtime)?;
                    Ok(runtime)
                })
            },
        )
    })();
    let checked = copy_window
        .as_ref()
        .map_or(Ok(()), CopyWindow::independent_end);
    finish_claimed(&active, combine(result, checked), &|| {
        owner(work, inputs.plan)
    })
}

fn claim_begin_work(backend: &Path, reference: &Value, evidence: &Path) -> Result<OwnedWork> {
    // 工作目录由本控制器独占创建。其子目录只能在取得父目录归属和锁后校验。
    let claim = OwnedWork::claim(backend, reference)?;
    validate_local_test_path(evidence, backend, LocalTestPathKind::NewDirectory)?;
    Ok(claim)
}

pub(super) fn verify_output_name(work: &Path, directory: &Path, output: &Path) -> Result<()> {
    let name = output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("独立 B1 恢复运行记录须有有效文件名")?;
    let receipt = directory.file_name().and_then(|name| name.to_str());
    let aliases = |reserved: &str| {
        if cfg!(windows) {
            name.trim_end_matches(['.', ' '])
                .eq_ignore_ascii_case(reserved)
        } else {
            name == reserved
        }
    };
    if output.parent() != Some(work)
        || cfg!(windows) && name.contains(':')
        || aliases("reference-owner.json")
        || aliases(".reference-lock")
        || receipt.is_some_and(aliases)
        || [
            "restore-candidate.json",
            "restore-candidate-before",
            "restore-candidate-after",
            "restore-candidate-failure-after",
        ]
        .into_iter()
        .any(aliases)
    {
        return Err("独立 B1 恢复运行记录须为参考工作目录下非保留名的新文件".into());
    }
    Ok(())
}

fn finish_claimed(
    active: &Begin<'_>,
    result: Result<(receipt::Intent, document::Document)>,
    owner: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    if let Err(error) = owner() {
        return match result {
            Ok(_) => Err(error),
            Err(cause) => combine(Err(cause), Err(error)),
        };
    }
    let was_registered = result.is_ok();
    if active.retry.is_some() && !active.directory_created.get() {
        return result.and(Err("前像接续未创建后继目录".into()));
    }
    let result = if !was_registered && !active.directory_created.get() {
        let prepared =
            common::ensure_new_directory(active.backend, active.directory, "正式登记证据目录");
        if prepared.is_ok() {
            active.directory_created.set(true);
        }
        combine(result, prepared)
    } else {
        result
    };
    let outcome = finish(
        active.backend,
        active.directory,
        active.directory_created,
        result,
    );
    if was_registered && outcome.is_err() {
        let sealed = (|| {
            owner()?;
            if !active.directory.join("result.json").try_exists()? {
                receipt::record_unconfirmed(active.backend, active.directory)?;
            }
            Ok(())
        })();
        return combine(outcome, sealed);
    }
    outcome
}

fn run_with_storage(
    active: &Begin<'_>,
    snapshot: &Snapshot,
    stopped: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
) -> Result<(receipt::Intent, document::Document)> {
    let scope = Scope::load(active.backend, &snapshot.build_bridges, &[])?;
    #[cfg(windows)]
    let source = held::claim_source(active.backend, active.work, snapshot)?;
    let storage = Storage::acquire_independent_target(
        active.backend,
        active.work,
        &snapshot.binding.registration,
        &snapshot.binding.generation,
    );
    #[cfg(windows)]
    let storage = match storage {
        Ok(storage) => storage,
        Err(error) => return held::finish_source(source, Err(error)),
    };
    #[cfg(not(windows))]
    let storage = storage?;
    let result = (|| {
        let target = ReferenceTarget::open_independent(
            active.backend,
            snapshot.binding.clone(),
            &storage,
            active.work,
            &scope,
        )?;
        let prepare = |guard: &dyn Fn() -> Result<()>| {
            active.prepare(&target, &|| {
                guard()?;
                target.check()?;
                active.maintenance.check()
            })
        };
        #[cfg(windows)]
        {
            held::with_checks(
                active.backend,
                active.work,
                snapshot,
                &storage,
                source.as_ref(),
                stopped,
                prepare,
            )
        }
        #[cfg(not(windows))]
        prepare(&|| stopped(RestoreChecks::default()).map(drop))
    })();
    let result = storage.finish(combine(result, scope.assert_unchanged()));
    #[cfg(windows)]
    return held::finish_source(source, result);
    #[cfg(not(windows))]
    result
}

pub(super) struct Snapshot {
    selection: RegisteredSelection,
    backup: BoundBackup,
    backup_receipt: document::Document,
    product_plan: document::Document,
    plan: Value,
    pub(super) binding: IndependentTargetBinding,
    pub(super) target_request: crate::recovery::inputs::target::TargetRequest,
    pub(super) build_bridges: Vec<Value>,
    pub(super) provenance: Inputs,
    #[cfg(windows)]
    pub(super) candidate: Option<Value>,
}

impl Snapshot {
    fn read(backend: &Path, request: &Value, selection: RegisteredSelection) -> Result<Self> {
        let window = Window::direct()?;
        let result = Self::from_plan(
            backend,
            request,
            selection,
            None,
            #[cfg(windows)]
            None,
        );
        window.finish(result)
    }

    pub(super) fn from_plan(
        backend: &Path,
        request: &Value,
        selection: RegisteredSelection,
        owner: Option<&CheckWorkOwner<'_>>,
        #[cfg(windows)] retained: Option<&mut Option<HeldPayloads>>,
    ) -> Result<Self> {
        use crate::recovery::timing::projection::at;
        let frame = at(
            "独立目标计划原件",
            Frame::published(
                backend,
                &selection.selected.reference,
                selection.selected.target.clone(),
            ),
        )?;
        let (evidence, _) = match owner {
            Some(owner) => {
                let verify =
                    || independent::verify_owned(backend, &frame, owner, Default::default());
                #[cfg(windows)]
                let result = match retained {
                    Some(slot) => independent::verify_owned_entry(backend, &frame, owner, slot),
                    None => verify(),
                };
                #[cfg(not(windows))]
                let result = verify();
                result?
            }
            None => independent::verify(backend, &frame, None)?,
        };
        at(
            "独立运行登记与端口",
            verify_independent_projection(
                backend,
                &selection.selected.reference,
                &selection.selected.target,
                &selection.registration,
                evidence.reference_plan(),
                &evidence.arm.target_request,
            ),
        )?;
        let [backup_receipt, comparison, _, _, product_plan] = frame.evidence.as_slice() else {
            return Err("独立 B1 开始登记缺少五项原目标计划证据".into());
        };
        let backup = at(
            "独立备份目录与清单",
            BoundBackup::read(
                backend,
                path(&request["backup_root"])?,
                backup_receipt,
                &evidence.backup,
            ),
        )?;
        let observed = evidence.arm.observed_target();
        let binding = IndependentTargetBinding {
            initialized: observed.initialized.clone(),
            registration: observed.registration.clone(),
            initialized_files: observed.files.clone(),
            environment: observed.environment.clone(),
            generation: observed.generation.clone(),
            state: observed.state.clone(),
        };
        let plan = evidence.reference_plan().clone();
        let build_bridges = evidence.arm.build_bridges()?.to_vec();
        let provenance = at(
            "独立构建来源保护",
            inputs::hold_provenance(comparison, product_plan),
        )?;
        #[cfg(windows)]
        let candidate = (comparison.value["kind"]
            == crate::recovery::inputs::comparison::candidate::KIND)
            .then(|| comparison.value.clone());
        let backup_receipt = backup_receipt.clone();
        let product_plan = product_plan.clone();
        evidence.check()?;
        let target_request = evidence.arm.target_request;
        frame.check()?;
        drop(frame);
        let snapshot = Self {
            selection,
            backup,
            backup_receipt,
            product_plan,
            plan,
            binding,
            target_request,
            build_bridges,
            provenance,
            #[cfg(windows)]
            candidate,
        };
        snapshot.check()?;
        Ok(snapshot)
    }

    pub(super) fn inputs(&self) -> BeginInputs<'_> {
        BeginInputs {
            root: &self.backup.root,
            reference: &self.selection.selected.reference,
            plan: &self.plan,
            backup_receipt: &self.backup_receipt,
            target: &self.selection.selected.target,
            manifest: &self.backup.manifest,
            registration: &self.selection.registration,
            product_plan: &self.product_plan,
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        self.provenance.check()?;
        let inputs = self.inputs();
        for guard in [
            &self.selection.registration_guard,
            &self.selection.selected.guard,
            &self.backup.guard,
        ] {
            guard.assert_unchanged()?;
        }
        for document in [
            inputs.reference,
            inputs.target,
            inputs.registration,
            inputs.backup_receipt,
            inputs.manifest,
            inputs.product_plan,
        ] {
            document.assert_unchanged()?;
        }
        Ok(())
    }

    pub(super) fn check_runtime(&self, checkpoint: &Value) -> Result<()> {
        inputs::check_runtime(
            &self.selection.registration,
            &self.selection.selected.target,
            checkpoint,
        )?;
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_begin_claims_missing_parent_before_validating_evidence_directory() -> Result<()>
    {
        let fixture = tempfile::tempdir()?;
        let backend =
            crate::recovery::fixture_control::portable_path(&fixture.path().canonicalize()?);
        let local = backend.join(".local-tests");
        std::fs::create_dir(&local)?;
        let work = local.join("reference");
        let reference = serde_json::json!({
            "id":"independent-begin",
            "target_side":"candidate",
            "work_dir":work,
        });
        let evidence = receipt::directory_for(&reference, &reference)?;
        assert!(!work.try_exists()?);
        let claim = claim_begin_work(&backend, &reference, &evidence)?;
        claim.check(&work, &reference)?;
        assert!(!evidence.try_exists()?);
        assert!(claim_begin_work(&backend, &reference, &evidence).is_err());
        std::fs::create_dir(&evidence)?;
        let preserved = evidence.join("original.json");
        std::fs::write(&preserved, b"original")?;
        drop(claim);
        assert!(claim_begin_work(&backend, &reference, &evidence).is_err());
        assert_eq!(std::fs::read(&preserved)?, b"original");
        Ok(())
    }

    #[test]
    fn independent_begin_output_rejects_claim_paths_before_work_exists() {
        let work = Path::new("new-work");
        let evidence = work.join("restore-begin-candidate");
        assert!(verify_output_name(work, &evidence, &work.join("running.json")).is_ok());
        for name in [
            "reference-owner.json",
            ".reference-lock",
            "restore-begin-candidate",
            "restore-candidate.json",
            "restore-candidate-before",
            "restore-candidate-after",
            "restore-candidate-failure-after",
        ] {
            assert!(verify_output_name(work, &evidence, &work.join(name)).is_err());
        }
        assert!(
            verify_output_name(work, &evidence, &work.join(".reference-lock/running.json"))
                .is_err()
        );
        #[cfg(windows)]
        for name in [
            "REFERENCE-OWNER.JSON. ",
            ".REFERENCE-LOCK.",
            "running.json:other",
            "RESTORE-CANDIDATE.JSON.",
            "RESTORE-CANDIDATE-BEFORE ",
            "restore-candidate-after.",
            "restore-candidate-failure-after:other",
        ] {
            assert!(verify_output_name(work, &evidence, &work.join(name)).is_err());
        }
    }
}
