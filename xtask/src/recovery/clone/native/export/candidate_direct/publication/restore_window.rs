//! 同一存储锁内复用直建目标的静态投影。首次导出不建立接续历史。
use super::*;

struct Original {
    paths: Paths,
    snapshot: Value,
    result: Value,
}

fn accepted(
    source: &Value,
    stored: &Value,
    launch: &Value,
    snapshot: &Value,
    entry: &Value,
) -> Result<()> {
    if entry["status"] != "passed"
        || !entry["result"].is_object()
        || entry["result"] != source["result"]
        || stored["intent"] != *launch
        || stored["kind"] != IDENTIFICATION
        || stored.get("continuation").is_some()
        || stored.get("seal").is_some()
        || stored["source_generation"] != snapshot["stop"]
        || !stored["source_request"].is_object()
        || !stored["export"].is_object()
        || stored["remote_writes"] != 0
        || stored["restore_qualified"] != false
        || published_identity(&entry["result"], stored)? != *source
    {
        return Err("首次正式导出与原发布、STOP 或登记来源不一致".into());
    }
    Ok(())
}

fn original(backend: &Path, candidate: Option<&Value>) -> Result<Option<Original>> {
    let Some(source) = candidate
        .map(|value| &value["source_export"])
        .filter(|value| value["kind"] == IDENTIFICATION)
    else {
        return Ok(None);
    };
    let binding = &source["result"];
    let file = common::bound_file(backend, binding, "独立恢复导出结果")?;
    let stored = common::read_bound(backend, binding, "独立恢复导出结果")?;
    let paths = export_paths(backend, &file, &stored, source)?;
    if paths.resumed() || stored.get("seal").is_some() {
        return Ok(None);
    }
    let (launch, intent, entry) = history(backend, &paths)?;
    let snapshot = &intent["snapshot"];
    accepted(source, &stored, &launch, snapshot, &entry)?;
    if owner_observation(&paths.root)?.is_some() {
        return Err("首次导出账本仍有控制器".into());
    }
    Ok(Some(Original {
        paths,
        snapshot: snapshot.clone(),
        result: binding.clone(),
    }))
}

struct FirstWindow<'a> {
    root: PathBuf,
    files: Inputs,
    locks: Vec<(&'a Storage, Inputs, Inputs)>,
}

impl<'a> FirstWindow<'a> {
    fn bind(
        backend: &Path,
        work: &Path,
        original: &Original,
        target: &'a Storage,
        source: Option<&'a Storage>,
    ) -> Result<Self> {
        let paths = &original.paths;
        let separate = separate_service(backend, work, &target.directory, &paths.seed)?;
        require_locks(
            separate,
            &paths.seed,
            source.map(|held| held.directory.as_path()),
        )?;
        let mut locks = Vec::new();
        for storage in source.into_iter().chain([target]) {
            storage.check()?;
            let lock = storage.directory.join("run.lock");
            locks.push((
                storage,
                Inputs::directory(&lock)?,
                Inputs::hold_file(&lock.join("owner.json"))?,
            ));
        }
        let files = Inputs::open([
            paths.launch.clone(),
            paths.seed_state(),
            paths.seed.join("manifest.json"),
            paths.request(),
            paths.producers(),
            paths.root.join("manifest.json"),
            paths.root.join("state.json"),
            state::controller_path(&paths.root, ATTEMPT),
            common::bound_file(backend, &original.result, "首次导出签收")?,
            common::bound_file(backend, &original.snapshot["stop"], "首次导出 STOP")?,
        ])?;
        Ok(Self {
            root: paths.root.clone(),
            files,
            locks,
        })
    }

    fn check(&self) -> Result<()> {
        for (storage, lock, owner) in &self.locks {
            lock.check_identities()?;
            owner.check_identities()?;
            storage.check()?;
        }
        self.files.check_identities()?;
        if owner_observation(&self.root)?.is_some() {
            return Err("恢复期间首次正式导出再次出现控制器".into());
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        let locks = self.locks.iter().try_for_each(|(_, lock, owner)| {
            lock.check()?;
            owner.check()
        });
        combine(self.files.check(), combine(locks, self.check()))
    }
}

fn require_locks(separate: bool, seed: &Path, source: Option<&Path>) -> Result<()> {
    match (separate, source) {
        (false, None) => Ok(()),
        (true, Some(actual)) if actual == seed => Ok(()),
        _ => Err("首次导出的共享或独立服务与持有的原服务锁不符".into()),
    }
}

enum Window<'a> {
    Original(FirstWindow<'a>),
    Resumed(Box<RestoreHistory>),
}

pub(in crate::recovery) struct RestoreWindow<'a>(Window<'a>);

impl<'a> RestoreWindow<'a> {
    pub(in crate::recovery) fn claim_independent_source(
        backend: &Path,
        work: &Path,
        target: &Path,
        candidate: Option<&Value>,
    ) -> Result<Option<Storage>> {
        let Some(first) = original(backend, candidate)? else {
            return RestoreHistory::claim_independent_source(backend, work, target, candidate);
        };
        let seed = &first.paths.seed;
        if !separate_service(backend, work, target, seed)? {
            return Ok(None);
        }
        Storage::acquire_independent_source(
            backend,
            work,
            target,
            seed,
            &first.snapshot["seed_manifest"],
            &first.snapshot["storage_state"],
        )
        .map(Some)
    }

    pub(in crate::recovery) fn open(
        backend: &Path,
        work: &Path,
        target: &'a Storage,
        source: Option<&'a Storage>,
        candidate: Option<&Value>,
    ) -> Result<Option<Self>> {
        let Some(first) = original(backend, candidate)? else {
            return Ok(
                RestoreHistory::open(backend, work, target, source, candidate)?
                    .map(|value| Self(Window::Resumed(Box::new(value)))),
            );
        };
        let held = FirstWindow::bind(backend, work, &first, target, source)?;
        // 持有后重新从已登记的绑定读取，拒绝打开句柄之前的替换。
        let result = (|| {
            let confirmed = original(backend, candidate)?.ok_or("首次导出模式变化")?;
            if confirmed.result != first.result
                || confirmed.paths.root != held.root
                || confirmed.snapshot != first.snapshot
            {
                return Err("首次导出持有前后绑定变化".into());
            }
            held.check()
        })();
        if let Err(error) = result {
            return combine(Err(error), held.finish());
        }
        Ok(Some(Self(Window::Original(held))))
    }

    pub(in crate::recovery) fn checkpoint<T>(
        &self,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        match &self.0 {
            Window::Resumed(history) => history.checkpoint(action),
            Window::Original(held) => {
                held.check()?;
                combine(action(), held.check())
            }
        }
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        match &self.0 {
            Window::Resumed(history) => history.finish(),
            Window::Original(held) => held.finish(),
        }
    }
}

#[cfg(test)]
#[path = "restore_window_tests.rs"]
mod tests;
