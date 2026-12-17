//! 持有已封存的 SQL 和对象正文。独立恢复写入期间还保护完整的导出证明。
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SavedObjectInputs, digest};
use crate::{Result, recovery::fixture_control::artifact::runtime::HeldRuntime};

#[cfg(windows)]
use {
    crate::recovery::clone::native::target_verify::guard::{HeldSourceTree, Inputs},
    std::{
        collections::{BTreeMap, BTreeSet},
        os::windows::fs::MetadataExt,
    },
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

// 仅与同一完整导出树共存。根外原请求仍由 SavedObjectInputs 逐次读取。
#[cfg(windows)]
pub(super) struct HeldEvidence {
    bindings: Value,
    pub(super) evidence: super::Evidence,
}

#[cfg(windows)]
impl HeldEvidence {
    fn open(root: &Path, export: &Value, proofs: &Value) -> Result<Self> {
        let evidence = super::Evidence::load(root, export)?;
        let held = Self {
            bindings: export["evidence"].clone(),
            evidence,
        };
        held.check(root, export, proofs)?;
        Ok(held)
    }

    fn check(&self, root: &Path, export: &Value, proofs: &Value) -> Result<()> {
        if export["evidence"] != self.bindings {
            return Err("持有期间原导出九项证明映射变化".into());
        }
        for &name in super::EVIDENCE {
            // safe_file 每次核对路径和链接，并把原路径登记到本次读取窗口。
            let path = digest::safe_file(root, &format!("{name}.json"))?;
            let key = crate::recovery::clone::native::lifecycle::manifest::path_text(
                &path,
                "原始证明路径",
            )?;
            let entry = &self.bindings[name];
            if proofs.get(&key)
                != Some(&serde_json::json!({"bytes":entry["bytes"],"sha256":entry["sha256"]}))
            {
                return Err("持有导出证明与完整原件清单不同".into());
            }
        }
        Ok(())
    }
}

pub(crate) struct HeldPayloads {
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
    proof_paths: Vec<PathBuf>,
    #[cfg(windows)]
    tools: Option<Inputs>,
    #[cfg(windows)]
    request: Value,
    #[cfg(windows)]
    inventory: Value,
    #[cfg(windows)]
    frozen: Option<(super::FrozenExport, HeldEvidence)>,
    runtime: Option<HeldRuntime>,
    #[cfg(not(windows))]
    impossible: std::convert::Infallible,
}

impl HeldPayloads {
    #[cfg(windows)]
    pub(crate) fn open(backend: &Path, descriptor: &Value) -> Result<Self> {
        Self::open_inner(backend, descriptor, false)
    }

    #[cfg(windows)]
    pub(in crate::recovery) fn for_restore(
        backend: &Path,
        descriptor: &Value,
        direct: bool,
    ) -> Result<Self> {
        let mut held = Self::open_inner(backend, descriptor, true)?;
        if direct && let Err(error) = held.bind_runtime(backend) {
            return match held.check_end() {
                Ok(()) => Err(error),
                Err(_) => Err(format!("{error}；原导出保护后验也失败").into()),
            };
        }
        Ok(held)
    }

    #[cfg(windows)]
    fn bind_runtime(&mut self, backend: &Path) -> Result<()> {
        let runtime = crate::recovery::clone::native::resources::common::bound_file(
            backend,
            &self.request["runtime"],
            "原 STOP 运行登记",
        )?;
        let execution = super::input::execution_backend(backend, &self.request)?;
        self.runtime = HeldRuntime::open(
            &execution,
            runtime.parent().ok_or("原 STOP 运行登记缺少父目录")?,
        )?;
        Ok(())
    }

    pub(in crate::recovery) fn runtime(&self) -> Option<&HeldRuntime> {
        self.runtime.as_ref()
    }

    #[cfg(windows)]
    fn open_inner(backend: &Path, descriptor: &Value, hold_proofs: bool) -> Result<Self> {
        let inputs = SavedObjectInputs::load(backend, descriptor)?;
        let payloads = declared_payloads(&inputs.root, &inputs.export)?;
        let export = inputs.root.join("export.json");
        let paths = || payloads.keys().chain([&export]);
        let proofs = if hold_proofs {
            super::evidence::frozen_paths(
                backend,
                &inputs.request["source"],
                &inputs.export,
                &inputs.root,
            )?
        } else {
            Default::default()
        };
        // 根外只允许原请求，SavedObjectInputs 每次都按收据摘要重新读取它。
        let request = Path::new(super::document::text(
            &inputs.export["request"]["path"],
            "原请求路径",
        )?);
        let protected = proof_paths(&inputs.root, request, &proofs)?;
        let tree = HeldSourceTree::open(
            &inputs.root,
            paths().cloned().chain(protected.iter().cloned()),
            &[],
        )?;
        let metadata = paths()
            .map(|path| Ok((path.clone(), Metadata::read(path)?)))
            .collect::<Result<_>>()?;
        // 仅在独立恢复期间持有已验证请求中的工具。取得句柄后再做一次完整验证。
        let tools = if hold_proofs && inputs.request["kind"] == super::input::CANDIDATE_REQUEST {
            let paths = super::document::object(&inputs.request["tools"], "原导出工具")?
                .values()
                .map(|tool| {
                    super::document::text(&tool["path"], "原导出工具路径").map(PathBuf::from)
                })
                .collect::<Result<Vec<_>>>()?;
            Some(Inputs::open(paths)?)
        } else {
            None
        };
        let full = if hold_proofs {
            verify_bound(
                backend,
                descriptor,
                &inputs.root,
                &tree,
                &protected,
                &payloads,
            )?
        } else {
            super::verify(backend, descriptor)?
        };
        if full.request != inputs.request || full.inventory != inputs.inventory {
            return Err("源导出请求或库存与取得文件句柄前不同".into());
        }
        if hold_proofs {
            let verified = super::document::object(full.proof_files.value(), "原导出完整证明")?;
            if verified.len() != proofs.len()
                || verified
                    .keys()
                    .any(|name| !proofs.contains(Path::new(name)))
            {
                return Err("持有的原始证明集合与完整导出复核不同".into());
            }
        }
        let evidence = hold_proofs
            .then(|| HeldEvidence::open(&inputs.root, &inputs.export, full.proof_files.value()))
            .transpose()?;
        let held = Self {
            backend: backend.to_path_buf(),
            descriptor: descriptor.clone(),
            root: inputs.root,
            payloads,
            metadata,
            tree,
            proof_paths: protected,
            tools,
            request: full.request.clone(),
            inventory: full.inventory.clone(),
            frozen: evidence.map(|proof| (full, proof)),
            runtime: None,
        };
        held.check_tree()?;
        Ok(held)
    }

    #[cfg(windows)]
    pub(super) fn tools(&self) -> Option<&Inputs> {
        self.tools.as_ref()
    }

    /// 仅把已完整核验的直建恢复工具借给同一导出、同一原请求。
    pub(in crate::recovery) fn direct_tools(
        &self,
        backend: &Path,
        descriptor: &Value,
        request: &Value,
    ) -> Result<Option<&crate::recovery::clone::native::target_verify::guard::Inputs>> {
        #[cfg(windows)]
        {
            let Some(tools) = self.tools() else {
                return Ok(None);
            };
            if self.frozen.is_none()
                || request["kind"] != super::input::CANDIDATE_REQUEST
                || (backend != self.backend
                    && backend.canonicalize()? != self.backend.canonicalize()?)
                || descriptor != &self.descriptor
                || request != &self.request
            {
                return Err("原 MySQL 工具与持有的直建导出请求不一致".into());
            }
            Ok(Some(tools))
        }
        #[cfg(not(windows))]
        {
            let _ = (backend, descriptor, request);
            match self.impossible {}
        }
    }

    #[cfg(windows)]
    pub(super) fn frozen(&self) -> Option<&(super::FrozenExport, HeldEvidence)> {
        self.frozen.as_ref()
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
            self.check_tree()?;
            if let Some((original, held)) = &self.frozen {
                held.check(&inputs.root, &inputs.export, original.proof_files.value())?;
                let source = &inputs.request["source"];
                let public =
                    crate::recovery::clone::native::s3::app_configuration::public_configuration(
                        backend,
                        &source["s3"]["configuration"],
                    )?;
                if public != inputs.export["source"]["s3"] {
                    return Err("受保护导出对象配置与原来源不一致".into());
                }
            }
            Ok(())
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
            self.finish_export(|_, _, _| Ok(()))
        }
        #[cfg(not(windows))]
        match self.impossible {}
    }

    /// 仅供首次发布读取使用。返回的是刚在完整文件保护下重新计算的正文及证明。
    #[cfg(windows)]
    pub(in crate::recovery::clone::native::export) fn first_export(
        &self,
    ) -> Result<super::FrozenExport> {
        self.frozen
            .as_ref()
            .map(|(original, _)| original.clone())
            .ok_or_else(|| "ARM 首验未取得完整的源导出证明".into())
    }

    /// 先独立重建全部载荷，再让发布校验使用本次结果，最后核对保护及运行来源。
    #[cfg(windows)]
    pub(in crate::recovery::clone::native::export) fn finish_export<T>(
        &self,
        project: impl FnOnce(&Path, &Value, super::FrozenExport) -> Result<T>,
    ) -> Result<T> {
        let before = self.check_tree();
        let full = if self.frozen.is_some() && before.is_ok() {
            verify_bound(
                &self.backend,
                &self.descriptor,
                &self.root,
                &self.tree,
                &self.proof_paths,
                &self.payloads,
            )
        } else {
            super::verify(&self.backend, &self.descriptor)
        }
        .and_then(|full| {
            if let Some((original, _)) = &self.frozen
                && (full.proof_files.value() != original.proof_files.value()
                    || full.captures != original.captures
                    || full.generation != original.generation)
            {
                return Err("导出终检与写入前的证明、对象或代次不同".into());
            }
            if full.request != self.request || full.inventory != self.inventory {
                return Err("源导出完整终检的请求或库存不同".into());
            }
            Ok(full)
        });
        let projected = match before {
            Ok(()) => full.and_then(|verified| project(&self.backend, &self.descriptor, verified)),
            Err(error) => finish(Err(error), full.map(drop)),
        };
        let after = self.check_tree();
        let runtime = self.runtime.as_ref().map_or(Ok(()), HeldRuntime::check_end);
        finish(finish(projected, after), runtime)
    }

    #[cfg(windows)]
    fn check_tree(&self) -> Result<()> {
        if let Some(tools) = &self.tools {
            tools.check_identities()?;
        }
        self.tree.checkpoint()?;
        for (path, expected) in &self.metadata {
            if Metadata::read(path)? != *expected {
                return Err("受保护源导出载荷的文件属性或时间变化".into());
            }
        }
        Ok(())
    }
}

