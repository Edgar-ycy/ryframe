//! 仅在独立恢复的同步写入检查点内借用已验的静态接续证明。
use super::*;
use crate::recovery::clone::native::cache::handoff::locks::Storage;
use crate::recovery::clone::native::target_verify::guard::Inputs;
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Instant};

struct History {
    backend: PathBuf,
    root: PathBuf,
    proof: Continuation,
    runtime: Value,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<History>>> = const {RefCell::new(None)};
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|slot| *slot = None);
    }
}

impl History {
    fn enter<T>(self: &Rc<Self>, action: impl FnOnce() -> Result<T>) -> Result<T> {
        CURRENT.with_borrow_mut(|slot| -> Result<()> {
            if slot.is_some() {
                return Err("独立恢复接续核验不允许嵌套".into());
            }
            *slot = Some(Rc::clone(self));
            Ok(())
        })?;
        let _reset = Reset;
        action()
    }

    fn compare(&self, other: &Continuation) -> Result<()> {
        if self.proof.seed != other.seed
            || self.proof.snapshot != other.snapshot
            || self.proof.incident != other.incident
            || self.proof.result != other.result
            || self.proof.lineage != other.lineage
            || self.proof.cutoff != other.cutoff
            || self.runtime != other.read_runtime(&self.backend, false)?
        {
            return Err("恢复接续原件与持有证明不一致".into());
        }
        Ok(())
    }
}

pub(super) fn current<T>(
    backend: &Path,
    root: &Path,
    successor: &Value,
    read: impl FnOnce(&Continuation, Option<&Value>) -> Result<T>,
) -> Result<T> {
    let active = CURRENT.with_borrow(Clone::clone);
    if let Some(held) = active {
        if backend != held.backend
            || root != held.root
            || successor != &held.proof.lineage["result"]
        {
            return Err("恢复接续核验跨越协调树、原账本或后继".into());
        }
        return read(&held.proof, Some(&held.runtime));
    }
    read(&Continuation::open(backend, root, successor)?, None)
}

pub(in crate::recovery) struct RestoreHistory {
    history: Rc<History>,
    service: query::ExportWindow,
    inputs: Inputs,
    failed_controller: Value,
}

fn export_paths(backend: &Path, file: &Path, result: &Value, source: &Value) -> Result<Paths> {
    let root = file
        .parent()
        .and_then(Path::parent)
        .ok_or("原导出缺少账本目录")?;
    let selected = paths(backend, root)?;
    if file != state::result_path(&selected.root, ATTEMPT)
        || selected.resumed() != result.get("continuation").is_some()
        || !result["source_generation"].is_object()
        || result["source_generation"] != source["source_generation"]
    {
        return Err("独立恢复接续未绑定唯一导出和同代停止结果".into());
    }
    Ok(selected)
}

fn separate_service(backend: &Path, work: &Path, target: &Path, seed: &Path) -> Result<bool> {
    let physical = |path: &Path| -> Result<PathBuf> {
        Ok(std::fs::canonicalize(common::local_directory(
            backend,
            path,
            "独立恢复目录",
        )?)?)
    };
    let origin = physical(seed)?;
    for path in [work, target] {
        let other = physical(path)?;
        if path == target && seed == target {
            return Ok(false);
        }
        if origin.starts_with(&other)
            || other.starts_with(&origin)
            || same_file::is_same_file(seed, path)?
        {
            return Err("独立恢复原服务与工作目录或目标服务重叠".into());
        }
    }
    Ok(true)
}

struct IndependentSource<'a> {
    source: &'a Path,
    manifest: &'a Value,
    state: &'a Value,
}

fn independent_source<'a>(
    backend: &Path,
    work: &Path,
    target: &Path,
    proof: &'a Continuation,
) -> Result<Option<IndependentSource<'a>>> {
    if !separate_service(backend, work, target, &proof.seed)? {
        return Ok(None);
    }
    let source = IndependentSource {
        source: &proof.seed,
        manifest: &proof.snapshot["seed_manifest"],
        state: &proof.snapshot["storage_state"],
    };
    if common::bound_file(backend, source.manifest, "原服务清单")?
        != source.source.join("manifest.json")
        || Path::new(document::text(&source.state["path"], "原服务历史状态")?)
            != source.source.join("state.json")
    {
        return Err("独立恢复原服务清单或状态绑定不符".into());
    }
    Ok(Some(source))
}

