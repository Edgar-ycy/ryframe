//! 只读绑定暖态来源接续的开场结构；授权、控制锁和数据库前缀各由原调用方核验。
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::{digest, resources::common},
        inputs::source_runtime,
    },
};

const KEYS: [&str; 4] = ["shared-control", "shared", "dedicated-a", "dedicated-b"];

#[derive(Debug, PartialEq)]
pub(super) struct Prefix {
    pub(super) directory: PathBuf,
    pub(super) databases: PathBuf,
    pub(super) intent: Value,
    pub(super) failure: Option<Value>,
    pub(super) files: Vec<Value>,
    directories: BTreeMap<PathBuf, (u64, u64)>,
    identities: BTreeMap<PathBuf, (u64, u64)>,
    closed: bool,
}

impl Prefix {
    pub(super) fn check_layout(&self, backend: &Path) -> Result<()> {
        let current = layout(backend, &self.directory, self.closed)?;
        if current.directories != self.directories
            || current.files.iter().ne(self.identities.keys())
        {
            return Err("来源接续开场目录身份或完整成员发生变化".into());
        }
        Ok(())
    }

    pub(super) fn verify(&self, backend: &Path) -> Result<()> {
        if read_as(backend, &self.directory, self.closed)? != *self {
            return Err("来源接续开场成员、文件字节或物理身份变化".into());
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct Layout {
    directories: BTreeMap<PathBuf, (u64, u64)>,
    files: BTreeSet<PathBuf>,
}

#[cfg(any(test, windows))]
pub(super) fn read(backend: &Path, directory: &Path) -> Result<Prefix> {
    read_as(backend, directory, false)
}

/// 仅增加原父失败收据的只读接纳；退场、锁和数据库失败仍由独立调用方核验。
pub(super) fn read_closed(backend: &Path, directory: &Path) -> Result<Prefix> {
    read_as(backend, directory, true)
}

fn read_as(backend: &Path, directory: &Path, closed: bool) -> Result<Prefix> {
    let initial = layout(backend, directory, closed)?;
    let mut identities = BTreeMap::new();
    let mut files = Vec::new();
    let intent_path = directory.join(source_runtime::RETRY_INTENT);
    let mut intent = Value::Null;
    let mut failure = None;
    for path in &initial.files {
        let (binding, identity) = file_binding(backend, path)?;
        if *path == intent_path {
            intent = binding.clone();
        }
        if closed && *path == directory.join("failed.json") {
            if common::read_bound(backend, &binding, "来源接续原父失败")?
                != json!({"status":"failed","error":"SourceRuntimeError"})
            {
                return Err("来源接续父失败必须保持原SourceRuntimeError两字段形态".into());
            }
            failure = Some(binding.clone());
        }
        files.push(json!({"path":path.strip_prefix(directory)?.to_str().ok_or("来源接续文件名不是UTF-8")?.replace('\\', "/"),
            "bytes":binding["bytes"],"sha256":binding["sha256"]}));
        identities.insert(path.clone(), identity);
    }
    if layout(backend, directory, closed)? != initial {
        return Err("来源接续开场结构在绑定期间变化".into());
    }
    if intent.is_null() {
        return Err("来源接续开场未绑定原audit接续意图".into());
    }
    Ok(Prefix {
        directory: directory.to_path_buf(),
        databases: directory.join("before").join("databases"),
        intent,
        failure,
        files,
        directories: initial.directories,
        identities,
        closed,
    })
}

fn layout(backend: &Path, directory: &Path, closed: bool) -> Result<Layout> {
    if directory
        .file_name()
        .is_none_or(|name| name != source_runtime::RETRY_DIRECTORY)
    {
        return Err("来源接续开场必须使用原verification-retry目录".into());
    }
    let root = members(backend, directory, 2 + usize::from(closed))?;
    let expected = if closed {
        &["audit", "before", "failed.json"][..]
    } else {
        &["audit", "before"][..]
    };
    if root.keys().map(String::as_str).collect::<Vec<_>>() != expected
        || ["audit", "before"]
            .iter()
            .any(|name| root.get(*name).is_none_or(|metadata| !metadata.is_dir()))
        || closed
            && root
                .get("failed.json")
                .is_none_or(|metadata| !metadata.is_file())
    {
        return Err("来源接续根目录不符合已选择的开场或原失败形态".into());
    }
    let audit = directory.join("audit");
    let audit_members = members(backend, &audit, 3)?;
    if audit_members.len() != 3
        || audit_members.values().any(|metadata| !metadata.is_file())
        || !audit_members.contains_key("login-before.tsv")
        || !audit_members.contains_key("source-verification-retry-intent.json")
        || audit_members
            .keys()
            .filter(|name| uuid_name(name, "mysql-shared-control-", ".command.json"))
            .count()
            != 1
    {
        return Err("来源接续audit必须保留精确的登录前像、接续意图和单份只读命令".into());
    }
    let before = directory.join("before");
    let before_members = members(backend, &before, 16)?;
    let expected = before_files();
    if before_members.len() != expected.len() + 2
        || before_members
            .get("databases")
            .is_none_or(|metadata| !metadata.is_dir())
        || before_members
            .iter()
            .any(|(name, metadata)| name != "databases" && !metadata.is_file())
        || !expected
            .iter()
            .all(|name| before_members.contains_key(name))
        || before_members
            .keys()
            .filter(|name| uuid_name(name, "storage-layout-", ".json"))
            .count()
            != 1
    {
        return Err("来源接续before必须保留原四份schema、五对迁移核验和单份存储布局".into());
    }
    let databases = before.join("databases");
    let directories = [
        directory.to_path_buf(),
        audit.clone(),
        before.clone(),
        databases,
    ]
    .into_iter()
    .map(|path| Ok((path.clone(), directory_identity(backend, &path)?)))
    .collect::<Result<BTreeMap<_, _>>>()?;
    let mut files = audit_members
        .keys()
        .map(|name| audit.join(name))
        .chain(
            before_members
                .keys()
                .filter(|name| *name != "databases")
                .map(|name| before.join(name)),
        )
        .collect::<BTreeSet<_>>();
    if closed {
        files.insert(directory.join("failed.json"));
    }
    Ok(Layout { directories, files })
}

fn members(
    backend: &Path,
    directory: &Path,
    maximum: usize,
) -> Result<BTreeMap<String, fs::Metadata>> {
    common::local_directory(backend, directory, "来源接续开场目录")?;
    let entries = fs::read_dir(directory)?
        .take(maximum + 1)
        .collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > maximum {
        return Err("来源接续开场包含超出固定结构的成员".into());
    }
    let mut result = BTreeMap::new();
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "来源接续成员名不是UTF-8")?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if digest::linked(&metadata) || !(metadata.is_file() || metadata.is_dir()) {
            return Err("来源接续开场不能包含链接、重解析点或非普通成员".into());
        }
        result.insert(name, metadata);
    }
    Ok(result)
}

fn directory_identity(backend: &Path, path: &Path) -> Result<(u64, u64)> {
    common::local_directory(backend, path, "来源接续开场目录")?;
    common::device_inode_for(path, &fs::symlink_metadata(path)?)
}

fn file_binding(backend: &Path, path: &Path) -> Result<(Value, (u64, u64))> {
    common::common_file(backend, path, "来源接续原开场文件")?;
    let identity = file_identity(path)?;
    let binding = common::binding(path)?;
    if file_identity(path)? != identity {
        return Err("来源接续原开场文件在读取期间被替换".into());
    }
    Ok((binding, identity))
}

fn file_identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || digest::linked(&metadata)
        || common::link_count_for(path, &metadata)? != 1
    {
        return Err("来源接续开场文件必须是无链接的单份普通文件".into());
    }
    common::device_inode_for(path, &metadata)
}

fn before_files() -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    for name in std::iter::once("control".to_owned()).chain(KEYS.map(|key| format!("target-{key}")))
    {
        for suffix in ["command", "diagnostic"] {
            files.insert(format!("migrate-migrations-{name}.{suffix}.json"));
        }
    }
    files.extend(KEYS.map(|key| format!("schema-before-{key}.json")));
    files
}

fn uuid_name(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|name| name.strip_suffix(suffix))
        .is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/source/runtime/retry_prefix.rs"]
mod tests;
