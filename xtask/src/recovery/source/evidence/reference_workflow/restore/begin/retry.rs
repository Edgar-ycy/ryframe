//! 只允许未调用维护程序的指定前像拒绝在原目录留下一个后继。
use super::super::super::unlinked;
use super::{Document, Inputs, Result, common, document, path, receipt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const SUCCESSOR: &str = "retry-0001";
#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/retry_tests.rs"]
mod tests;
const OLD: &str = "restore-begin-candidate";
const FAILURE: &str = "preimage-failure.json";
const OWNER: &str = "reference-owner.json";
const REJECTION: &str = "任务失败：正式备份必须覆盖目标全部非保留表\r\n";
const SOURCES: [&str; 5] = [
    "reference_plan",
    "target_plan",
    "runtime_registration",
    "backup_receipt",
    "manifest",
];

pub(super) fn is_successor(directory: &Path) -> bool {
    directory.file_name().is_some_and(|name| name == SUCCESSOR)
}

pub(super) fn select(original: PathBuf) -> Result<PathBuf> {
    let child = original.join(SUCCESSOR);
    match fs::symlink_metadata(&child) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(original),
        Err(error) => Err(error.into()),
        Ok(_) => {
            unlinked(&child)?;
            members(&original, &[FAILURE, SUCCESSOR])?;
            Ok(child)
        }
    }
}

fn members(dir: &Path, names: &[&str]) -> Result<()> {
    let mut expected = names
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !expected.remove(name.to_str().ok_or("事故目录成员名称无效")?) {
            return Err("前像拒绝目录含未知成员，禁止重放".into());
        }
    }
    if !expected.is_empty() {
        return Err("前像拒绝目录缺少原始成员".into());
    }
    Ok(())
}

fn identity(file: &Path, dir: bool) -> Result<Value> {
    unlinked(file)?;
    let metadata = fs::symlink_metadata(file)?;
    if !(if dir {
        metadata.is_dir()
    } else {
        metadata.is_file() && common::link_count_for(file, &metadata)? == 1
    }) {
        return Err("接续要求原目录或单链接普通文件".into());
    }
    let (device, inode) = common::device_inode_for(file, &metadata)?;
    Ok(json!({"device":device,"inode":inode}))
}

fn stream(file: &Path, bytes: &[u8]) -> Result<Value> {
    if fs::metadata(file)?.len() != bytes.len() as u64 || fs::read(file)? != bytes {
        return Err("旧维护日志或标准输出与指定前像拒绝不同".into());
    }
    Ok(json!({"path":file,"bytes":bytes.len(),"sha256":hex::encode(Sha256::digest(bytes))}))
}

pub(super) struct Admission {
    pub(super) work: Value,
    original: PathBuf,
    ticket: Document,
    guards: Vec<Inputs>,
    captured: Value,
    sealed: OnceLock<(Document, Inputs, Inputs)>,
}

impl Admission {
    pub(super) fn before(backend: &Path, ticket: &Path, original: &Path) -> Result<Self> {
        let prior = Self::read(backend, ticket, original)?;
        members(path(&prior.work["work_dir"])?, &[OWNER, OLD])?;
        prior.check()?;
        Ok(prior)
    }

    fn read(backend: &Path, ticket: &Path, original: &Path) -> Result<Self> {
        let work = original.parent().ok_or("接续缺少原工作目录")?;
        let parent = work.parent().ok_or("接续缺少工作目录父级")?;
        if original != work.join(OLD) || ticket.starts_with(work) {
            return Err("接续仅接受独立候选事故及目录外签收".into());
        }
        let ticket = document::read(ticket, backend, "前像拒绝签收")?;
        let log = path(&ticket.value["log"]["path"])?;
        let stdout = path(&ticket.value["stdout"]["path"])?;
        let logs = log.parent().ok_or("缺少原受管日志目录")?;
        if log != logs.join("p15-restore-begin-r260.log")
            || stdout != logs.join("p15-restore-begin-r260.stdout.json")
            || logs.starts_with(work)
        {
            return Err("前像拒绝日志与空输出必须来自同一原受管目录".into());
        }
        let owner = work.join(OWNER);
        let failure = original.join(FAILURE);
        let mut guards = [
            parent,
            work,
            original,
            logs,
            ticket.path.parent().ok_or("缺少签收父目录")?,
        ]
        .map(Inputs::directory)
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        let files = [
            owner.as_path(),
            failure.as_path(),
            ticket.path.as_path(),
            log,
            stdout,
        ];
        for file in files {
            identity(file, false)?;
        }
        guards.push(Inputs::open(files.map(Path::to_path_buf))?);
        ticket.assert_unchanged()?;
        let owner = document::read(&owner, backend, "原归属")?;
        let failure = document::read(&failure, backend, "原前像拒绝")?;
        let rejected = json!({"format_version":1,"kind":"reference-restore-begin-result","status":"preimage_rejected","maintenance_invoked":false});
        if failure.raw != document::canonical_bytes(&rejected)? {
            return Err("原前像失败无法确认未调用维护程序".into());
        }
        let mut expected = json!({"format_version":1,"kind":"independent-preimage-retry",
            "owner":document::binding(&owner),"failure":document::binding(&failure),
            "log":stream(log,REJECTION.as_bytes())?,"stdout":stream(stdout,b"")?});
        for field in SOURCES {
            document::binding_shape(&ticket.value[field], "接续原输入")?;
            expected[field] = ticket.value[field].clone();
        }
        if ticket.value != expected {
            return Err("事故签收字段或原证据绑定不符".into());
        }
        let captured = json!({"work_parent":identity(parent,true)?,"failure_directory":identity(original,true)?,
            "failure":identity(&failure.path,false)?,"log_parent":identity(logs,true)?,"log":identity(log,false)?,
            "stdout":identity(stdout,false)?,"ticket":identity(&ticket.path,false)?,
            "ticket_parent":identity(ticket.path.parent().ok_or("缺少签收父目录")?,true)?});
        let work = json!({"work_dir":work,"directory_identity":identity(work,true)?,
            "owner":document::binding(&owner),"owner_identity":identity(&owner.path,false)?});
        Ok(Self {
            work,
            original: original.into(),
            ticket,
            guards,
            captured,
            sealed: OnceLock::new(),
        })
    }