impl RestoreHistory {
    pub(in crate::recovery) fn claim_independent_source(
        backend: &Path,
        work: &Path,
        target: &Path,
        candidate: Option<&Value>,
    ) -> Result<Option<Storage>> {
        let Some(source) = candidate
            .map(|value| &value["source_export"])
            .filter(|value| value["kind"] == IDENTIFICATION)
        else {
            return Ok(None);
        };
        let descriptor = &source["result"];
        let result = common::read_bound(backend, descriptor, "独立恢复原导出")?;
        let file = common::bound_file(backend, descriptor, "接续结果")?;
        let resumed = export_paths(backend, &file, &result, source)?;
        let Some(lineage) = result.get("continuation") else {
            return Ok(None);
        };
        if resumed.seed == target {
            return Ok(None);
        }
        let paths = Paths::for_seed(&resumed.seed);
        let proof = Continuation::open(backend, &paths.root, &lineage["result"])?;
        if proof.binding() != lineage || proof.snapshot["stop"] != result["source_generation"] {
            return Err("独立恢复的源锁与原导出或 STOP 血缘不符".into());
        }
        let origin = independent_source(backend, work, target, &proof)?
            .ok_or("独立恢复来源必须使用互不重叠的服务")?;
        Storage::acquire_independent_source(
            backend,
            work,
            target,
            origin.source,
            origin.manifest,
            origin.state,
        )
        .map(Some)
    }

    pub(in crate::recovery) fn open(
        backend: &Path,
        work: &Path,
        target: &Storage,
        source_storage: Option<&Storage>,
        candidate: Option<&Value>,
    ) -> Result<Option<Self>> {
        let Some(source) = candidate
            .map(|value| &value["source_export"])
            .filter(|value| value["kind"] == IDENTIFICATION)
        else {
            return Ok(None);
        };
        let descriptor = &source["result"];
        let result = common::read_bound(backend, descriptor, "独立恢复原导出")?;
        let file = common::bound_file(backend, descriptor, "接续结果")?;
        let resumed = export_paths(backend, &file, &result, source)?;
        let Some(lineage) = result.get("continuation") else {
            return Ok(None);
        };
        let seed = resumed.seed.as_path();
        let paths = Paths::for_seed(seed);
        let start = Instant::now();
        let successor = &lineage["result"];
        let proof = Continuation::open(backend, &paths.root, successor)?;
        if proof.binding() != lineage || proof.snapshot["stop"] != result["source_generation"] {
            return Err("独立恢复的服务血缘或 STOP 与原导出不符".into());
        }
        let runtime = proof.read_runtime(backend, false)?;
        target.check()?;
        if let Some(origin) = independent_source(backend, work, &target.directory, &proof)? {
            if read_published(backend, descriptor)?.identity != *source {
                return Err("独立恢复原导出身份与候选登记不同".into());
            }
            target.check()?;
            let Some(held) = source_storage else {
                // 没有另取原服务锁时只允许原逐次全量核验。
                return Ok(None);
            };
            if held.directory != origin.source {
                return Err("独立恢复源锁并非原导出服务".into());
            }
            held.check()?;
        } else if source_storage.is_some() {
            return Err("同一服务的独立恢复不得重复取源锁".into());
        }
        let failed_controller = document::read(&paths.launch)?["controller"].clone();
        let mut files = vec![
            paths.launch.clone(),
            paths.seed_state(),
            paths.producers(),
            paths.request(),
            paths.output().join("inventory-before.json"),
            file,
            resumed.launch.clone(),
            resumed.root.join("manifest.json"),
            resumed.root.join("state.json"),
            state::controller_path(&resumed.root, ATTEMPT),
        ];
        if result.get("seal").is_some() {
            files.push(resumed.root.join("failure-0001.json"));
            files.push(resumed.output().join("export.json"));
            files.push(resumed.output().join("inventory-before.json"));
        }
        let inputs = Inputs::open(files)?;
        let service = query::ExportWindow::open(
            backend,
            seed,
            &proof.snapshot,
            &proof.incident,
            &proof.result,
            &proof.lineage,
            true,
        )?;
        let history = Rc::new(History {
            backend: backend.to_owned(),
            root: paths.root,
            proof,
            runtime,
        });
        let held = Self {
            history,
            service,
            inputs,
            failed_controller,
        };
        let checked = (|| {
            common::bound_file(backend, descriptor, "持有的接续结果")?;
            held.revalidate()?;
            let full = start.elapsed();
            let check = Instant::now();
            held.check()?;
            eprintln!(
                "independent-restore continuation_open_ms={} checkpoint_ms={}",
                full.as_millis(),
                check.elapsed().as_millis()
            );
            Ok(())
        })();
        if let Err(error) = checked {
            return combine(Err(error), held.finish());
        }
        Ok(Some(held))
    }

    fn revalidate(&self) -> Result<()> {
        let held = &self.history;
        let original =
            Continuation::open(&held.backend, &held.root, &held.proof.lineage["result"])?;
        held.compare(&original)?;
        if document::read(&Paths::for_seed(&original.seed).launch)?["controller"]
            != self.failed_controller
        {
            return Err("失败导出控制器发生变化".into());
        }
        self.inputs.check()
    }

