use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Result,
    cli::{SeedSourceOperation, SeedSourceOptions},
    recovery::clone::native::{
        digest, json as document,
        lifecycle::lock::{self, LockSnapshot, ProcessGuard},
        resources::common,
    },
};

use super::{
    super::{
        pre_producer_attempt, retry_observer::interrupted, retry_prefix, verify_host_boot_proof,
    },
    ledger::{Ledger, database_prefix, directory_id},
};

const OBSERVER: &str = r"D:\project\rustProject\ryframe\ryframe\.local-tests\20261129-h-source-verify-before-retry-g0097-r1";
const ARCHIVE: &str = "reboot-interruption";
const INTENT: &str = "intent.json";

pub(super) fn run(backend: &Path, options: &SeedSourceOptions) -> Result<Value> {
    let write = options.operation == SeedSourceOperation::H97InterruptionClose;
    if options.write != write
        || !matches!(
            options.operation,
            SeedSourceOperation::H97InterruptionStatus | SeedSourceOperation::H97InterruptionClose
        )
    {
        return Err("第 97 代重启观察与收口的写入授权不符".into());
    }
    let run = &options.run_dir;
    let selected = options
        .request
        .as_deref()
        .ok_or("必须明确绑定原 START --request")?;
    let ledger = Ledger::capture(backend, run, selected)?;
    let guard = write
        .then(|| ProcessGuard::acquire_existing(run))
        .transpose()?;
    let frame = Frame::capture(backend, run, ledger)?;
    let observation = frame.observe()?;
    if let Some(guard) = guard.as_ref() {
        frame.close(guard, &observation)?;
    }
    frame.status(write, &observation)
}

struct Frame<'a> {
    backend: &'a Path,
    run: &'a Path,
    ledger: Ledger,
    generation: PathBuf,
    destination: PathBuf,
    original: LockSnapshot,
}

struct Observation {
    boot: Value,
    inputs: Value,
    owner: interrupted::Observation,
}

impl<'a> Frame<'a> {
    fn capture(backend: &'a Path, run: &'a Path, ledger: Ledger) -> Result<Self> {
        let generation = run.join("g0097");
        let destination = generation.join(ARCHIVE);
        let original = lock::lock_snapshot(run)?;
        ledger.check(backend)?;
        Ok(Self {
            backend,
            run,
            ledger,
            generation,
            destination,
            original,
        })
    }

    fn observe(&self) -> Result<Observation> {
        let archived = self.destination.join("run.lock");
        let (directory, id, descriptor, original_owner) = self.owner_binding(&archived)?;
        let owner = interrupted::observe(
            &self.ledger.start,
            &self.generation,
            Path::new(OBSERVER),
            &descriptor,
            &directory.join("owner.json"),
        )?;
        let boot = owner.host_boot().clone();
        let boot_ticks = verify_host_boot_proof(&boot)?;
        let opening = self.opening()?;
        let database = database_prefix(self.backend, &opening.databases)?;
        let roles = self
            .ledger
            .roles(self.backend, &self.generation, boot_ticks)?;
        let inputs = json!({
            "start":self.ledger.start,"manifest":self.ledger.manifest,
            "state":self.ledger.state,"owner":descriptor,"owner_json":original_owner,
            "lock_identity":id,"observer":owner.evidence(),"roles":roles,
            "opening":{"intent":opening.intent,"files":opening.files},
            "database_prefix":database,
        });
        self.ledger.check(self.backend)?;
        lock::check_recovery_snapshot(self.run, &self.original)?;
        owner.verify_originals(&directory.join("owner.json"))?;
        Ok(Observation {
            boot,
            inputs,
            owner,
        })
    }

    fn opening(&self) -> Result<retry_prefix::Prefix> {
        let prefix = retry_prefix::read(
            self.backend,
            &self.generation.join(pre_producer_attempt::DIRECTORY),
        )?;
        let audit = common::read_bound(self.backend, &prefix.intent, "第 97 代原接续意图")?;
        pre_producer_attempt::check(self.backend, &self.generation, &self.ledger.start, &audit)?;
        Ok(prefix)
    }

