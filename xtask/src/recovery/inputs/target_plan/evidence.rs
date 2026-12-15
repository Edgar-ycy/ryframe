//! 正式目标计划保护原参考文件、目标计划及其五项原证据。
use std::{fs, path::Path};

use serde_json::{Value, json};

use crate::{
    Result,
    cli::RestoreSources,
    local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path},
    recovery::{
        clone::native::{
            resources::common::device_inode_for,
            target_verify::evidence_protocol::inventory_history,
        },
        inputs::document::{self, Document},
        monitoring::execution::ProtectedInputs,
    },
};

use super::source_binding;

fn names(sources: RestoreSources<()>) -> [&'static str; 5] {
    [
        "backup_receipt",
        sources.field(),
        "arm_input",
        "fresh_target_verify",
        "product_plan",
    ]
}

pub(in crate::recovery) struct Frame<'a> {
    pub(in crate::recovery) reference: &'a Document,
    pub(in crate::recovery) target: Option<Document>,
    pub(in crate::recovery) evidence: Vec<Document>,
    pub(super) sources: RestoreSources<()>,
    fresh_parent: (u64, u64),
    held: ProtectedInputs,
}

impl<'a> Frame<'a> {
    pub(in crate::recovery) fn published(
        backend: &Path,
        reference: &'a Document,
        target: Document,
    ) -> Result<Self> {
        let sources = source_binding(&target.value)?;
        let mode = sources.map(|_| ());
        require_compatible_sources(reference, mode)?;
        let evidence = descriptors(&target.value, sources.value())
            .into_iter()
            .zip(names(mode))
            .map(|(value, label)| {
                document::bound_file(backend, value, label).map(|(_, document)| document)
            })
            .collect::<Result<Vec<_>>>()?;
        Self::read(backend, reference, Some(target), evidence, mode)
    }

    pub(in crate::recovery) fn explicit(
        backend: &Path,
        reference: &'a Document,
        [backup, arm, fresh, product]: [&Path; 4],
        sources: RestoreSources<&Path>,
    ) -> Result<Self> {
        let mode = sources.map(|_| ());
        require_compatible_sources(reference, mode)?;
        let independent = super::super::reference::is_independent_b1(&reference.value);
        let evidence = [backup, sources.value(), arm, fresh, product]
            .into_iter()
            .zip(names(mode))
            .map(|(path, label)| {
                if independent && label == "arm_input" {
                    // 按五项原顺序读取。独立 ARM 先拒绝越界和链接，再绑定规范路径。
                    validate_local_test_path(path, backend, LocalTestPathKind::ExistingFile)
                        .map_err(|error| format!("{label}无效：{error}"))?;
                    let canonical = path
                        .canonicalize()
                        .map_err(|error| format!("{label}规范路径读取失败：{error}"))?;
                    let canonical = crate::recovery::fixture_control::portable_path(&canonical);
                    return document::read(&canonical, backend, label);
                }
                document::read(path, backend, label)
            })
            .collect::<Result<Vec<_>>>()?;
        Self::read(backend, reference, None, evidence, mode)
    }

    fn read(
        backend: &Path,
        reference: &'a Document,
        target: Option<Document>,
        evidence: Vec<Document>,
        sources: RestoreSources<()>,
    ) -> Result<Self> {
        validate_local_test_path(&reference.path, backend, LocalTestPathKind::ExistingFile)?;
        let held = ProtectedInputs::open(
            std::iter::once(reference)
                .chain(target.iter())
                .chain(&evidence)
                .map(|file| file.path.clone()),
        )?;
        let fresh_parent = check_fresh_parent(&fresh_evidence(&evidence)?.path)?;
        Ok(Self {
            reference,
            target,
            evidence,
            sources,
            fresh_parent,
            held,
        })
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.held.assert_unchanged()?;
        if check_fresh_parent(&fresh_evidence(&self.evidence)?.path)? != self.fresh_parent {
            return Err("目标 verify 原父目录身份发生变化".into());
        }
        for input in std::iter::once(self.reference)
            .chain(self.target.iter())
            .chain(&self.evidence)
        {
            input.assert_unchanged()?;
        }
        Ok(())
    }

    pub(in crate::recovery) fn check_bindings(&self, value: &Value) -> Result<()> {
        let sources = source_binding(value)?;
        if self.evidence.len() != names(self.sources).len() || sources.map(|_| ()) != self.sources {
            return Err("参考目标计划没有保持显式五项证据的原路径和原始字节".into());
        }
        for ((binding, file), field) in descriptors(value, sources.value())
            .into_iter()
            .zip(&self.evidence)
            .zip(names(self.sources))
        {
            let expected = document::binding(file);
            if binding["path"] != expected["path"] {
                return Err(format!("目标计划证据 {field} 路径不符").into());
            }
            if binding != &expected {
                return Err(format!("目标计划证据 {field} 原始字节或绑定结构不符").into());
            }
        }
        Ok(())
    }