    fn boundary(&self) -> Result<()> {
        self.inputs.check_identities()?;
        let root = &self.history.root;
        if owner_observation(&root.join("resumed"))?.is_some()
            || owner_observation(root)?.is_some()
            || owner_observation(&root.join("rustfs-successor"))?.is_some()
        {
            return Err("恢复期间原导出或后继重新出现控制器".into());
        }
        let output = Paths::for_seed(&self.history.proof.seed).output();
        require_unpublished(&output)?;
        common::require_recorded_stopped(&self.failed_controller)
    }

    fn check(&self) -> Result<()> {
        self.boundary()?;
        self.service.check()
    }

    pub(in crate::recovery) fn checkpoint<T>(
        &self,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.boundary()?;
        combine(self.history.enter(action), self.check())
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        combine(
            self.service.finish(),
            combine(self.revalidate(), self.boundary()),
        )
    }
}

fn combine<T>(result: Result<T>, check: Result<()>) -> Result<T> {
    match (result, check) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(_)) => Err(format!("{error}；接续原件后验也失败").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_history_resolves_only_the_bound_generation_and_disjoint_services() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backend = temp.path();
        let base = backend.join(".local-tests");
        let seed = base.join("seed/service-run");
        let work = base.join("work");
        let target = base.join("measurement/service-run");
        let resumed = Paths::for_seed(&seed).next();
        let file = state::result_path(&resumed.root, ATTEMPT);
        for path in [&target, &work, &resumed.root.join("results")] {
            std::fs::create_dir_all(path)?;
        }
        let result = json!({"source_generation":{"sha256":"a".repeat(64)},"continuation":{}});
        document::write_new(&file, &result)?;
        let descriptor = common::binding(&file)?;
        let source = json!({"result":descriptor,"source_generation":result["source_generation"]});
        let stored = common::read_bound(backend, &source["result"], "原导出")?;
        assert_eq!(export_paths(backend, &file, &stored, &source)?.seed, seed);
        assert!(separate_service(backend, &work, &target, &seed)?);
        assert!(!separate_service(backend, &work, &seed, &seed)?);
        for bad in [resumed.root.as_path(), seed.parent().unwrap()] {
            assert!(separate_service(backend, &work, bad, &seed).is_err());
        }
        assert!(separate_service(backend, &resumed.root, &target, &seed).is_err());
        assert!(
            export_paths(
                backend,
                &state::result_path(&resumed.root, 2),
                &stored,
                &source
            )
            .is_err()
        );
        assert!(export_paths(backend, &file, &source, &source).is_err());
        assert!(export_paths(backend, &file, &stored, &json!({"source_generation":{}})).is_err());
        assert!(read_published(backend, &descriptor).is_err());
        Ok(())
    }

    #[test]
    fn restore_history_is_scoped_and_rejects_a_different_tree_ledger_or_receipt() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backend = temp.path();
        let seed = backend.join(".local-tests").join("seed");
        let root = Paths::for_seed(&seed).root;
        let successor = json!({"sha256":"a".repeat(64)});
        let held = Rc::new(History {
            backend: backend.to_owned(),
            root: root.clone(),
            runtime: json!({"key":"bound"}),
            proof: Continuation {
                seed,
                snapshot: json!({"stop":"original","storage":"registered"}),
                incident: Value::Null,
                result: Value::Null,
                lineage: json!({"result":successor}),
                held: ProtectedInputs::open([])?,
                cutoff: (0, 0),
            },
        });
        let check = |b: &Path, r: &Path, s: &Value| {
            Continuation::historical(b, r, s, |proof, runtime| {
                proof.require_stop(&proof.seed, &json!("original"), &json!("registered"))?;
                Ok(runtime == Some(&held.runtime))
            })
        };
        assert!(check(backend, &root, &successor).is_err());
        held.enter(|| {
            assert!(check(backend, &root, &successor)?);
            assert!(check(&backend.join("other"), &root, &successor).is_err());
            assert!(check(backend, &root.join("other"), &successor).is_err());
            assert!(check(backend, &root, &json!({"sha256":"b".repeat(64)})).is_err());
            assert!(held.enter(|| Ok(())).is_err());
            assert!(check(backend, &root, &successor)?);
            Ok(())
        })?;
        assert!(CURRENT.with_borrow(Option::is_none));
        assert!(
            held.enter::<()>(|| Err("checkpoint failed".into()))
                .is_err()
        );
        assert!(CURRENT.with_borrow(Option::is_none));
        Ok(())
    }

    #[test]
    fn restore_history_rejects_late_publication_and_retains_both_failures() -> Result<()> {
        let temp = tempfile::tempdir()?;
        require_unpublished(temp.path())?;
        for name in ["inventory-after.json", "export.json"] {
            let file = temp.path().join(name);
            std::fs::write(&file, b"{}")?;
            assert!(require_unpublished(temp.path()).is_err());
            std::fs::remove_file(file)?;
        }
        let error = combine::<()>(Err("primary".into()), Err("finish".into())).unwrap_err();
        assert!(error.to_string().contains("primary"));
        assert!(error.to_string().contains("后验也失败"));
        Ok(())
    }
}
