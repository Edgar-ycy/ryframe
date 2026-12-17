//! 仅保护已发布、无初始化锁的目标树。原始登记和初始化历史仍由调用方核验。
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::super::{
    guard::BackupInputs, resume_baseline::single_group::Proof, resume_observations, tree,
};
use crate::{Result, recovery::clone::native::digest::HashingIo};

pub(in crate::recovery) struct HeldTree {
    target: PathBuf,
    snapshot: Value,
    inputs: BackupInputs,
    prepare: Option<super::HeldPrepareHistory>,
    group: std::cell::OnceCell<Option<Proof>>,
    inventory: std::cell::OnceCell<super::inventory_history::HeldInventory>,
}

impl HeldTree {
    pub(in crate::recovery) fn open(backend: &Path, target: &Path) -> Result<Self> {
        super::unlocked(target)?;
        let snapshot = tree::snapshot(backend, target, false)?;
        let entries = resume_observations::file_map(&snapshot)?;
        if entries
            .get("initialized.json")
            .is_none_or(|entry| entry["type"] != "file")
        {
            return Err("目标初始化历史缺少原 initialized.json".into());
        }
        let mut directories = Vec::new();
        let mut files = Vec::new();
        // file_map 已拒绝重复、越界路径和未知类型。无锁时互斥文件也必须持有。
        for (name, entry) in entries {
            let path = target.join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
            if entry["type"] == "directory" {
                directories.push(path);
            } else {
                files.push(path);
            }
        }
        let held = Self {
            target: target.to_owned(),
            snapshot,
            inputs: BackupInputs::open(target, directories, files)?,
            prepare: None,
            group: std::cell::OnceCell::new(),
            inventory: std::cell::OnceCell::new(),
        };
        held.check_end(backend)?;
        Ok(held)
    }

    pub(in crate::recovery) fn open_with_prepare(
        backend: &Path,
        target: &Path,
        request: &Value,
        storage: &Path,
    ) -> Result<Self> {
        let mut held = Self::open(backend, target)?;
        held.prepare = super::HeldPrepareHistory::open(backend, target, request, storage)?;
        held.checkpoint(target)?;
        Ok(held)
    }

    /// 仅在选择读取路径前判断一次。已持有的 prepare 必须属于同一存储运行。
    pub(in crate::recovery) fn measurement_prepare(
        &self,
        target: &Path,
        storage: &Path,
    ) -> Result<bool> {
        self.checkpoint(target)?;
        let Some(history) = &self.prepare else {
            return Ok(false);
        };
        if history.storage().as_os_str() != storage.as_os_str() {
            return Err("续传保护与原 prepare 存储目录不一致".into());
        }
        Ok(true)
    }

    pub(super) fn history_source(&self) -> super::HistorySource<'_> {
        self.prepare
            .as_ref()
            .map_or(super::HistorySource::Original(None), |history| {
                super::HistorySource::Held {
                    storage: history.storage(),
                    history,
                }
            })
    }

    pub(in crate::recovery) fn checkpoint(&self, target: &Path) -> Result<&Value> {
        if target.as_os_str() != self.target.as_os_str() {
            return Err("初始化历史目标路径与持有的原目录不同".into());
        }
        super::unlocked(target)?;
        self.inputs.checkpoint()?;
        tree::check_members(target, &self.snapshot)?;
        Ok(&self.snapshot)
    }

    pub(super) fn verify_prepared(
        &self,
        backend: &Path,
        target: &Path,
        evidence: &Value,
        descriptor: &Value,
        source: super::HistorySource<'_>,
    ) -> Result<()> {
        use super::super::resume_baseline::prepared_with_history;
        let full =
            || prepared_with_history(backend, target, evidence, descriptor, source).map(drop);
        let Some(history) = &self.prepare else {
            return full();
        };
        if !matches!(source, super::HistorySource::Held { storage, history: supplied }
            if std::ptr::eq(history, supplied) && storage == history.storage())
        {
            return Err("prepare 初始化树与已持有的存储历史不同".into());
        }
        match self.group.get() {
            None => {
                let tree = self.checkpoint(target)?;
                let proof = Proof::open(backend, target, history, evidence, descriptor, tree)?;
                self.checkpoint(target)?;
                self.group
                    .set(proof)
                    .map_err(|_| "prepare 完整组重复登记".into())
            }
            Some(Some(proof)) => proof.checkpoint(backend, target, history, evidence, descriptor),
            Some(None) => full(),
        }
    }

    // 调用方在检查前后均核对完整目标树成员，库存必须位于该树内。
    pub(super) fn verify_inventory(
        &self,
        backend: &Path,
        target: &Path,
        input: &Value,
    ) -> Result<()> {
        if target != self.target {
            return Err("库存证明不属于持有的初始化树".into());
        }
        if self.inventory.get().is_none() {
            let proof = super::inventory_history::HeldInventory::read(backend, target, input)?;
            self.inventory.set(proof).map_err(|_| "库存证明重复登记")?;
        }
        self.inventory
            .get()
            .ok_or("库存证明缺失")?
            .checkpoint(backend, target, input)
    }

    pub(in crate::recovery) fn check_end(&self, backend: &Path) -> Result<()> {
        let prepare = self
            .prepare
            .as_ref()
            .map_or(Ok(()), |history| history.check_end());
        let inventory = self
            .inventory
            .get()
            .map_or(Ok(()), |proof| proof.check_end());
        let group = match self.group.get() {
            Some(Some(proof)) => proof.check_end(
                self.prepare
                    .as_ref()
                    .ok_or("prepare 完整组缺少原存储历史")?,
            ),
            _ => Ok(()),
        };
        let prepare = super::super::execution::combine(prepare, group);
        let originals = super::super::execution::combine(prepare, inventory);
        super::super::execution::combine(self.check_tree_end(backend), originals)
    }

    fn check_tree_end(&self, backend: &Path) -> Result<()> {
        self.inputs.checkpoint()?;
        super::unlocked(&self.target)?;
        if tree::snapshot(backend, &self.target, false)? != self.snapshot {
            return Err("初始化历史完整文件树在保护期间变化".into());
        }
        // 外层读取窗口可能已缓存大文件摘要，首尾另从持有的原路径逐字节读取。
        for (name, entry) in resume_observations::file_map(&self.snapshot)? {
            if entry["type"] == "file" {
                let path = self
                    .target
                    .join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
                let mut reader = HashingIo::new(File::open(path)?);
                io::copy(&mut reader, &mut io::sink())?;
                let (_, actual) = reader.finish();
                if entry["bytes"] != actual.bytes || entry["sha256"] != actual.sha256 {
                    return Err("初始化历史原件实际内容与持有快照不同".into());
                }
            }
        }
        self.checkpoint(&self.target)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/target_verify/published/held_tree.rs"]
mod tests;