// 只在完整重建的调用栈上借用本轮的原树，不能用这项借用取得已验内容。
#[cfg(windows)]
pub(in crate::recovery) struct CaptureProofs<'a> {
    root: &'a Path,
    tree: &'a HeldSourceTree,
    files: BTreeSet<&'a Path>,
}

#[cfg(windows)]
impl CaptureProofs<'_> {
    pub(in crate::recovery) fn require_root(&self, root: &Path) -> Result<()> {
        if self.root != root {
            return Err("对象采集原件不属于本轮导出根".into());
        }
        Ok(())
    }

    pub(in crate::recovery) fn require_files(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<()> {
        for path in paths {
            if !self.files.contains(path.as_path()) {
                return Err("对象采集证明或正文未由本轮完整导出保护".into());
            }
        }
        Ok(())
    }

    fn with_checked<T>(&self, verify: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let check = || self.tree.check_selected_paths(self.root, &self.files);
        let result = check().and_then(|()| verify(self));
        finish(result, check())
    }
}

#[cfg(windows)]
fn verify_bound(
    backend: &Path,
    descriptor: &Value,
    root: &Path,
    tree: &HeldSourceTree,
    proofs: &[PathBuf],
    payloads: &BTreeMap<PathBuf, digest::FileDigest>,
) -> Result<super::FrozenExport> {
    // 证明清单不含正文。只从已登记载荷补入正文，SQL 仍按原规则验收。
    let bodies = payloads
        .keys()
        .filter(|file| file.file_name().is_some_and(|name| name == "object.bin"));
    let files = proofs.iter().chain(bodies).map(PathBuf::as_path).collect();
    CaptureProofs { root, tree, files }.with_checked(|checked| {
        super::verify_saved(
            backend,
            descriptor,
            Some(super::SavedProtection::Rebuild(checked)),
        )
    })
}

