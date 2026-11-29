//! 在原影像窗口内持有固定历史目录的原始文件。
use std::{
    collections::btree_map::Entry,
    path::{MAIN_SEPARATOR_STR, Path, PathBuf},
    rc::Rc,
};

use serde_json::Value;

use super::ACTIVE;
use crate::{
    Result,
    recovery::{clone::native::target_verify::guard::HeldSourceTree, source::evidence::inventory},
};

pub(super) struct HeldManifest {
    backend: PathBuf,
    directory: PathBuf,
    files: Rc<Vec<Value>>,
    tree: HeldSourceTree,
}

impl HeldManifest {
    fn open(backend: &Path, directory: &Path, files: Vec<Value>) -> Result<Self> {
        let paths = files
            .iter()
            .map(|row| {
                let name = row["path"].as_str().ok_or("历史清单文件名无效")?;
                if name.contains(['\\', ':'])
                    || name.split('/').any(|part| matches!(part, "" | "." | ".."))
                {
                    return Err("历史清单文件名不是规范相对路径".into());
                }
                Ok(directory.join(name.replace('/', MAIN_SEPARATOR_STR)))
            })
            .collect::<Result<Vec<_>>>()?;
        let tree = HeldSourceTree::open(directory, paths, &[])?;
        let captured = Self {
            backend: backend.to_owned(),
            directory: directory.to_owned(),
            files: Rc::new(files),
            tree,
        };
        captured.finish()?;
        Ok(captured)
    }

    fn matches(&self, backend: &Path, directory: &Path) -> bool {
        self.backend == backend && self.directory == directory
    }

    pub(super) fn finish(&self) -> Result<()> {
        let observed = inventory::manifest(&self.directory);
        let identities = self.tree.checkpoint();
        if observed?.as_slice() != self.files.as_slice() {
            return Err("持有历史目录的完整文件清单发生变化".into());
        }
        identities
    }
}

