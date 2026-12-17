//! 精确枚举来源策略中的整树（包括空目录）；单独登记的文件不扩大到其兄弟路径。
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, Metadata},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

use super::super::{relative, sources};
use super::{BINDING, Request, Result, fail, limited};
use crate::recovery::clone::native::resources::common;
use sha2::{Digest, Sha256};

#[derive(Default, PartialEq, Eq)]
pub(super) struct Inventory {
    pub(super) directories: BTreeSet<PathBuf>,
    pub(super) files: BTreeMap<PathBuf, Stamp>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    bytes: u64,
    created: u64,
    modified: u64,
}

impl Inventory {
    pub(super) fn capture(request: &Request, executable: &Path) -> Result<Self> {
        let root = &request.root;
        let policy = root.join(sources::POLICY);
        let bytes = limited(&policy, 64 * 1024)?;
        let digest = hex::encode(Sha256::digest(&bytes));
        if !request
            .sources
            .iter()
            .any(|v| v.path == sources::POLICY && v.sha256 == digest)
        {
            return Err(fail("digest", &policy));
        }
        // 规则已由完整 verify 的 sources::discover 严格解析；这里仅使用同一摘要的成员边界。
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| fail("source_set", &policy))?;
        let mut result = Self::default();
        for field in ["files", "trees"] {
            for item in value[field]
                .as_array()
                .ok_or_else(|| fail("source_set", &policy))?
            {
                let path = item
                    .as_str()
                    .filter(|p| relative(p))
                    .ok_or_else(|| fail("path", &policy))?;
                let path = root.join(path);
                result.parents(root, &path)?;
                result.visit(&path, metadata(&path)?)?;
            }
        }
        if result.files.len() != request.sources.len()
            || request
                .sources
                .iter()
                .any(|source| !result.files.contains_key(&root.join(&source.path)))
        {
            return Err(fail("source_set", root));
        }
        let binding = root.join(BINDING);
        result.parents(root, &binding)?;
        if executable.starts_with(root) {
            result.parents(root, executable)?;
        } else {
            result.directories.insert(
                executable
                    .parent()
                    .ok_or_else(|| fail("path", executable))?
                    .to_owned(),
            );
        }
        for file in [binding.as_path(), executable] {
            let info = metadata(file)?;
            if !info.is_file() || result.files.contains_key(file) {
                return Err(fail("binding", file));
            }
            result.visit(file, info)?;
        }
        Ok(result)
    }

    fn parents(&mut self, root: &Path, path: &Path) -> Result<()> {
        for parent in path.ancestors().skip(1) {
            if parent == root {
                return Ok(());
            }
            self.directories.insert(parent.to_owned());
        }
        Err(fail("path", path))
    }

    fn visit(&mut self, path: &Path, info: Metadata) -> Result<()> {
        if info.file_attributes() & 0x400 != 0 {
            return Err(fail("link", path));
        }
        if info.is_dir() {
            self.directories.insert(path.to_owned());
            for member in fs::read_dir(path).map_err(|_| fail("source_set", path))? {
                let entry = member.map_err(|_| fail("source_set", path))?;
                let info = entry.metadata().map_err(|_| fail("source_set", path))?;
                self.visit(&entry.path(), info)?;
            }
        } else if info.is_file() {
            self.files.insert(
                path.to_owned(),
                Stamp {
                    bytes: info.len(),
                    created: info.creation_time(),
                    modified: info.last_write_time(),
                },
            );
        } else {
            return Err(fail("path", path));
        }
        Ok(())
    }

    // 持有前后核实单链接与原始身份。后续由 BackupInputs 对照同一批持有句柄和实时路径。
    pub(super) fn identities(&self) -> Result<Vec<(u64, u64)>> {
        self.directories
            .iter()
            .chain(self.files.keys())
            .map(|path| {
                let info = metadata(path)?;
                if info.is_file()
                    && common::link_count_for(path, &info).map_err(|_| fail("identity", path))? != 1
                {
                    return Err(fail("link", path));
                }
                common::device_inode_for(path, &info).map_err(|_| fail("identity", path))
            })
            .collect()
    }
}

fn metadata(path: &Path) -> Result<Metadata> {
    fs::symlink_metadata(path).map_err(|_| fail("read", path))
}
