//! 复制开始时绑定完整证明集合。共享证明贯穿每个请求，对象证明由当前批次和阶段终检核对。
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{FrozenExport, Models, catalog, digest, document, evidence, reject_failure};
use crate::{
    Result,
    recovery::clone::native::{lifecycle::manifest, target_verify::guard::Inputs},
};

pub(in crate::recovery::clone::native) struct GlobalProofs {
    root: PathBuf,
    held: Inputs,
}

impl GlobalProofs {
    pub(in crate::recovery::clone::native) fn open(
        backend: &Path,
        root: &Path,
        export: &Value,
        frozen: &FrozenExport,
        execution: &Path,
    ) -> Result<Self> {
        let global = evidence::global_paths(backend, &frozen.request["source"], export, root)?;
        let mut all = global.clone();
        evidence::extend_objects(&mut all, export, root)?;
        let catalog = catalog::load_ordered(execution, true)?;
        Self::bind(
            root,
            global,
            &all,
            frozen.proof_files.value(),
            catalog.sources,
        )
    }

    fn bind(
        root: &Path,
        global: BTreeSet<PathBuf>,
        all: &BTreeSet<PathBuf>,
        proofs: &Value,
        catalog: Vec<PathBuf>,
    ) -> Result<Self> {
        let files = document::object(proofs, "冻结复制证明")?;
        if all.len() != files.len() || !global.is_subset(all) {
            return Err("原导出小型证明集合缺失或包含额外文件".into());
        }
        for path in all {
            if !files.contains_key(&manifest::path_text(path, "冻结证明路径")?) {
                return Err("原导出小型证明路径与已核验集合不同".into());
            }
        }
        let held = Inputs::open(global.iter().cloned().chain(catalog))?;
        for path in global {
            let original = &files[&manifest::path_text(&path, "共享证明路径")?];
            let digest = digest::file(&path)?;
            if original["bytes"].as_u64() != Some(digest.bytes)
                || original["sha256"] != digest.sha256
            {
                return Err("建立复制保护时共享证明已变化".into());
            }
        }
        held.check()?;
        Ok(Self {
            root: root.to_owned(),
            held,
        })
    }

    pub(in crate::recovery::clone::native) fn checkpoint(&self) -> Result<()> {
        reject_failure(&self.root)?;
        #[cfg(windows)]
        return self.held.check_identities();
        #[cfg(not(windows))]
        self.held.check()
    }

    pub(in crate::recovery::clone::native) fn check_catalog(
        &self,
        execution: &Path,
        export: &Value,
    ) -> Result<()> {
        if Models::load_saved(execution)?.fingerprint()? != export["catalog_sha256"] {
            return Err("复制来源的实际 catalog 与原导出不同".into());
        }
        self.checkpoint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    impl GlobalProofs {
        pub(in crate::recovery::clone::native) fn for_object_test(
            root: &Path,
            schema: &Path,
            proofs: &Value,
        ) -> Result<Self> {
            let paths = document::object(proofs, "测试证明集合")?
                .keys()
                .map(PathBuf::from)
                .collect();
            Self::bind(
                root,
                BTreeSet::from([schema.to_owned()]),
                &paths,
                proofs,
                vec![],
            )
        }
    }

    #[test]
    fn global_copy_proofs_require_complete_keys_without_reading_unselected_objects() {
        let dir = tempfile::tempdir().unwrap();
        let root =
            crate::recovery::fixture_control::portable_path(&dir.path().canonicalize().unwrap());
        let schema = root.join("schema-before.json");
        let object = root.join("unused").join("get.diagnostic.json");
        fs::write(&schema, b"original").unwrap();
        let global = BTreeSet::from([schema.clone()]);
        let all = BTreeSet::from([schema.clone(), object.clone()]);
        let binding = |path: &Path| manifest::path_text(path, "测试路径").unwrap();
        let hash = digest::file(&schema).unwrap();
        let mut proofs = json!({(binding(&schema)):{"bytes":hash.bytes,"sha256":hash.sha256}});
        let bind = |proofs: &Value| GlobalProofs::bind(&root, global.clone(), &all, proofs, vec![]);
        assert!(bind(&json!({})).is_err());
        assert!(bind(&proofs).is_err());
        proofs[binding(&object)] = json!({"bytes":0,"sha256":"0".repeat(64)});
        let mut wrong = proofs.clone();
        wrong.as_object_mut().unwrap().remove(&binding(&object));
        wrong["other"] = json!({});
        assert!(bind(&wrong).is_err());
        let window = crate::recovery::runtime::dataset_authority::reads::Window::direct().unwrap();
        let held = bind(&proofs).unwrap();
        held.checkpoint().unwrap();
        assert_eq!(window.recorded_files(), global);
        window.finish(Ok(())).unwrap();
        drop(window);
        assert!(!object.exists());
        fs::write(root.join("failure.json"), b"{}").unwrap();
        assert!(held.checkpoint().is_err());
        fs::remove_file(root.join("failure.json")).unwrap();
        #[cfg(windows)]
        assert!(fs::write(&schema, b"modified").is_err());
        #[cfg(not(windows))]
        {
            fs::write(&schema, b"modified").unwrap();
            assert!(held.checkpoint().is_err());
        }
        drop(held);
        fs::write(&schema, b"modified").unwrap();
        assert!(bind(&proofs).is_err());
    }
}