pub(in crate::recovery::source::evidence) fn manifest(
    backend: &Path,
    directory: &Path,
) -> Result<Rc<Vec<Value>>> {
    let state = ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .map(|active| Rc::clone(&active.state))
    });
    let Some(state) = state else {
        return inventory::manifest(directory).map(Rc::new);
    };
    let canonical = directory.canonicalize()?;
    let original = {
        let state = state.borrow();
        match state.manifests.get(&canonical) {
            Some(original) if original.matches(backend, directory) => Some(Rc::clone(original)),
            Some(_) => return Err("持有历史清单的后端或目录与原登记不同".into()),
            None if state.sealed => return Err("来源持有窗口发现未登记的历史完整清单".into()),
            None => None,
        }
    };
    let files = if let Some(original) = original {
        original.tree.checkpoint()?;
        Rc::clone(&original.files)
    } else {
        let files = inventory::manifest(directory)?;
        let original = Rc::new(HeldManifest::open(backend, directory, files)?);
        let files = Rc::clone(&original.files);
        let mut state = state.borrow_mut();
        let Entry::Vacant(entry) = state.manifests.entry(canonical.clone()) else {
            return Err("来源持有窗口的历史完整清单重复登记".into());
        };
        entry.insert(original);
        files
    };
    ACTIVE.with(|active| -> Result<()> {
        active
            .borrow_mut()
            .as_mut()
            .ok_or("来源影像持有窗口的当前事实加载不见了")?
            .visited_manifests
            .insert(canonical);
        Ok(())
    })?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::Window, *};

    fn fixture() -> (tempfile::TempDir, &'static Path, PathBuf) {
        let backend = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let local = backend.join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        let temporary = tempfile::tempdir_in(local).unwrap();
        let directory = temporary.path().join("history");
        fs::create_dir_all(directory.join("before")).unwrap();
        fs::write(directory.join("before/layout.json"), b"{}\n").unwrap();
        fs::write(directory.join("intent.json"), b"{}\n").unwrap();
        (temporary, backend, directory)
    }

    #[test]
    fn held_history_manifest_preserves_bytes_and_seals_the_visited_directories() {
        let (temporary, backend, directory) = fixture();
        let original = inventory::manifest(&directory).unwrap();
        let window = Window::default();
        let guardless = manifest(backend, &directory).unwrap();
        let held = window.load(|| manifest(backend, &directory)).unwrap();
        let cached = window.load(|| manifest(backend, &directory)).unwrap();
        assert_eq!(guardless.as_slice(), original.as_slice());
        assert_eq!(held.as_slice(), original.as_slice());
        assert!(Rc::ptr_eq(&held, &cached));
        assert!(!Rc::ptr_eq(&guardless, &cached));

        let other = temporary.path().join("different");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("intent.json"), b"{}\n").unwrap();
        assert!(
            window
                .load(|| manifest(backend, &other))
                .unwrap_err()
                .to_string()
                .contains("未登记")
        );
        assert!(
            window
                .load(|| manifest(temporary.path(), &directory))
                .unwrap_err()
                .to_string()
                .contains("后端或目录")
        );
        assert!(
            window
                .load(|| Ok(()))
                .unwrap_err()
                .to_string()
                .contains("完整清单集合")
        );
        window.load(|| manifest(backend, &directory)).unwrap();
        window.finish().unwrap();
    }

    #[test]
    fn held_history_manifest_rejects_changes_between_scan_and_opening_handles() {
        let (_temporary, backend, directory) = fixture();
        let original = inventory::manifest(&directory).unwrap();
        let file = directory.join("before/layout.json");
        fs::write(&file, b"[]\n").unwrap();
        let Err(error) = HeldManifest::open(backend, &directory, original) else {
            panic!("同大小的内容在首轮扫描后变化却获得保护");
        };
        assert!(error.to_string().contains("完整文件清单发生变化"));
        fs::write(&file, b"{}\n").unwrap();

        let original = inventory::manifest(&directory).unwrap();
        fs::create_dir(directory.join("before/empty")).unwrap();
        let Err(error) = HeldManifest::open(backend, &directory, original) else {
            panic!("首轮扫描后新增的空目录却获得保护");
        };
        assert!(error.to_string().contains("空目录"));
    }

    #[test]
    fn held_history_manifest_denies_writes_and_deletion_and_rechecks_members_at_finish() {
        let (_temporary, backend, directory) = fixture();
        let file = directory.join("before/layout.json");
        let window = Window::default();
        window.load(|| manifest(backend, &directory)).unwrap();
        assert!(fs::write(&file, b"[]\n").is_err());
        assert!(fs::remove_file(&file).is_err());

        let extra = directory.join("before/extra.json");
        fs::write(&extra, b"{}\n").unwrap();
        let error = window.load(|| manifest(backend, &directory)).unwrap_err();
        assert!(error.to_string().contains("新成员"));
        let error = window.finish().unwrap_err().to_string();
        assert!(error.contains("末次完整复核失败") && error.contains("完整文件清单发生变化"));

        fs::remove_file(extra).unwrap();
        window.load(|| manifest(backend, &directory)).unwrap();
        window.finish().unwrap();
        drop(window);
        fs::remove_file(file).unwrap();
    }

    #[test]
    #[ignore = "Windows 历史清单原文件数的受控容量验证"]
    fn held_history_manifest_handles_the_registered_file_count() {
        use std::time::Instant;

        const FILE_COUNT: usize = 10_216;
        const FILES_PER_DIRECTORY: usize = 256;
        const CONTENT: &[u8] = b"{}\n";

        let (_temporary, backend, directory) = fixture();
        let root = directory.join("before/capacity");
        for start in (0..FILE_COUNT - 2).step_by(FILES_PER_DIRECTORY) {
            let batch = root.join(format!("{start:05}"));
            fs::create_dir_all(&batch).unwrap();
            let end = (start + FILES_PER_DIRECTORY).min(FILE_COUNT - 2);
            for index in start..end {
                fs::write(batch.join(format!("{index:05}.json")), CONTENT).unwrap();
            }
        }

        let started = Instant::now();
        let original = inventory::manifest(&directory).unwrap();
        let full = started.elapsed();
        assert_eq!(original.len(), FILE_COUNT);
        assert!(original.iter().all(|file| file["bytes"] == 3));

        let window = Window::default();
        let started = Instant::now();
        let held = window.load(|| manifest(backend, &directory)).unwrap();
        let first = started.elapsed();
        assert_eq!(held.as_slice(), original.as_slice());

        let started = Instant::now();
        let cached = window.load(|| manifest(backend, &directory)).unwrap();
        let hit = started.elapsed();
        assert_eq!(cached.as_slice(), original.as_slice());
        assert!(Rc::ptr_eq(&held, &cached));

        let started = Instant::now();
        window.finish().unwrap();
        let last = started.elapsed();
        println!(
            "Windows 历史清单容量 files={FILE_COUNT} bytes={} full_ms={} first_hold_ms={} hit_ms={} final_ms={}",
            FILE_COUNT * CONTENT.len(),
            full.as_millis(),
            first.as_millis(),
            hit.as_millis(),
            last.as_millis(),
        );
    }
}
