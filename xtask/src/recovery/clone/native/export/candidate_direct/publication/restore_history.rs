//! 仅在独立恢复的同步写入检查点内借用已验的静态接续证明。
use super::*;
use crate::recovery::clone::native::cache::handoff::locks::Storage;
use crate::recovery::{
    clone::native::target_verify::{fresh::dual_history, guard::Inputs},
    fixture_control::services::lifecycle::readonly::RetiredMembers,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Instant};

#[path = "restore_window.rs"]
mod restore_window;
pub(in crate::recovery) use restore_window::RestoreWindow;

// 只读直接登记。不要在此重建候选请求或调用 read_published，后者会再次进入本入口。
const R4_MANIFEST: &str = "8e68e935639bc8c2d11135cbdbf98db6f43ae08d4db44f92a2a9f479fdba0104";
const R4_EXPORT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";

fn require_source(
    manifest: &Value,
    seed_manifest: &Value,
    terminal: &Value,
    export: &Value,
    successor: &Value,
) -> Result<()> {
    if manifest["kind"] != "candidate-dual-service-successor"
        || manifest["scope_id"] != "services-fixture-seed-v1p14r4"
        || manifest["service_manifest"] != *seed_manifest
        || terminal["service_manifest"] != *seed_manifest
        || terminal["source_export"] != *export
        || export["sha256"] != R4_EXPORT
        || !successor.is_object()
        || terminal["lineage"]["result"] != *successor
    {
        return Err("双服务终态未绑定同一原种子、正式导出和 RustFS 后继".into());
    }
    Ok(())
}

fn open_static(
    backend: &Path,
    root: &Path,
    successor: &Value,
) -> Result<(Continuation, Option<dual_history::History>)> {
    let child = root.join("dual-successor");
    let ordinary = || Ok((Continuation::open(backend, root, successor)?, None));
    if !child.try_exists()? {
        return ordinary();
    }
    let selected = paths(backend, root)?;
    let seed = &selected.seed;
    let service = common::binding(&common::common_file(
        backend,
        &seed.join("manifest.json"),
        "原服务清单",
    )?)?;
    if common::read_bound(backend, &service, "原种子服务")?["scope_id"]
        != "services-fixture-seed-v1p14r4"
    {
        return ordinary();
    }
    common::local_directory(backend, &child, "双服务后继账本")?;
    let binding = common::binding(&common::common_file(
        backend,
        &child.join("manifest.json"),
        "双后继清单",
    )?)?;
    if selected.resumed() || binding["sha256"] != R4_MANIFEST {
        return Err("仅接受原 r4 服务下已签发的唯一双后继清单".into());
    }
    let manifest = common::read_bound(backend, &binding, "双服务后继清单")?;
    let terminal = common::read_bound(backend, &manifest["terminal"], "原服务双终态")?;
    let export = common::binding(&common::common_file(
        backend,
        &state::result_path(&root.join("resumed"), ATTEMPT),
        "原正式导出",
    )?)?;
    require_source(&manifest, &service, &terminal, &export, successor)?;
    let descriptor = &manifest["successor_request"];
    let request = common::read_bound(backend, descriptor, "已签发后继请求")?;
    let original = common::read_bound(backend, &terminal["original_request"], "原候选请求")?;
    let history = dual_history::read(backend, seed, descriptor, &request, &original)?;
    if history.child != child || history.result["manifest"] != binding {
        return Err("原双服务签收与子账本或清单不同".into());
    }
    let retired = RetiredMembers::r4(backend, seed)?;
    let proof = Continuation::open_history(backend, root, successor, Some(&retired))?;
    if proof.binding() != &terminal["lineage"] || proof.seed != *seed {
        return Err("已退役成员证明不能跨原导出或服务账本使用".into());
    }
    check_dual(&history)?;
    Ok((proof, Some(history)))
}

// 双后继原件句柄保留至静态读取或恢复窗口结束。不得用退出证明代替当前服务的在线核验。
fn check_dual(history: &dual_history::History) -> Result<()> {
    history.check()?;
    if owner_observation(&history.child)?.is_some()
        || common::binding(&history.child.join("verified.json"))? != history.verified
    {
        return Err("历史读取期间双后继重新持锁或终检签收变化".into());
    }
    Ok(())
}

fn seals(history: Option<&dual_history::History>) -> Option<(&Value, &Value)> {
    history.map(|value| (&value.verified, &value.receipt))
}

struct History {
    backend: PathBuf,
    root: PathBuf,
    proof: Continuation,
    runtime: Value,
    dual: Option<dual_history::History>,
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