    pub(in crate::recovery) fn verify_fresh_inventory(
        &self,
        backend: &Path,
        request: &Value,
    ) -> Result<()> {
        let (parent, input) = self.fresh_inventory_input(request)?;
        inventory_history::verify(backend, parent, &input)?;
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn verify_held_inventory(
        &self,
        backend: &Path,
        request: &Value,
        window: &inventory_history::FreshWindow,
    ) -> Result<()> {
        let (parent, input) = self.fresh_inventory_input(request)?;
        let verify = fresh_evidence(&self.evidence)?;
        window.verify(backend, parent, &input, &document::binding(verify))
    }

    fn fresh_inventory_input(&self, request: &Value) -> Result<(&Path, Value)> {
        let verify = fresh_evidence(&self.evidence)?;
        let parent = verify.path.parent().ok_or("目标 verify 缺少父目录")?;
        Ok((
            parent,
            json!({
                "initial":verify.value["inventory"],
                "request":request,
                "resumed":false,
                "inventory_directory":parent.join("inventory"),
            }),
        ))
    }
}

fn require_compatible_sources(reference: &Document, sources: RestoreSources<()>) -> Result<()> {
    if matches!(sources, RestoreSources::Candidate(()))
        && !super::super::reference::is_independent_b1(&reference.value)
    {
        return Err("独立候选来源必须使用独立参考计划".into());
    }
    Ok(())
}

fn descriptors<'a>(value: &'a Value, sources: &'a Value) -> [&'a Value; 5] {
    [
        &value["backup_receipt"],
        sources,
        &value["arm_input"],
        &value["fresh_target"]["verify"],
        &value["product_plan_file"],
    ]
}

fn fresh_evidence(evidence: &[Document]) -> Result<&Document> {
    let [_, _, _, verify, _] = evidence else {
        return Err("参考目标计划必须绑定五项原证据".into());
    };
    Ok(verify)
}

pub(in crate::recovery) fn check_fresh_parent(verify: &Path) -> Result<(u64, u64)> {
    let parent = verify.parent().ok_or("目标 verify 缺少父目录")?;
    let identity = directory_identity(parent)?;
    for name in ["failure.json", "initialize.lock"] {
        match fs::symlink_metadata(parent.join(name)) {
            Ok(_) => return Err("目标 verify 目录存在失败证据或初始化锁，不能消费残留结果".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if directory_identity(parent)? != identity {
        return Err("目标 verify 原父目录身份在核验期间发生变化".into());
    }
    Ok(identity)
}

pub(in crate::recovery) fn directory_identity(path: &Path) -> Result<(u64, u64)> {
    validate_absolute_path(path, LocalTestPathKind::ExistingDirectory)?;
    device_inode_for(path, &fs::symlink_metadata(path)?)
}

#[cfg(test)]
#[test]
fn independent_explicit_arm_binds_only_the_canonical_original() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let backend = crate::recovery::fixture_control::portable_path(&fixture.path().canonicalize()?);
    let work = backend.join(".local-tests");
    fs::create_dir(&work)?;
    let write = |name: &str, value: Value| -> Result<Document> {
        let path = work.join(name);
        fs::write(&path, document::canonical_bytes(&value)?)?;
        document::read(&path, &backend, "测试原件")
    };
    let reference = write(
        "reference.json",
        json!({"kind":super::super::reference::INDEPENDENT_B1_KIND}),
    )?;
    let backup = write("backup.json", json!({}))?;
    let source = write("source.json", json!({}))?;
    let arm = write("result.json", json!({"arm":true}))?;
    let other = write("other.json", arm.value.clone())?;
    let fresh = write("verify.json", json!({}))?;
    let product = write("product.json", json!({}))?;
    let selected = work.join("result.json");
    #[cfg(windows)]
    let selected = {
        let mixed = std::path::PathBuf::from(format!("{}/result.json", work.display()));
        assert_ne!(mixed.as_os_str(), selected.as_os_str());
        mixed
    };
    let frame = Frame::explicit(
        &backend,
        &reference,
        [&backup.path, &selected, &fresh.path, &product.path],
        RestoreSources::Candidate(&source.path),
    )?;
    let mut value = json!({
        "format_version":2,"kind":super::KIND,
        "backup_receipt":document::binding(&backup),"candidate_sources":document::binding(&source),
        "arm_input":document::binding(&arm),"fresh_target":{"verify":document::binding(&fresh)},
        "product_plan_file":document::binding(&product)
    });
    frame.check_bindings(&value)?;
    frame.check()?;
    value["arm_input"] = document::binding(&other);
    let error = frame.check_bindings(&value).unwrap_err().to_string();
    assert_eq!(error, "目标计划证据 arm_input 路径不符");
    value["arm_input"] = document::binding(&arm);
    value["arm_input"]["sha256"] = json!("0".repeat(64));
    assert_eq!(
        frame.check_bindings(&value).unwrap_err().to_string(),
        "目标计划证据 arm_input 原始字节或绑定结构不符"
    );
    Ok(())
}