#[cfg(windows)]
fn finish<T>(result: Result<T>, end: Result<()>) -> Result<T> {
    match (result, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(primary), Err(terminal)) => {
            Err(format!("{primary}；导出保护终检也失败：{terminal}").into())
        }
    }
}

#[cfg(windows)]
fn proof_paths(
    root: &Path,
    request: &Path,
    proofs: &std::collections::BTreeSet<PathBuf>,
) -> Result<Vec<PathBuf>> {
    let mut protected = Vec::new();
    for path in proofs {
        if path.starts_with(root) {
            protected.push(path.clone());
        } else if path != request {
            return Err("导出目录外只能引用已绑定的原请求".into());
        }
    }
    Ok(protected)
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

    #[test]
    fn windows_held_export_rebuild_limits_reuse_to_exact_originals() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let capture = root.join("capture");
        fs::create_dir(&capture)?;
        let proof = capture.join("head-before.json");
        let body = capture.join("object.bin");
        let retained = root.join("retained.log");
        for path in [&proof, &body, &retained] {
            fs::write(path, b"same")?;
        }
        let paths = [proof.clone(), body.clone()];
        let tree = HeldSourceTree::open(&root, paths.clone(), &[])?;
        let files = BTreeSet::from([proof.as_path(), body.as_path()]);
        let protected = CaptureProofs {
            root: &root,
            tree: &tree,
            files,
        };
        protected.with_checked(|source| {
            source.require_root(&root)?;
            assert!(source.require_root(&capture).is_err());
            source.require_files(paths.clone())?;
            assert!(source.require_files([retained.clone()]).is_err());
            assert!(fs::rename(&retained, &body).is_err());
            assert!(fs::write(&proof, b"changed").is_err());
            fs::write(&retained, b"retained separately")?;
            Ok(())
        })?;
        let missing = CaptureProofs {
            files: BTreeSet::from([proof.as_path()]),
            ..protected
        };
        assert!(
            missing
                .with_checked(|source| source.require_files(paths))
                .is_err()
        );
        let unheld = CaptureProofs {
            files: BTreeSet::from([retained.as_path()]),
            ..missing
        };
        assert!(
            unheld
                .with_checked::<()>(|_| panic!("未持有文件不得进入重建"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn windows_held_export_rebuild_keeps_failure_and_checks_final_membership() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let body = root.join("object.bin");
        fs::write(&body, b"body")?;
        let tree = HeldSourceTree::open(&root, [body.clone()], &[])?;
        let protected = CaptureProofs {
            root: &root,
            tree: &tree,
            files: BTreeSet::from([body.as_path()]),
        };
        let error = protected
            .with_checked::<()>(|_| {
                fs::write(root.join("new"), b"changed")?;
                Err("原始证明不匹配".into())
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("原始证明不匹配"));
        assert!(error.contains("导出保护终检也失败"));
        Ok(())
    }

    #[test]
    fn windows_held_export_protects_proofs_and_rejects_unbound_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let request = root.parent().unwrap().join("outside.json");
        let proof = root.join("capture.json");
        fs::write(&proof, b"original").unwrap();
        let mut paths = std::collections::BTreeSet::from([request.clone(), proof.clone()]);
        let protected = proof_paths(&root, &request, &paths).unwrap();
        assert_eq!(protected, std::slice::from_ref(&proof));
        let held = HeldSourceTree::open(&root, protected, &[]).unwrap();
        assert!(fs::write(&proof, b"modified").is_err());
        fs::write(root.join("failure.json"), b"{}").unwrap();
        assert!(held.checkpoint().is_err());
        paths.insert(request.with_extension("other"));
        assert!(proof_paths(&root, &request, &paths).is_err());
    }

    #[test]
    fn windows_held_export_binds_all_local_evidence_and_rejects_drift() -> Result<()> {
        use crate::recovery::clone::native::lifecycle::manifest::path_text;
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut export = json!({"evidence":{}});
        let mut proofs = json!({});
        let mut files = Vec::new();
        for &name in super::super::EVIDENCE {
            let filename = format!("{name}.json");
            let path = root.join(&filename);
            fs::write(&path, serde_json::to_vec(&json!({"name":name}))?)?;
            let actual = digest::file(&path)?;
            proofs[path_text(&path, "测试证明")?] =
                json!({"bytes":actual.bytes,"sha256":actual.sha256});
            export["evidence"][name] =
                json!({"file":filename,"bytes":actual.bytes,"sha256":actual.sha256});
            files.push(path);
        }
        let tree = HeldSourceTree::open(&root, files, &[])?;
        let held = HeldEvidence::open(&root, &export, &proofs)?;
        tree.checkpoint()?;
        held.check(&root, &export, &proofs)?;
        assert_eq!(
            held.evidence.values,
            super::super::Evidence::load(&root, &export)?.values
        );
        let original = root.join("schema-after.json");
        assert!(fs::rename(&original, root.join("other.json")).is_err());
        assert!(fs::write(&original, b"{}").is_err());
        let mut swapped = export.clone();
        swapped["evidence"]["schema-after"]["file"] = json!("schema-before.json");
        assert!(held.check(&root, &swapped, &proofs).is_err());
        let key = path_text(&original, "测试证明")?;
        for field in ["bytes", "sha256"] {
            let mut changed = proofs.clone();
            changed[&key][field] = Value::Null;
            assert!(HeldEvidence::open(&root, &export, &changed).is_err());
        }
        let mut missing = proofs;
        missing.as_object_mut().unwrap().remove(&key);
        assert!(held.check(&root, &export, &missing).is_err());
        tree.checkpoint()?;
        drop(tree);
        // 释放后替换同一路径，完整读回必须重新核对原字节。
        fs::write(original, b"{}")?;
        assert!(super::super::Evidence::load(&root, &export).is_err());
        Ok(())
    }

    #[test]
    fn windows_held_export_requires_the_exact_payload_closure() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let body = root.join("object.bin");
        fs::write(&body, b"data").unwrap();
        let digest = digest::file(&body).unwrap();
        let object = json!({"file":"object.bin","bytes":digest.bytes,"sha256":digest.sha256});
        let mut export = json!({"objects":[{"entries":[{"artifact":object}]}]});
        let dump = root.join("db.sql");
        fs::write(&dump, b"SELECT 1;\n").unwrap();
        let actual = digest::file(&dump).unwrap();

        export["databases"] = json!([{"artifact":{
            "file":"db.sql","bytes":actual.bytes,"sha256":actual.sha256,
        }}]);
        let payloads = declared_payloads(&root, &export).unwrap();
        assert_eq!(payloads.len(), 2);
        let mut duplicate = export.clone();
        duplicate["databases"][0]["artifact"] = object;
        assert!(declared_payloads(&root, &duplicate).is_err());
        let tree = HeldSourceTree::open(&root, payloads.keys().cloned(), &[]).unwrap();
        assert!(fs::write(&dump, b"SELECT 2;\n").is_err());
        assert!(fs::write(&body, b"same").is_err());
        let unexpected = body.with_extension("new");
        fs::write(&unexpected, b"new member").unwrap();
        assert!(tree.checkpoint().is_err());
        fs::remove_file(unexpected).unwrap();
        tree.checkpoint().unwrap();
        drop(tree);
        fs::remove_file(dump).unwrap();
        assert!(declared_payloads(&root, &export).is_err());

        fs::write(body, b"later").unwrap();
    }
}