    fn compare(&self, other: &Continuation, dual: Option<&dual_history::History>) -> Result<()> {
        if self.proof.seed != other.seed
            || self.proof.snapshot != other.snapshot
            || self.proof.incident != other.incident
            || self.proof.result != other.result
            || self.proof.lineage != other.lineage
            || self.proof.cutoff != other.cutoff
            || seals(self.dual.as_ref()) != seals(dual)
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
    let (proof, dual) = open_static(backend, root, successor)?;
    let result = read(&proof, None);
    match dual {
        Some(history) => combine(result, check_dual(&history)),
        None => result,
    }
}

// 退役证明只用于原导出历史。现场窗口始终观察签收的实际服务。
enum ServiceWindow {
    Export(Box<query::ExportWindow>),
    Dual(Box<query::DualWindow>),
}

impl ServiceWindow {
    fn check(&self) -> Result<()> {
        match self {
            Self::Export(window) => window.check(),
            Self::Dual(window) => window.check(),
        }
    }
    fn finish(&self) -> Result<()> {
        match self {
            Self::Export(window) => window.finish(),
            Self::Dual(window) => window.finish(),
        }
    }
}
pub(in crate::recovery) struct RestoreHistory {
    history: Rc<History>,
    service: ServiceWindow,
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
        let (proof, _dual) = open_static(backend, &paths.root, &lineage["result"])?;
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
        let (proof, dual) = open_static(backend, &paths.root, successor)?;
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
        let service = match dual.as_ref() {
            Some(history) => {
                ServiceWindow::Dual(Box::new(query::DualWindow::open(backend, seed, history)?))
            }
            None => ServiceWindow::Export(Box::new(query::ExportWindow::open(
                backend,
                seed,
                &proof.snapshot,
                &proof.incident,
                &proof.result,
                &proof.lineage,
                true,
            )?)),
        };
        let history = Rc::new(History {
            backend: backend.to_owned(),
            root: paths.root,
            proof,
            runtime,
            dual,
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
        let (original, dual) =
            open_static(&held.backend, &held.root, &held.proof.lineage["result"])?;
        held.compare(&original, dual.as_ref())?;
        if document::read(&Paths::for_seed(&original.seed).launch)?["controller"]
            != self.failed_controller
        {
            return Err("失败导出控制器发生变化".into());
        }
        self.inputs.check()
    }

    fn boundary(&self) -> Result<()> {
        self.inputs.check_identities()?;
        if let Some(dual) = &self.history.dual {
            check_dual(dual)?;
        }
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
    fn retired_members_require_the_exact_r4_service_published_export_and_original_successor() {
        let service = json!({"path":"seed/manifest.json","sha256":"a".repeat(64)});
        let export = json!({"path":"resumed/results/0001.json","sha256":R4_EXPORT});
        let successor =
            json!({"path":"rustfs-successor/results/0001.json","sha256":"c".repeat(64)});
        let manifest = json!({"kind":"candidate-dual-service-successor",
            "scope_id":"services-fixture-seed-v1p14r4","service_manifest":service});
        let terminal = json!({"service_manifest":service,"source_export":export,"lineage":{"result":successor}});
        require_source(&manifest, &service, &terminal, &export, &successor).unwrap();
        let mut other = manifest.clone();
        other["scope_id"] = json!("services-fixture-seed-other");
        assert!(require_source(&other, &service, &terminal, &export, &successor).is_err());
        for path in [
            "/service_manifest/path",
            "/source_export/path",
            "/lineage/result/path",
        ] {
            let mut wrong = terminal.clone();
            *wrong.pointer_mut(path).unwrap() = json!("copy");
            assert!(
                require_source(&manifest, &service, &wrong, &export, &successor).is_err(),
                "{path}"
            );
        }
        let mut changed = export;
        changed["sha256"] = json!("d".repeat(64));
        let mut wrong = terminal;
        wrong["source_export"] = changed.clone();
        assert!(require_source(&manifest, &service, &wrong, &changed, &successor).is_err());
    }

    #[test]
    fn incomplete_dual_ledger_never_opens_a_retired_member_window() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backend = temp.path();
        let seed = backend.join(".local-tests/seed/service-run");
        let root = Paths::for_seed(&seed).root;
        let child = root.join("dual-successor");
        std::fs::create_dir_all(&child)?;
        document::write_new(
            &seed.join("manifest.json"),
            &json!({"scope_id":"services-fixture-seed-v1p14r4"}),
        )?;
        document::write_new(
            &child.join("manifest.json"),
            &json!({"kind":"candidate-dual-service-successor"}),
        )?;
        let error = open_static(backend, &root, &json!({"sha256":"a".repeat(64)}))
            .err()
            .ok_or("未签收的双后继被接受")?;
        assert!(error.to_string().contains("唯一双后继清单"));
        assert!(!child.join("verified.json").exists());
        assert!(!child.join("run.lock").exists());
        Ok(())
    }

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
            dual: None,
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