    pub(super) fn matches(&self, bindings: &Value) -> Result<()> {
        if SOURCES
            .iter()
            .any(|key| self.ticket.value[*key] != bindings[*key])
        {
            return Err("接续签收与原登记、计划或备份不同".into());
        }
        Ok(())
    }

    pub(super) fn child(&self) -> PathBuf {
        self.original.join(SUCCESSOR)
    }

    pub(super) fn locked(&self, output: &Path) -> Result<()> {
        self.check()?;
        let mut expected = vec![OWNER, OLD, ".reference-lock"];
        if self.sealed.get().is_some() && output.try_exists()? {
            expected.push(
                output
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("运行记录名称无效")?,
            );
        }
        members(path(&self.work["work_dir"])?, &expected)
    }

    fn lineage(&self) -> Result<Value> {
        Ok(
            json!({"format_version":1,"kind":"independent-preimage-retry-lineage",
            "ticket":document::binding(&self.ticket),"reference_work":self.work,
            "first_observed":self.captured,"successor_identity":identity(&self.child(),true)?}),
        )
    }

    pub(super) fn seal(&self, backend: &Path, directory: &Path) -> Result<()> {
        if directory != self.child() {
            return Err("前像接续仅允许固定后继".into());
        }
        let held = Inputs::directory(directory)?;
        members(directory, &[])?;
        members(&self.original, &[FAILURE, SUCCESSOR])?;
        self.check_guards()?;
        let seal = receipt::publish(backend, &directory.join("retry.json"), &self.lineage()?)?;
        self.bind(seal, held)
    }

    fn bind(&self, seal: Document, held: Inputs) -> Result<()> {
        let guard = Inputs::open([seal.path.clone()])?;
        identity(&seal.path, false)?;
        seal.assert_unchanged()?;
        if seal.value != self.lineage()? {
            return Err("接续签收或首次观察的文件身份已变化".into());
        }
        self.sealed
            .set((seal, held, guard))
            .map_err(|_| "前像接续不得重复封口")?;
        self.check()
    }

    pub(super) fn sealed(&self) -> Result<&Document> {
        self.check()?;
        Ok(&self.sealed.get().ok_or("接续血缘尚未封口")?.0)
    }

    pub(super) fn restore(
        backend: &Path,
        directory: &Path,
        intent: &Value,
    ) -> Result<Option<Self>> {
        let bindings = &intent["bindings"];
        if !is_successor(directory) {
            if bindings.get("preimage_retry").is_some() {
                return Err("首次开始登记不得携带接续血缘".into());
            }
            return Ok(None);
        }
        let seal = receipt::bound(
            backend,
            &directory.join("retry.json"),
            &bindings["preimage_retry"],
        )?;
        let ticket = &seal.value["ticket"];
        let prior = Self::read(
            backend,
            path(&ticket["path"])?,
            directory.parent().ok_or("缺少原拒绝目录")?,
        )?;
        if intent["reference_work"] != prior.work {
            return Err("接续工作目录归属不符".into());
        }
        prior.matches(bindings)?;
        prior.bind(seal, Inputs::directory(directory)?)?;
        Ok(Some(prior))
    }

    fn check_guards(&self) -> Result<()> {
        for guard in &self.guards {
            guard.check()?;
        }
        Ok(())
    }

    pub(super) fn check(&self) -> Result<()> {
        self.check_guards()?;
        if let Some((seal, dir, file)) = self.sealed.get() {
            dir.check()?;
            file.check()?;
            seal.assert_unchanged()?;
            members(&self.original, &[FAILURE, SUCCESSOR])
        } else {
            members(&self.original, &[FAILURE])
        }
    }

    #[cfg(windows)]
    pub(super) fn checkpoint(&self) -> Result<()> {
        let (_, dir, file) = self.sealed.get().ok_or("接续血缘未封口")?;
        for guard in &self.guards {
            guard.check_identities()?;
        }
        dir.check_identities()?;
        file.check_identities()?;
        members(&self.original, &[FAILURE, SUCCESSOR])
    }
}
