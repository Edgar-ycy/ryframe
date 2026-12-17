//! 只借用同一浏览器代次的不可变原件。每次调用仍由原入口另开读取窗口、
//! 重建已完成目标，并独立取得和检查所需的工作锁、存储锁和在线身份。
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
};

use super::{
    CompletedIndependentRestore, Document, Frame, Result, Value, Verified, document, independent,
    json,
};
use crate::recovery::{
    clone::native::{export::frozen::HeldPayloads, target_verify::guard::BackupInputs},
    fixture_control::{portable_path, source_pair::execution::HeldTargetSource},
    inputs::{RestoreChecks, inventory::HeldArtifacts},
    runtime::dataset_authority::{self, reads},
    source::evidence::comparison::HeldCandidate,
};

const EXPORT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";
const SCOPE: &str = "fixture-candidate-v1p14r4next";

thread_local! {
    static CURRENT: RefCell<Option<Rc<Session>>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Full,
    Borrow,
    Terminal,
}

#[derive(Default)]
struct Session {
    backend: PathBuf,
    runtime: OnceCell<BackupInputs>,
    stage: Cell<Stage>,
    busy: Cell<bool>,
    failed: Cell<bool>,
    seed: OnceCell<Seed>,
    export: OnceCell<HeldPayloads>,
    backup: OnceCell<HeldArtifacts>,
    source: OnceCell<HeldTargetSource>,
    candidate: OnceCell<HeldCandidate>,
}

struct Seed {
    entry: [Value; 3],
    identity: Value,
    files: BackupInputs,
    export: Value,
    root: PathBuf,
    manifest: Value,
    declaration: Value,
    publication: Value,
    candidate: Value,
}

fn scoped<T>(backend: &Path, body: impl FnOnce(&Session) -> Result<T>) -> Result<T> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.take();
        }
    }
    if let Some(active) = CURRENT.with_borrow(Clone::clone) {
        active.failed.set(true);
        return Err("浏览器目标保护不能嵌套".into());
    }
    if reads::is_active() || reads::history::is_active() {
        return Err("浏览器目标保护必须独立于已有读取窗口".into());
    }
    let session = Rc::new(Session {
        backend: backend.to_owned(),
        ..Default::default()
    });
    CURRENT.set(Some(session.clone()));
    let _reset = Reset;
    body(&session)
}

pub(crate) fn with_browser_proofs<T>(
    backend: &Path,
    runtime: &Path,
    target: &Path,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let arguments = serde_json::to_value(std::collections::BTreeMap::from([
        ("backend_dir", backend),
        ("runtime_receipt", runtime),
        ("target_plan", target),
    ]))?;
    let request = || dataset_authority::request(&arguments);
    scoped(backend, |session| {
        let original = request()?;
        let seed = session.seed.get().ok_or("浏览器未取得独立候选正式目标")?;
        let result = (|| {
            if original["target_plan"] != seed.entry[1] || original["target"]["scope_id"] != SCOPE {
                return Err("浏览器原数据集未绑定同一候选目标".into());
            }
            session
                .runtime
                .set(hold_runtime(runtime, &original)?)
                .map_err(|_| "浏览器运行收据不能重绑")?;
            session.open(backend, seed)?;
            session.stage.set(Stage::Borrow);
            compare(&original, request()?)?;
            session.ready()?;
            session.checkpoint(seed)?;
            operation()
        })();
        session.stage.set(Stage::Terminal);
        let terminal = request().and_then(|current| compare(&original, current));
        combine(combine(result, terminal), session.finish(seed))
    })
}

fn compare(original: &Value, current: Value) -> Result<()> {
    if *original != current {
        return Err("浏览器受保护目标与原完整权威不一致".into());
    }
    Ok(())
}

