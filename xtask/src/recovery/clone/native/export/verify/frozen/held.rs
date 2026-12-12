//! 恢复写入期间持有已封存的源 SQL 和对象正文，其他导出证据继续按原规则读取。
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SavedObjectInputs, digest};
use crate::Result;

#[cfg(windows)]
use {
    crate::recovery::clone::native::target_verify::guard::HeldSourceTree,
    std::{collections::BTreeMap, os::windows::fs::MetadataExt},
};

#[cfg(windows)]
#[derive(PartialEq, Eq)]
struct Metadata {
    attributes: u32,
    created: u64,
    modified: u64,
}

#[cfg(windows)]
impl Metadata {
    fn read(path: &Path) -> Result<Self> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || digest::linked(&metadata) {
            return Err("受保护源导出载荷必须是原普通文件".into());
        }
        Ok(Self {
            attributes: metadata.file_attributes(),
            created: metadata.creation_time(),
            modified: metadata.last_write_time(),
        })
    }
}

pub(in crate::recovery) struct HeldPayloads {
    #[cfg(windows)]
    backend: PathBuf,
    #[cfg(windows)]
    descriptor: Value,
    #[cfg(windows)]
    root: PathBuf,
    #[cfg(windows)]
    payloads: BTreeMap<PathBuf, digest::FileDigest>,
    #[cfg(windows)]
    metadata: BTreeMap<PathBuf, Metadata>,
    #[cfg(windows)]
    tree: HeldSourceTree,
    #[cfg(windows)]
    request: Value,
    #[cfg(windows)]
    inventory: Value,
    #[cfg(not(windows))]
    impossible: std::convert::Infallible,
}

impl HeldPayloads {
    #[cfg(windows)]
    pub(in crate::recovery) fn open(backend: &Path, descriptor: &Value) -> Result<Self> {
        let inputs = SavedObjectInputs::load(backend, descriptor)?;
        let payloads = declared_payloads(&inputs.root, &inputs.export)?;
        let export = inputs.root.join("export.json");
        let paths = || payloads.keys().chain([&export]);
        let tree = HeldSourceTree::open(&inputs.root, paths().cloned(), &[])?;
        let metadata = paths()
            .map(|path| Ok((path.clone(), Metadata::read(path)?)))
            .collect::<Result<_>>()?;
        let full = super::verify(backend, descriptor)?;
        if full.request != inputs.request || full.inventory != inputs.inventory {
            return Err("源导出请求或库存与取得文件句柄前不同".into());
        }
        let held = Self {
            backend: backend.to_path_buf(),
            descriptor: descriptor.clone(),
            root: inputs.root,
            payloads,
            metadata,
            tree,
            request: full.request,
            inventory: full.inventory,
        };
        held.check_tree()?;
        Ok(held)
    }

    pub(super) fn check(
        &self,
        backend: &Path,
        descriptor: &Value,
        inputs: &SavedObjectInputs,
    ) -> Result<()> {
        self.require_binding(backend, descriptor, inputs)?;
        #[cfg(windows)]
        {
            self.check_tree()
        }
        #[cfg(not(windows))]
        match self.impossible {}
    }

