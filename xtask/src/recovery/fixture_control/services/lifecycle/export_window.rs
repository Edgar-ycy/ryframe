//! 备份只读窗口。锁内持有两代原件，逐次验证身份和现场，首尾重验完整血缘。
use super::*;
use crate::recovery::clone::native::{
    cache::{RemountWindow, SuccessorWindow},
    digest,
    lifecycle::{identity, lock},
    resources::common,
    target_verify::guard::Inputs,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
};

pub(in crate::recovery) struct ExportWindow {
    backend: PathBuf,
    seed: PathBuf,
    run: PathBuf,
    snapshot: Value,
    incident: Value,
    result: Value,
    lineage: Value,
    owner: lock::LockSnapshot,
    files: Inputs,
    directories: Vec<Boundary>,
    data: Inputs,
    request: Value,
    original: Value,
    successor: Value,
    cache: Cache,
}

enum Cache {
    Original(Box<RemountWindow>),
    Successor(Box<SuccessorWindow>, Value),
}

impl Cache {
    fn check(&self) -> Result<()> {
        match self {
            Self::Original(w) => w.check(),
            Self::Successor(w, _) => w.check(),
        }
    }
    fn finish(&self) -> Result<()> {
        match self {
            Self::Original(w) => w.finish(),
            Self::Successor(w, _) => w.finish(),
        }
    }
}

impl ExportWindow {
    pub(in crate::recovery) fn open(
        backend: &Path,
        seed: &Path,
        snapshot: &Value,
        incident: &Value,
        result: &Value,
        lineage: &Value,
        restore: bool,
    ) -> Result<Self> {
        let export = seed.join("candidate-source-export");
        let run = export.join("rustfs-successor");
        let owner = lock::lock_snapshot(seed)?;
        check_locks(seed, &run, &owner)?;
        check(
            owner.as_ref().is_some_and(|(_, _, value)| {
                value["manifest_sha256"] == snapshot["seed_manifest"]["sha256"]
            }),
            "原服务运行锁未绑定冻结服务清单",
        )?;
        let mut paths = BTreeSet::new();
        let mut directories = Vec::new();
        // 原导出根下允许另行登记 resumed；不递归持有该可写工作目录。
        for directory in [
            seed.to_owned(),
            seed.join("results"),
            seed.join("rustfs"),
            seed.join("redis"),
            seed.join("buckets"),
            export.join("results"),
            run.clone(),
            run.join("results"),
            run.join("rustfs"),
        ] {
            common::local_directory(backend, &directory, "原服务或后继证据目录")?;
            directories.push(Boundary::open(directory, &mut paths)?);
        }
        let manifest = common::read_bound(backend, &snapshot["seed_manifest"], "原服务清单")?;
        let bootstrap = common::read_bound(backend, &manifest["bootstrap"], "原服务环境")?;
        let bootstrap_file = Path::new(text(&manifest["bootstrap"], "path")?);
        let config = PathBuf::from(text(&bootstrap, "config_dir")?);
        directories.push(Boundary::open(config, &mut paths)?);
        paths.insert(
            bootstrap_file
                .parent()
                .ok_or("原环境目录缺失")?
                .join("environment.json"),
        );
        paths.insert(export.join("manifest.json"));
        paths.insert(seed.join("run.lock").join("owner.json"));
        let observation = &incident["observation"];
        let record = &incident["record"];
        let review = common::read_bound(backend, &observation["review"], "卷事件审阅")?;
        for descriptor in [
            &snapshot["admission"],
            &manifest["review"],
            &manifest["bootstrap"],
            &observation["review"],
            &record["failure"],
            &record["controller"],
            &record["state"],
            &record["request"],
            &record["intent"],
        ] {
            paths.insert(common::bound_file(backend, descriptor, "服务窗口原件")?);
        }
        for key in ["rustfs-access-key.txt", "rustfs-secret-key.txt"] {
            paths.insert(common::bound_file(
                backend,
                &bootstrap["secret_files"][key],
                "原存储凭据",
            )?);
        }
        let request = read(&run.join("rustfs/request.json"))?;
        let data = Inputs::directory(&common::directory_identity(
            backend,
            &request["data_directory"],
        )?)?;
        let original =
            common::read_bound(backend, &snapshot["storage"]["rustfs"]["tree"], "首代树")?;
        let successor = common::read_bound(backend, &result["storage"]["tree"], "后继树")?;
        for role in ["supervisor", "process"] {
            let tool = Path::new(text(&successor[role], "executable")?);
            paths.insert(crate::local_test_path::validate_external_existing_file(
                tool,
            )?);
        }
        let redis_request = seed.join("redis/request.json");
        let redis_runtime = seed.join("redis/runtime.json");
        let successor_cache = if restore {
            crate::recovery::clone::native::cache::candidate::successor::for_restore(
                backend, seed, snapshot, lineage,
            )?
        } else {
            None
        };
        if successor_cache.is_some() {
            let root = export.join("redis-successor");
            directories.push(Boundary::open(root.clone(), &mut paths)?);
            directories.push(Boundary::open(root.join("redis"), &mut paths)?);
        }
        let files = Inputs::open(paths)?;
        check(
            read(&run.join("rustfs/request.json"))? == request
                && common::read_bound(backend, &observation["review"], "卷事件审阅")? == review,
            "打开保护句柄期间存储请求或卷事件审阅发生变化",
        )?;
        let cache = if let Some(evidence) = successor_cache {
            Cache::Successor(
                Box::new(SuccessorWindow::open(backend, &evidence)?),
                evidence,
            )
        } else {
            Cache::Original(Box::new(RemountWindow::open(
                backend,
                &read(&redis_request)?,
                &read(&redis_runtime)?,
                &review["events"],
                &result["redis"],
            )?))
        };
        let window = Self {
            backend: backend.to_owned(),
            seed: seed.to_owned(),
            run,
            owner,
            files,
            directories,
            data,
            snapshot: snapshot.clone(),
            incident: incident.clone(),
            result: result.clone(),
            lineage: lineage.clone(),
            request,
            original,
            successor,
            cache,
        };
        window.verify()?;
        window.check()?;
        Ok(window)
    }

