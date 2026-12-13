//! 仅在独立恢复写入期间复用已封口运行的静态构建来源。
use super::Binding;
use crate::Result;
use std::path::Path;

#[cfg(windows)]
use {
    crate::recovery::{
        clone::native::{bridge, target_verify::guard::Inputs},
        fixture_control::source_pair::execution::HeldTargetSource,
    },
    serde_json::Value,
    std::path::PathBuf,
};

#[cfg(windows)]
pub(in crate::recovery) struct HeldRuntime {
    root: PathBuf,
    directory: PathBuf,
    source: HeldTargetSource,
    pair: Value,
    files: Inputs,
    binaries: Inputs,
    jobs: u8,
}

#[cfg(not(windows))]
pub(in crate::recovery) enum HeldRuntime {}

impl HeldRuntime {
    #[cfg(windows)]
    pub(in crate::recovery) fn open(root: &Path, directory: &Path) -> Result<Option<Self>> {
        let Some(source) = super::hold_published_source(root, directory)? else {
            return Ok(None);
        };
        let files = Inputs::open(
            [
                "runtime.json",
                "runtime-evidence.json",
                "source-pair.json",
                "build-evidence.json",
                "binaries.json",
            ]
            .map(|name| directory.join(name)),
        )?;
        let pair = super::read_json(
            &directory.join("source-pair.json"),
            "已发布来源组合",
            16 * 1024,
        )?;
        let held = Self {
            root: root.to_owned(),
            directory: directory.to_owned(),
            source,
            pair,
            files,
            binaries: hold_binaries(directory)?,
            jobs: bridge::build_jobs(root)?,
        };
        held.check_end()?;
        Ok(Some(held))
    }

    pub(in crate::recovery) fn load(&self, root: &Path, directory: &Path) -> Result<Binding> {
        #[cfg(windows)]
        {
            if root != self.root || directory != self.directory {
                return Err("原 STOP 的执行根或运行目录与受保护的运行登记不同".into());
            }
            self.check_files()?;
            let binding = super::verify_configuration(root, directory)?;
            self.check_files()?;
            Ok(binding)
        }
        #[cfg(not(windows))]
        {
            let _ = (root, directory);
            match *self {}
        }
    }

    #[cfg(windows)]
    fn check_files(&self) -> Result<()> {
        self.files.check_identities()?;
        self.binaries.check_identities()?;
        if bridge::build_jobs(&self.root)? != self.jobs {
            return Err("原 STOP 构建并发配置在恢复期间变化".into());
        }
        Ok(())
    }

    pub(in crate::recovery) fn checkpoint(&self) -> Result<()> {
        #[cfg(windows)]
        {
            self.source
                .with_pair(&self.root, &self.pair, |_| self.check_files())
        }
        #[cfg(not(windows))]
        match *self {}
    }

    #[cfg(windows)]
    pub(in crate::recovery) fn check_end(&self) -> Result<()> {
        let before = self.check_files();
        let full = super::verify(&self.root, &self.directory);
        let source = self.source.check_end();
        let after = self.check_files();
        before.and(full).and(source).and(after)
    }
}

#[cfg(windows)]
fn hold_binaries(directory: &Path) -> Result<Inputs> {
    let registered = super::read_binaries(directory)?;
    let mut paths = Vec::new();
    for value in registered
        .as_object()
        .ok_or("缺少原运行二进制清单")?
        .values()
    {
        paths.push(PathBuf::from(value.as_str().ok_or("原运行二进制缺少路径")?));
    }
    let held = Inputs::open(paths)?;
    if super::read_binaries(directory)? != registered {
        return Err("原运行二进制清单在保护期间变化".into());
    }
    Ok(held)
}

#[cfg(all(test, windows))]
#[test]
fn held_stop_protects_each_of_the_four_registered_binaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::recovery::fixture_control::portable_path(&dir.path().canonicalize().unwrap());
    let mut files = serde_json::Map::new();
    for name in [
        "ryframe",
        "ryframe-worker",
        "ryframe-reset",
        "ryframe-migrate",
    ] {
        let path = root.join(format!("{name}.exe"));
        std::fs::write(&path, name).unwrap();
        files.insert(name.into(), serde_json::json!(path));
    }
    std::fs::write(
        root.join("binaries.json"),
        serde_json::to_vec(&files).unwrap(),
    )
    .unwrap();
    let held = hold_binaries(&root).unwrap();
    for path in files.values() {
        assert!(std::fs::write(path.as_str().unwrap(), "changed").is_err());
    }
    held.check_identities().unwrap();
    drop(held);
    std::fs::remove_file(root.join("ryframe-reset.exe")).unwrap();
    assert!(hold_binaries(&root).is_err());
}