    fn owner_binding(&self, archive: &Path) -> Result<(PathBuf, (u64, u64), Value, Value)> {
        if let Some((id, binding, owner)) = &self.original {
            if archive.try_exists()? {
                return Err("原处和档案同时存在控制锁，保留现场".into());
            }
            return Ok((
                self.run.join("run.lock"),
                *id,
                binding.clone(),
                owner.clone(),
            ));
        }
        let intent = self.read_intent()?.ok_or("原控制锁和完整移交意图均缺失")?;
        let id = directory_id(archive)?;
        let owner = archived_owner(self.backend, archive)?;
        let saved = &intent["inputs"];
        if serde_json::to_value(id)? != saved["lock_identity"] || owner != saved["owner_json"] {
            return Err("归档锁目录或原持有人内容变化".into());
        }
        Ok((archive.to_path_buf(), id, saved["owner"].clone(), owner))
    }

    fn close(&self, guard: &ProcessGuard, observed: &Observation) -> Result<()> {
        guard.check()?;
        if self.original.is_none() {
            return self.check_intent(observed).map(|_| ());
        }
        let original = self.run.join("run.lock");
        let archive = self.destination.join("run.lock");
        let intent = self.destination.join(INTENT);
        self.prepare_directory()?;
        let parent_id = directory_id(&self.destination)?;
        if self.read_intent()?.is_none() {
            document::publish_new(
                &intent,
                &json!({
                    "format_version":1,"kind":"h97-source-verification-reboot-interruption",
                    "host_boot":observed.boot,"inputs":observed.inputs,
                }),
                "第 97 代重启收口意图",
            )?;
        }
        self.check_intent(observed)?;
        let intent = common::binding(&intent)?;
        self.recheck(guard, observed, &original, &intent, parent_id)?;
        archive_lock(&original, &archive)?;
        guard.check()?;
        self.ledger.check(self.backend)?;
        lock::check_recovery_snapshot(self.run, &None)?;
        observed
            .owner
            .verify_originals(&archive.join("owner.json"))?;
        common::bound_file(self.backend, &intent, "已封口的原移交意图")?;
        if archived_owner(self.backend, &archive)? != observed.inputs["owner_json"]
            || serde_json::to_value(directory_id(&archive)?)? != observed.inputs["lock_identity"]
            || directory_id(&self.destination)? != parent_id
        {
            return Err("原控制锁归档后的物理身份或成员变化，保留现场".into());
        }
        Ok(())
    }

    fn recheck(
        &self,
        guard: &ProcessGuard,
        observed: &Observation,
        lock: &Path,
        intent: &Value,
        parent_id: (u64, u64),
    ) -> Result<()> {
        guard.check()?;
        self.ledger.check(self.backend)?;
        lock::check_recovery_snapshot(self.run, &self.original)?;
        observed.owner.verify_originals(&lock.join("owner.json"))?;
        let prefix = self.opening()?;
        if database_prefix(self.backend, &prefix.databases)? != observed.inputs["database_prefix"]
            || prefix.files
                != observed.inputs["opening"]["files"]
                    .as_array()
                    .ok_or("原开场成员无效")?
                    .as_slice()
            || prefix.intent != observed.inputs["opening"]["intent"]
            || self.ledger.roles(
                self.backend,
                &self.generation,
                verify_host_boot_proof(&observed.boot)?,
            )? != observed.inputs["roles"]
            || directory_id(&self.destination)? != parent_id
            || self.destination.join("run.lock").try_exists()?
        {
            return Err("移交前现场变化，保留原控制锁".into());
        }
        common::bound_file(self.backend, intent, "待封口的原移交意图")?;
        guard.check()
    }