fn hold_runtime(runtime: &Path, original: &Value) -> Result<BackupInputs> {
    let receipt = document::read_native(runtime, "浏览器原运行收据")?;
    if original["runtime"] != document::binding(&receipt) {
        return Err("浏览器运行代次在取得保护前变化".into());
    }
    let paths = &receipt.value["paths"];
    let root = Path::new(document::text(&paths["runtime_dir"], "浏览器运行目录")?);
    let mut files = vec![runtime.to_owned()];
    for key in ["bindings", "launch", "backend_build", "frontend_build"] {
        files.push(PathBuf::from(document::text(
            &paths[key],
            "浏览器启动原件",
        )?));
    }
    let guard = hold_files(root, files)?;
    receipt.assert_unchanged()?;
    Ok(guard)
}

fn hold_files(root: &Path, files: Vec<PathBuf>) -> Result<BackupInputs> {
    let directories = files
        .iter()
        .map(|path| {
            path.parent()
                .map(Path::to_owned)
                .ok_or("浏览器原件缺少父目录")
        })
        .collect::<std::result::Result<BTreeSet<_>, _>>()?;
    BackupInputs::open(root, directories, files)
}

impl Session {
    fn open(&self, backend: &Path, seed: &Seed) -> Result<()> {
        self.export
            .set(HeldPayloads::for_restore(backend, &seed.export, true)?)
            .map_err(|_| "浏览器原导出不能重绑")?;
        self.backup
            .set(HeldArtifacts::open(&seed.root, &seed.manifest)?)
            .map_err(|_| "浏览器原备份不能重绑")?;
        self.source
            .set(HeldTargetSource::open(
                &portable_path(&backend.canonicalize()?),
                &seed.declaration,
                &seed.publication,
            )?)
            .map_err(|_| "浏览器维护源码不能重绑")?;
        self.candidate
            .set(HeldCandidate::open(&seed.candidate)?)
            .map_err(|_| "浏览器候选来源不能重绑")?;
        seed.files.checkpoint()
    }

    fn checkpoint(&self, seed: &Seed) -> Result<()> {
        self.runtime
            .get()
            .ok_or("缺少浏览器运行保护")?
            .checkpoint()?;
        seed.files.checkpoint()
    }

    fn ready(&self) -> Result<()> {
        if self.failed.get() {
            return Err("浏览器受保护目标已失效".into());
        }
        Ok(())
    }

    fn finish(&self, seed: &Seed) -> Result<()> {
        let mut result = combine(self.ready(), seed.files.check_identities());
        for check in [
            self.candidate.get().map(HeldCandidate::check_end),
            self.source.get().map(HeldTargetSource::check_end),
            self.backup.get().map(HeldArtifacts::check_end),
            self.export.get().map(HeldPayloads::check_end),
        ]
        .into_iter()
        .flatten()
        {
            result = combine(result, check);
        }
        if let Some(runtime) = self.runtime.get() {
            result = combine(result, runtime.check_identities());
        }
        combine(result, seed.files.check_identities())
    }
}

fn combine<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(format!("{error}；浏览器目标后验同时失败：{after}").into()),
    }
}

