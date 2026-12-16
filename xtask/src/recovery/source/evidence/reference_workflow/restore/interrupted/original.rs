//! 在获取本次短期工作锁之前封存失败目录的成员与原始意图。
use super::{Document, Result, document, path};
use crate::{
    recovery::{
        clone::native::{digest, target_verify::guard::Inputs},
        inputs::{domain, measurement::intents},
    },
    utc_timestamp::rfc3339_order_key,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Original {
    pub(super) request: Value,
    pub(super) failed: Document,
    pub(super) writes: Value,
    pub(super) execution: PathBuf,
    members: BTreeSet<PathBuf>,
    files: Inputs,
    root: Inputs,
}

impl Original {
    pub(super) fn read(backend: &Path, input: &Value, directory: &Path) -> Result<Self> {
        let (_, reference) = document::bound_file(backend, &input["reference_plan"], "原参考计划")?;
        let (_, target) = document::bound_file(backend, &input["target_plan"], "原目标计划")?;
        let plan = super::super::begin::independent_plan(&reference, &target)?;
        let work = path(&plan["work_dir"])?;
        let (_, failed) = document::bound_file(backend, &input["failed"], "原中断收据")?;
        if failed.path != work.join("restore-candidate.json") || directory.parent() != work.parent()
        {
            return Err("中断观察必须独立于原复制目录并同属原登记父目录".into());
        }
        let root = Inputs::directory(work)?;
        let members = members(work, false)?;
        let mut paths = members
            .iter()
            .filter(|file| file.is_file())
            .cloned()
            .collect::<Vec<_>>();
        paths.extend([
            reference.path.clone(),
            target.path.clone(),
            failed.path.clone(),
        ]);
        let files = Inputs::open(paths)?;
        let value = &failed.value;
        check_failure(value, plan, &input["controller"]["created_at"])?;
        if value["target_plan"] != input["target_plan"]
            || value["runtime_registration"] != input["runtime_registration"]
            || value["backup_receipt"] != target.value["backup_receipt"]
        {
            return Err("中断复制的目标、登记或备份绑定不同".into());
        }
        let (_, backup) = document::bound_file(backend, &value["backup_receipt"], "原备份")?;
        let result = &backup.value["result"];
        let (_, manifest) = document::bound_file(backend, &result["manifest"], "原备份清单")?;
        let execution = path(&input["execution_root"])?.to_owned();
        let writes = intents::interrupted(
            backend,
            plan,
            &manifest.value,
            path(&result["backup_root"])?,
            &execution,
            intents::InterruptedBindings {
                failed: &input["failed"],
                reconciliation_intent: &input["reconciliation_intent"],
                reconciliation_diagnostic: &input["reconciliation_diagnostic"],
            },
        )?;
        let request = json!({"plan":reference.path,"target_plan":target.path,"runtime_registration":value["runtime_registration"]["path"],
            "backup_root":result["backup_root"],"record":value["record"]["path"]});
        for file in [&reference, &target, &manifest, &backup] {
            file.assert_unchanged()?;
        }
        let original = Self {
            request,
            failed,
            writes,
            execution,
            members,
            files,
            root,
        };
        original.check(false)?;
        Ok(original)
    }

    pub(super) fn check(&self, locked: bool) -> Result<()> {
        self.root.check()?;
        self.failed.assert_unchanged()?;
        let work = self.failed.path.parent().ok_or("缺失原复制工作目录")?;
        if members(work, locked)? != self.members {
            return Err("中断复制成员发生变化".into());
        }
        self.files.check()
    }
}

fn members(work: &Path, locked: bool) -> Result<BTreeSet<PathBuf>> {
    let mut found = false;
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(work)? {
        let entry = entry?;
        let file = entry.path();
        if file == work.join(".reference-lock") {
            if !locked || !entry.file_type()?.is_dir() || fs::read_dir(file)?.next().is_some() {
                return Err("原锁未释放或当前锁异常".into());
            }
            found = true;
        } else if !(entry.file_type()?.is_file() || entry.file_type()?.is_dir())
            || !names.insert(file)
        {
            return Err("中断工作目录出现未知成员".into());
        }
    }
    if found != locked {
        return Err("中断观察锁状态变化".into());
    }
    Ok(names)
}

fn check_failure(value: &Value, plan: &Value, created: &Value) -> Result<()> {
    document::exact(
        value,
        &[
            "backup_receipt",
            "begin_receipt",
            "command",
            "completed_at",
            "failure",
            "plan_sha256",
            "record",
            "resource_images",
            "runtime_registration",
            "started_at",
            "status",
            "target_plan",
            "target_side",
        ],
        "中断终态",
    )?;
    document::exact(&value["resource_images"], &["before"], "中断复制原像")?;
    let start = domain::timestamp(&value["started_at"], "中断复制开始")?;
    if value["command"] != "restore"
        || value["status"] != "failed"
        || value["target_side"] != "candidate"
        || value["plan_sha256"] != digest::plan_hash(plan)?
        || value["failure"]
            != json!({"error_type":"ReferenceRestoreFailure","message":"参考恢复未完成；保留原输入、写入诊断和资源像，禁止覆盖或自动重放"})
        || start > domain::timestamp(&value["completed_at"], "中断复制完成")?
        || start < rfc3339_order_key(document::text(created, "控制器创建时间")?)?
    {
        return Err("失败状态、复制范围或控制器时序异常".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observation_separates_preexisting_and_owned_work_locks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lock = dir.path().join(".reference-lock");
        let original = members(dir.path(), false)?;
        assert!(members(dir.path(), true).is_err());
        fs::create_dir(&lock)?;
        assert!(members(dir.path(), false).is_err());
        assert_eq!(members(dir.path(), true)?, original);
        fs::write(lock.join("unknown"), b"x")?;
        assert!(members(dir.path(), true).is_err());
        Ok(())
    }
}