    pub(in crate::recovery) fn require_binding(
        &self,
        backend: &Path,
        descriptor: &Value,
        inputs: &SavedObjectInputs,
    ) -> Result<()> {
        #[cfg(windows)]
        {
            if (backend != self.backend
                && backend.canonicalize()? != self.backend.canonicalize()?)
                || descriptor != &self.descriptor
                || inputs.root != self.root
                || inputs.request != self.request
                || inputs.inventory != self.inventory
            {
                return Err("恢复检查点未使用同一已持有源导出、请求和库存".into());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (backend, descriptor, inputs);
            match self.impossible {}
        }
    }

    pub(in crate::recovery) fn bound_file(&self, root: &Path, artifact: &Value) -> Result<PathBuf> {
        #[cfg(windows)]
        {
            let (relative, expected) = payload_binding(artifact)?;
            let path = root.join(relative);
            if root != self.root || self.payloads.get(&path) != Some(&expected) {
                return Err("载荷路径或摘要不属于已持有源导出".into());
            }
            Ok(path)
        }
        #[cfg(not(windows))]
        {
            let _ = (root, artifact);
            match self.impossible {}
        }
    }

    pub(in crate::recovery) fn body_digest(&self, path: &Path) -> Result<digest::FileDigest> {
        #[cfg(windows)]
        {
            self.payloads
                .get(path)
                .cloned()
                .ok_or_else(|| "对象正文不属于已持有源导出".into())
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            match self.impossible {}
        }
    }

    pub(in crate::recovery) fn check_end(&self) -> Result<()> {
        #[cfg(windows)]
        {
            let before = self.check_tree();
            let full = super::verify(&self.backend, &self.descriptor).and_then(|full| {
                if full.request != self.request || full.inventory != self.inventory {
                    return Err("源导出完整终检的请求或库存不同".into());
                }
                Ok(())
            });
            let after = self.check_tree();
            before.and(full).and(after)
        }
        #[cfg(not(windows))]
        match self.impossible {}
    }

    #[cfg(windows)]
    fn check_tree(&self) -> Result<()> {
        self.tree.checkpoint()?;
        for (path, expected) in &self.metadata {
            if Metadata::read(path)? != *expected {
                return Err("受保护源导出载荷的文件属性或时间变化".into());
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn declared_payloads(root: &Path, export: &Value) -> Result<BTreeMap<PathBuf, digest::FileDigest>> {
    use super::document::array;

    let mut payloads = BTreeMap::new();
    let mut add = |artifact: &Value| -> Result<()> {
        let (relative, expected) = payload_binding(artifact)?;
        let path = digest::safe_file(root, relative)?;
        if payloads.insert(path, expected).is_some() {
            return Err("源导出载荷路径重复登记".into());
        }
        Ok(())
    };
    for dump in array(&export["databases"], "源导出 SQL 载荷")? {
        add(&dump["artifact"])?;
    }
    for bucket in array(&export["objects"], "源导出对象载荷")? {
        for item in array(&bucket["entries"], "源导出对象条目")? {
            add(&item["artifact"])?;
        }
    }
    Ok(payloads)
}

#[cfg(windows)]
fn payload_binding(value: &Value) -> Result<(&str, digest::FileDigest)> {
    use super::document;

    document::exact(value, &["file", "bytes", "sha256"], "源导出载荷")?;
    let file = document::text(&value["file"], "源导出载荷路径")?;
    let bytes = value["bytes"].as_u64().ok_or("源导出载荷大小无效")?;
    let sha256 = document::text(&value["sha256"], "源导出载荷 SHA-256")?.to_owned();
    Ok((file, digest::FileDigest { bytes, sha256 }))
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::export_native_tests::object_only_export_fixture;

    #[test]
    fn windows_held_export_requires_frozen_authority_and_the_exact_payload_closure() {
        let (_fixture, backend, descriptor) = object_only_export_fixture();
        let inputs = SavedObjectInputs::load(&backend, &descriptor).unwrap();
        let object = &inputs.export["objects"][4]["entries"][0]["artifact"];
        let body = inputs.root.join(object["file"].as_str().unwrap());
        let dump = inputs.root.join("db.sql");
        fs::write(&dump, b"SELECT 1;\n").unwrap();
        let actual = digest::file(&dump).unwrap();
        let mut export = inputs.export.clone();
        export["databases"] = json!([{"artifact":{
            "file":"db.sql","bytes":actual.bytes,"sha256":actual.sha256,
        }}]);
        let payloads = declared_payloads(&inputs.root, &export).unwrap();
        assert_eq!(payloads.len(), 2);
        let mut duplicate = export.clone();
        duplicate["databases"][0]["artifact"] = object.clone();
        assert!(declared_payloads(&inputs.root, &duplicate).is_err());
        let tree = HeldSourceTree::open(&inputs.root, payloads.keys().cloned(), &[]).unwrap();
        assert!(fs::write(&dump, b"SELECT 2;\n").is_err());
        assert!(fs::write(&body, b"same").is_err());
        let unexpected = body.with_extension("new");
        fs::write(&unexpected, b"new member").unwrap();
        assert!(tree.checkpoint().is_err());
        fs::remove_file(unexpected).unwrap();
        tree.checkpoint().unwrap();
        drop(tree);
        fs::remove_file(dump).unwrap();
        assert!(declared_payloads(&inputs.root, &export).is_err());
        let error = HeldPayloads::open(&backend, &descriptor).err().unwrap();
        assert!(error.to_string().contains("原始导出证据"), "{error}");
        fs::write(body, b"later").unwrap();
    }
}