pub(super) fn observe<T>(
    backend: &Path,
    reference: &Document,
    target: &Document,
    backup: &Document,
    run: impl FnOnce(RestoreChecks<'_>) -> Result<T>,
) -> Result<T> {
    let Some(session) = CURRENT.with_borrow(Clone::clone) else {
        return run(RestoreChecks::default());
    };
    if session.busy.replace(true) {
        session.failed.set(true);
        return Err("浏览器目标重建不能嵌套".into());
    }
    let result = (|| {
        if !reads::is_active() || backend.as_os_str() != session.backend.as_os_str() {
            return Err("浏览器目标读取窗口或协调根不同".into());
        }
        let stage = session.stage.get();
        if stage == Stage::Full {
            if session.seed.get().is_some() {
                return Err("浏览器首轮只能绑定一个目标".into());
            }
            return run(RestoreChecks::default());
        }
        let seed = session.seed.get().ok_or("浏览器目标缺少完整首检")?;
        require_entry(&seed.entry, reference, target, backup)?;
        if stage == Stage::Terminal {
            return run(RestoreChecks::default());
        }
        session.ready()?;
        session.checkpoint(seed)?;
        let source = session.source.get().ok_or("浏览器目标缺少维护源码保护")?;
        let checks = RestoreChecks {
            projection: None,
            export: Some(session.export.get().ok_or("浏览器目标缺少导出保护")?),
            backup: Some(session.backup.get().ok_or("浏览器目标缺少备份保护")?),
            candidate: Some(session.candidate.get().ok_or("浏览器目标缺少候选保护")?),
            source: Some(source),
        };
        let result = source.with_restore_checkpoint(|| run(checks));
        combine(result, combine(session.checkpoint(seed), session.ready()))
    })();
    session.busy.set(false);
    if result.is_err() {
        session.failed.set(true);
    }
    result
}

fn require_entry(
    entry: &[Value; 3],
    reference: &Document,
    target: &Document,
    backup: &Document,
) -> Result<()> {
    if *entry != [reference, target, backup].map(document::binding) {
        return Err("浏览器参考、正式目标或备份收据漂移".into());
    }
    Ok(())
}

fn require_scope(request: &Value, export: &Value) -> Result<()> {
    if export["result"]["sha256"] != EXPORT
        || request["target"]["scope_id"] != SCOPE
        || request["side"] != "candidate"
        || request["kind"] != "devex-clone-fresh-target-successor"
        || !request["candidate_relationship"].is_object()
    {
        return Err("浏览器目标保护仅适用于原正式导出的独立后继候选".into());
    }
    Ok(())
}

/// 来源、代次和完成登记每次均来自本次重新投影。只保存绑定和不可变原件，
/// 不保留已完成目标、锁、动态观察结果或调用方提供的核验结论。
pub(super) fn bind(
    frame: &Frame<'_>,
    evidence: &Verified<'_>,
    completed: &CompletedIndependentRestore<'_>,
) -> Result<()> {
    let Some(session) = CURRENT.with_borrow(Clone::clone) else {
        return Ok(());
    };
    let target = frame.target.as_ref().ok_or("浏览器目标未正式发布")?;
    let [backup, sources, arm, fresh, product] = frame.evidence.as_slice() else {
        return Err("浏览器目标缺少原始五项绑定".into());
    };
    let descriptor = independent::export_descriptor(frame)?.ok_or("浏览器目标不是正式直建候选")?;
    let request = &evidence.arm.target_request;
    require_scope(&request.document.value, evidence.arm.source_export())?;
    let observed = evidence.arm.observed_target();
    let documents = [
        frame.reference,
        target,
        backup,
        sources,
        arm,
        fresh,
        product,
        &request.document,
        &evidence.arm.source_request,
        completed.registration(),
        completed.running(),
        completed.manifest(),
    ];
    let identity = json!({
        "documents":documents.map(document::binding),
        "execution":request.execution_binding,
        "generation":observed.generation,
        "storage":observed.state,
        "registration":observed.registration,
        "initialized":observed.initialized,
        "files":observed.files,
        "environment":observed.environment,
    });
    if let Some(seed) = session.seed.get() {
        if seed.identity != identity {
            return Err("浏览器目标登记、来源或存储代次发生变化".into());
        }
        return Ok(());
    }
    if session.stage.get() != Stage::Full || !session.busy.get() {
        return Err("浏览器原件只能在首轮完整核验中绑定".into());
    }
    let root = PathBuf::from(document::text(
        &evidence.backup.result["backup_root"],
        "浏览器正式备份目录",
    )?);
    let work = Path::new(document::text(
        &evidence.reference_plan()["work_dir"],
        "浏览器原工作目录",
    )?);
    let files = hold_files(
        work,
        documents.iter().map(|input| input.path.clone()).collect(),
    )?;
    let seed = Seed {
        entry: [frame.reference, target, backup].map(document::binding),
        files,
        identity,
        root,
        export: descriptor.clone(),
        manifest: evidence.backup.manifest.clone(),
        declaration: request.document.value["execution_backend"].clone(),
        publication: request.execution_binding.clone(),
        candidate: sources.value.clone(),
    };
    session
        .seed
        .set(seed)
        .map_err(|_| "浏览器首轮目标被替换".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_requires_exact_successor_and_export() -> Result<()> {
        let request = json!({"target":{"scope_id":SCOPE},"kind":"devex-clone-fresh-target-successor","side":"candidate","candidate_relationship":{}});
        let export = json!({"result":{"sha256":EXPORT}});
        require_scope(&request, &export)?;
        for (key, value) in [
            ("target", json!({"scope_id":"fixture-candidate-v1p16r4"})),
            ("side", json!("base")),
            ("kind", json!("other")),
            ("candidate_relationship", Value::Null),
        ] {
            let mut changed = request.clone();
            changed[key] = value;
            assert!(require_scope(&changed, &export).is_err());
        }
        assert!(require_scope(&request, &json!({"result":{"sha256":"other"}})).is_err());
        Ok(())
    }

    #[test]
    fn browser_entry_rejects_replaced_reference_target_and_backup() -> Result<()> {
        let make = |name: &str| Document {
            path: PathBuf::from(name),
            raw: b"{}".to_vec(),
            value: json!({}),
        };
        let original = [make("reference"), make("target"), make("backup")];
        let entry = original.each_ref().map(document::binding);
        let check = |docs: &[Document; 3]| require_entry(&entry, &docs[0], &docs[1], &docs[2]);
        check(&original)?;
        for index in 0..3 {
            let mut changed = original.clone();
            changed[index].raw = b"[]".to_vec();
            assert!(check(&changed).is_err());
            let mut moved = original.clone();
            moved[index].path = PathBuf::from("elsewhere");
            assert!(check(&moved).is_err());
        }
        Ok(())
    }

    #[test]
    fn browser_session_rejects_nesting_and_clears_failed_state() -> Result<()> {
        let root = Path::new("coordinator");
        scoped(root, |session| {
            assert!(scoped(root, |_| Ok(())).is_err());
            assert!(session.ready().is_err());
            Ok(())
        })?;
        scoped(root, Session::ready)?;
        let window = reads::Window::direct()?;
        assert!(scoped(root, |_| Ok(())).is_err());
        window.finish(Ok(()))
    }

    #[test]
    fn browser_authority_rejects_generation_drift_and_retains_both_failures() -> Result<()> {
        let original = json!({"runtime":{"sha256":"a"},"target_plan":"registered","source_generation":"original"});
        compare(&original, original.clone())?;
        for key in ["runtime", "target_plan", "source_generation"] {
            let mut changed = original.clone();
            changed[key] = Value::Null;
            let after = compare(&original, changed);
            assert!(after.is_err());
            let error = combine::<()>(Err("业务失败".into()), after)
                .unwrap_err()
                .to_string();
            assert!(error.contains("业务失败") && error.contains("权威不一致"));
        }
        assert!(combine(Ok(()), Err("终验失败".into())).is_err());
        Ok(())
    }

    #[test]
    fn browser_protects_files_and_parent_until_handles_drop() -> Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("launch");
        std::fs::create_dir(&folder)?;
        let file = folder.join("receipt.json");
        std::fs::write(&file, b"{}")?;
        let held = hold_files(root.path(), vec![file.clone()])?;
        assert!(std::fs::write(&file, b"[]").is_err());
        assert!(std::fs::rename(&folder, root.path().join("moved")).is_err());
        held.checkpoint()?;
        held.check_identities()?;
        drop(held);
        std::fs::write(&file, b"[]")?;
        Ok(())
    }
}