    fn verify(&self) -> Result<()> {
        if let Cache::Successor(_, evidence) = &self.cache {
            let current = super::restore_lineage(
                &self.backend,
                &self.seed,
                &self.snapshot,
                &self.incident,
                &self.result,
                &self.lineage,
            )?;
            return check(current.as_ref() == Some(evidence), "候选缓存后继窗口漂移");
        }
        check(
            super::verify_lineage(
                &self.backend,
                &self.seed,
                &self.snapshot,
                &self.incident,
                &self.result,
                true,
            )? == self.lineage,
            "备份窗口的完整存储血缘与登记不符",
        )
    }

    fn boundary(&self) -> Result<()> {
        check_locks(&self.seed, &self.run, &self.owner)?;
        self.files.check_identities()?;
        self.data.check_identities()?;
        common::directory_identity(&self.backend, &self.request["data_directory"])?;
        for directory in &self.directories {
            directory.check()?;
        }
        Ok(())
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.boundary()?;
        self.cache.check()?;
        observation::no_close_receipts(&self.original)?;
        let identities = observation::identities(
            &mut readonly::NativeRuntime::new(&self.backend),
            &self.original,
        )?;
        check(
            identities == json!({"supervisor":"missing","monitor":"missing","process":"missing"}),
            "原 RustFS 监督树不再符合外部终止记录",
        )?;
        export_storage::verify_running(
            &self.backend,
            &self.request,
            &self.result["storage"],
            &self.successor,
        )?;
        check_locks(&self.seed, &self.run, &self.owner)
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        self.boundary()?;
        self.cache.finish()?;
        self.verify()?;
        self.files.check()?;
        self.boundary()
    }
}

