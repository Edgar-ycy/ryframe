//! 仅在独立恢复的同步写入检查点内借用已验的静态接续证明。
use super::*;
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

impl RestoreHistory {
    pub(in crate::recovery) fn open(
        backend: &Path,
        seed: &Path,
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
        let Some(lineage) = result.get("continuation") else {
            return Ok(None);
        };
        let paths = Paths::for_seed(seed);
        let resumed = paths.next();
        let file = common::bound_file(backend, descriptor, "接续结果")?;
        if file != state::result_path(&resumed.root, ATTEMPT)
            || result["source_generation"] != source["source_generation"]
        {
            return Err("独立恢复接续未绑定同一服务下的唯一导出和停止结果".into());
        }
        let start = Instant::now();
        let successor = &lineage["result"];
        let proof = Continuation::open(backend, &paths.root, successor)?;
        if proof.binding() != lineage || proof.snapshot["stop"] != result["source_generation"] {
            return Err("独立恢复的服务血缘或 STOP 与原导出不符".into());
        }
        let runtime = proof.read_runtime(backend, false)?;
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