    fn prepare_directory(&self) -> Result<()> {
        match fs::symlink_metadata(&self.destination) {
            Ok(_) => {
                self.check_layout()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                common::ensure_new_directory(self.backend, &self.destination, "第 97 代重启闭合")?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    fn check_layout(&self) -> Result<()> {
        common::local_directory(self.backend, &self.destination, "第 97 代重启闭合")?;
        for entry in fs::read_dir(&self.destination)?.take(3) {
            let name = entry?.file_name();
            if name != INTENT && name != "run.lock" {
                return Err("收口目录含未登记成员，保留现场".into());
            }
        }
        Ok(())
    }

    fn read_intent(&self) -> Result<Option<Value>> {
        if !self.destination.try_exists()? {
            return Ok(None);
        }
        self.check_layout()?;
        let path = self.destination.join(INTENT);
        if !path.try_exists()? {
            return Ok(None);
        }
        common::common_file(self.backend, &path, "第 97 代重启收口意图")?;
        let value = document::read(&path)?;
        document::exact(
            &value,
            &["format_version", "kind", "host_boot", "inputs"],
            "第 97 代收口意图",
        )?;
        if value["format_version"] != 1
            || value["kind"] != "h97-source-verification-reboot-interruption"
        {
            return Err("已登记的收口意图类型不同".into());
        }
        Ok(Some(value))
    }

    fn check_intent(&self, observed: &Observation) -> Result<Value> {
        let intent = self.read_intent()?.ok_or("缺少第 97 代原收口意图")?;
        let boot = verify_host_boot_proof(&intent["host_boot"])?;
        let current = verify_host_boot_proof(&observed.boot)?;
        if intent["inputs"] != observed.inputs || boot.abs_diff(current) > 60 * 10_000_000 {
            return Err("原收口意图与当前证据或 Windows 启动时刻不一致，保留现场".into());
        }
        common::binding(&self.destination.join(INTENT))
    }

    fn status(&self, write: bool, observed: &Observation) -> Result<Value> {
        let closed = write || self.original.is_none();
        let receipt = if closed {
            self.check_intent(observed)?
        } else {
            Value::Null
        };
        Ok(json!({
            "status":if closed {"h97_source_verification_interruption_closed"}
                     else {"h97_source_verification_interruption_observed"},
            "attempt":97,"closure":receipt,"sealed_database_commands":18,
            "database_commands_reused":0,"remote_writes":0,"restore_qualified":false,
        }))
    }
}

fn archived_owner(backend: &Path, path: &Path) -> Result<Value> {
    common::local_directory(backend, path, "归档的原运行锁")?;
    let mut entries = fs::read_dir(path)?;
    if entries
        .next()
        .transpose()?
        .is_none_or(|entry| entry.file_name() != "owner.json")
        || entries.next().transpose()?.is_some()
    {
        return Err("归档的原运行锁必须仅包含原 owner.json".into());
    }
    let owner = path.join("owner.json");
    common::common_file(backend, &owner, "归档的原控制锁 owner")?;
    let metadata = fs::symlink_metadata(&owner)?;
    if digest::linked(&metadata) || common::link_count_for(&owner, &metadata)? != 1 {
        return Err("归档持有人收据必须是独立文件".into());
    }
    document::read(&owner)
}

fn archive_lock(original: &Path, archive: &Path) -> Result<()> {
    // Windows MoveFile 对已有目的节点失败；同卷目录改名是移交提交点。
    winsafe::MoveFile(
        &common::windows_path(original)?,
        &common::windows_path(archive)?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_only_into_an_unoccupied_path_and_preserves_owner_identity() {
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("run.lock");
        let target = work.path().join("archived.lock");
        fs::create_dir(&source).unwrap();
        let owner = source.join("owner.json");
        fs::write(&owner, b"original owner").unwrap();
        let directory = directory_id(&source).unwrap();
        let file = same_file::Handle::from_path(&owner).unwrap();

        fs::create_dir(&target).unwrap();
        assert!(archive_lock(&source, &target).is_err());
        assert_eq!(directory_id(&source).unwrap(), directory);
        fs::remove_dir(&target).unwrap();
        drop(file);

        let owner_identity =
            common::device_inode_for(&owner, &fs::symlink_metadata(&owner).unwrap()).unwrap();
        archive_lock(&source, &target).unwrap();
        assert!(!source.try_exists().unwrap());
        assert_eq!(directory_id(&target).unwrap(), directory);
        let archived = target.join("owner.json");
        assert_eq!(
            common::device_inode_for(&archived, &fs::symlink_metadata(&archived).unwrap()).unwrap(),
            owner_identity
        );
        assert_eq!(fs::read(&archived).unwrap(), b"original owner");
    }
}