fn check_locks(seed: &Path, run: &Path, expected: &lock::LockSnapshot) -> Result<()> {
    let (_, _, owner) = expected.as_ref().ok_or("备份缺少原服务运行锁")?;
    let export = run.parent().ok_or("后继缺少原导出目录")?;
    lock::check_recovery_snapshot(seed, expected)?;
    ProcessGuard::require_existing_named_held(seed, "run-control.guard")?;
    check(
        owner["identity"] == identity::current()?
            && lock::owner_observation(export)?.is_none()
            && lock::owner_observation(run)?.is_none(),
        "备份必须由当前控制器独占原服务，原导出和后继必须已释放",
    )
}

// 日志只观察文件身份，避免阻止正在运行的产品追加日志。其他固定文件由 Inputs 持有。
#[derive(PartialEq, Eq)]
enum Entry {
    Directory,
    File,
    Mutable((u64, u64)),
}
type Entries = BTreeMap<OsString, Entry>;

pub(super) struct Boundary {
    path: PathBuf,
    directory: Inputs,
    entries: Entries,
}

impl Boundary {
    pub(super) fn open(path: PathBuf, files: &mut BTreeSet<PathBuf>) -> Result<Self> {
        let directory = Inputs::directory(&path)?;
        let entries = members(&path)?;
        for (name, entry) in &entries {
            if *entry == Entry::File {
                files.insert(path.join(name));
            }
        }
        Ok(Self {
            path,
            directory,
            entries,
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        self.directory.check_identities()?;
        check(
            self.entries == members(&self.path)?,
            "备份窗口的固定成员、文件类型或可写日志身份变化",
        )
    }
}

fn members(path: &Path) -> Result<Entries> {
    let mut entries = Entries::new();
    for item in fs::read_dir(path)? {
        let item = item?;
        let metadata = item.metadata()?;
        check(!digest::linked(&metadata), "备份证据目录含链接或重解析点")?;
        let name = item.file_name();
        let entry = if metadata.is_dir() {
            Entry::Directory
        } else if !metadata.is_file() {
            return Err("备份证据目录含未知类型".into());
        } else if matches!(
            name.to_str(),
            Some(
                "stdout.log"
                    | "stderr.log"
                    | "redis.stdout.log"
                    | "redis.stderr.log"
                    | "run-control.guard"
            )
        ) {
            Entry::Mutable(common::device_inode_for(&item.path(), &metadata)?)
        } else {
            Entry::File
        };
        entries.insert(name, entry);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_window_rejects_new_receipts_swapped_logs_or_missing_configuration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("receipts");
        fs::create_dir(&root)?;
        let config = root.join("app.test.toml");
        let log = root.join("stdout.log");
        fs::write(&config, "")?;
        fs::write(&log, "")?;
        let mut paths = BTreeSet::new();
        let boundary = Boundary::open(root.clone(), &mut paths)?;
        assert_eq!(paths, BTreeSet::from([config.clone()]));
        let files = Inputs::open(paths)?;
        fs::write(&log, "running")?;
        boundary.check()?;
        files.check_identities()?;
        for name in [
            "actor-failed.json",
            "rustfs-tree-old-control.json",
            "exited.json",
        ] {
            fs::write(root.join(name), "{}")?;
            assert!(boundary.check().is_err());
            fs::remove_file(root.join(name))?;
            boundary.check()?;
        }
        let original = temp.path().join("original.log");
        fs::rename(&log, &original)?;
        fs::write(&log, "running")?;
        assert!(boundary.check().is_err());
        fs::remove_file(&log)?;
        fs::rename(original, &log)?;
        boundary.check()?;
        drop(files);
        fs::remove_file(config)?;
        assert!(boundary.check().is_err());
        Ok(())
    }
}
