use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    Result,
    recovery::clone::native::{
        digest::FileDigest,
        json as document,
        target_verify::{guard::BackupInputs, tree},
    },
};

pub(super) struct Image {
    root: PathBuf,
    before: Value,
    bodies: BTreeMap<PathBuf, Value>,
    files: BTreeSet<OsString>,
    inputs: BackupInputs,
    receipts_verified: bool,
}

impl Image {
    pub(super) fn open(root: &Path, before: &Value) -> Result<Self> {
        let mut directories = Vec::new();
        let mut files = BTreeSet::new();
        let mut bodies = BTreeMap::new();
        for entry in document::array(before, "来源完整像文件树")? {
            let relative = document::text(&entry["path"], "来源完整像相对路径")?;
            let path = entry_path(root, relative)?;
            match entry["type"].as_str() {
                Some("directory") => directories.push(path),
                Some("file") => {
                    if is_body(relative) && bodies.insert(path.clone(), entry.clone()).is_some() {
                        return Err("来源完整像对象载荷文件重复".into());
                    }
                    if !files.insert(path.into_os_string()) {
                        return Err("来源完整像文件路径重复".into());
                    }
                }
                _ => return Err("来源完整像文件类型无效".into()),
            }
        }
        let inputs = BackupInputs::open(root, directories, files.iter().map(PathBuf::from))?;
        Ok(Self {
            root: root.to_owned(),
            before: before.clone(),
            bodies,
            files,
            inputs,
            receipts_verified: false,
        })
    }

    pub(super) fn mark_receipts_verified(&mut self) {
        self.receipts_verified = true;
    }

    pub(super) fn reuse_receipts(&self, paths: impl IntoIterator<Item = PathBuf>) -> Result<bool> {
        if !self.receipts_verified {
            return Ok(false);
        }
        for path in paths {
            if !self.files.contains(path.as_os_str()) {
                return Err("对象收据不属于已完整复核并持有的来源影像文件树".into());
            }
        }
        Ok(true)
    }

    pub(super) fn object_body(&self, path: &Path, bytes: u64) -> Result<FileDigest> {
        let entry = self
            .bodies
            .get(path)
            .ok_or("对象载荷不属于初次核验的来源完整像文件树")?;
        if entry["bytes"].as_u64() != Some(bytes) {
            return Err("对象实际载荷大小不等于已登记大小".into());
        }
        let sha256 = document::text(&entry["sha256"], "来源完整像对象载荷摘要")?;
        Ok(FileDigest {
            bytes,
            sha256: sha256.to_owned(),
        })
    }

    pub(super) fn verify_final_snapshot(&self, backend: &Path) -> Result<()> {
        self.inputs.checkpoint()?;
        // 首次快照早于句柄取得。结束时在所有句柄仍有效的状态下逐字节重验，
        // 同时核对完整目录成员，才可使用首份快照中的载荷摘要。
        super::verify_snapshot(backend, &self.root, &self.before)
    }

    pub(super) fn check_identities(&self) -> Result<()> {
        self.inputs.check_identities()
    }

    pub(super) fn checkpoint_identities(&self) -> Result<()> {
        // 根与全部祖先目录仍逐级核验，每个文件也按原路径重开并与持有句柄比对。
        self.inputs.checkpoint()
    }

    pub(super) fn check_members(&self) -> Result<()> {
        tree::check_members(&self.root, &self.before)
    }
}

fn entry_path(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative.contains(['\\', ':'])
        || relative
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
    {
        return Err("来源完整像包含非规范或越界路径".into());
    }
    Ok(root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)))
}

fn is_body(relative: &str) -> bool {
    let Some((token, name)) = relative
        .strip_prefix("objects/")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    name == "object.bin"
        && token.len() == 64
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::recovery::clone::native::digest;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let backend = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let test_root = backend.join(".local-tests");
        fs::create_dir_all(&test_root).unwrap();
        let temporary = tempfile::tempdir_in(test_root).unwrap();
        let root = temporary.path().join("image");
        let directory = root.join("objects").join("a".repeat(64));
        fs::create_dir_all(&directory).unwrap();
        let body = directory.join("object.bin");
        fs::write(&body, b"body").unwrap();
        (temporary, backend.to_owned(), root, body)
    }

    #[test]
    fn held_image_denies_writes_and_replacement_until_final_verification() {
        let (_temporary, backend, root, body) = fixture();
        let before = tree::snapshot(&backend, &root, false).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&body).unwrap();
        assert!(Image::open(&root, &before).is_err());
        drop(writer);

        let held = Image::open(&root, &before).unwrap();
        assert!(fs::write(&body, b"changed").is_err());
        assert!(fs::remove_file(&body).is_err());
        assert!(fs::rename(&body, body.with_extension("old")).is_err());
        let parent = body.parent().unwrap();
        assert!(fs::rename(parent, parent.with_extension("old")).is_err());
        assert!(fs::rename(&root, root.with_extension("old")).is_err());
        held.verify_final_snapshot(&backend).unwrap();
        held.check_identities().unwrap();
        drop(held);
        fs::write(&body, b"changed").unwrap();
    }

    #[test]
    fn held_image_requires_exact_object_path_size_and_unchanged_members() {
        let (temporary, backend, root, body) = fixture();
        let same_bytes = body.with_file_name("other.bin");
        fs::write(&same_bytes, b"body").unwrap();
        let before = tree::snapshot(&backend, &root, false).unwrap();
        let held = Image::open(&root, &before).unwrap();
        assert_eq!(
            held.object_body(&body, 4).unwrap(),
            digest::file(&body).unwrap()
        );
        assert!(held.object_body(&body, 3).is_err());
        assert!(held.object_body(&same_bytes, 4).is_err());
        assert!(
            held.object_body(&root.join("objects").join("missing.bin"), 4)
                .is_err()
        );

        let fresh = root.join("fresh.json");
        fs::write(&fresh, b"new").unwrap();
        assert!(held.check_members().is_err());
        assert!(held.verify_final_snapshot(&backend).is_err());
        fs::remove_file(&fresh).unwrap();
        fs::create_dir(&fresh).unwrap();
        assert!(held.check_members().is_err());
        fs::remove_dir(&fresh).unwrap();

        let original = temporary.path().join("outside-image.bin");
        fs::write(&original, b"outside").unwrap();
        fs::hard_link(&original, &fresh).unwrap();
        assert!(
            held.check_members()
                .unwrap_err()
                .to_string()
                .contains("额外硬链接")
        );
        fs::remove_file(&fresh).unwrap();
        held.check_members().unwrap();
        held.verify_final_snapshot(&backend).unwrap();
        held.check_identities().unwrap();
        drop(held);

        fs::remove_file(&same_bytes).unwrap();
        assert!(tree::check_members(&root, &before).is_err());
        fs::create_dir(&same_bytes).unwrap();
        assert!(tree::check_members(&root, &before).is_err());
    }

    #[test]
    fn held_image_rejects_same_size_digest_drift_before_acquiring_handles() {
        let (_temporary, backend, root, body) = fixture();
        let before = tree::snapshot(&backend, &root, false).unwrap();
        fs::write(&body, b"drft").unwrap();
        let held = Image::open(&root, &before).unwrap();
        held.check_members().unwrap();
        assert_ne!(
            held.object_body(&body, 4).unwrap(),
            digest::file(&body).unwrap()
        );
        assert!(held.verify_final_snapshot(&backend).is_err());
        drop(held);

        fs::write(&body, b"different size").unwrap();
        let held = Image::open(&root, &before).unwrap();
        assert!(held.check_members().is_err());
    }
}
