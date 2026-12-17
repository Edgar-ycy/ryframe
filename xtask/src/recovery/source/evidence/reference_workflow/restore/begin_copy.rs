//! 只读核验同一正式备份发布者的完整独立副本。
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::super::{artifact_shape, exact, files, local::Lock, native, path, text};
use super::begin::BeginInputs;
#[cfg(windows)]
use crate::recovery::inputs::inventory::HeldArtifacts;
use crate::{
    Result,
    cli::RestoreBeginCopy,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::inputs::{
        document::{self, Document},
        domain::{identifier, validate_plan},
        inventory::verify_artifacts,
    },
    utc_timestamp::rfc3339_order_key,
};
use native::target_verify::guard::Inputs;

pub(super) struct VerifiedCopy {
    pub(super) receipt: Document,
    pub(super) root: PathBuf,
    pub(super) manifest: Document,
}

pub(super) struct CopyWindow {
    pub(super) copy: VerifiedCopy,
    publisher: Document,
    lock: Option<Lock>,
    #[cfg(windows)]
    held: Option<HeldArtifacts>,
}

impl CopyWindow {
    pub(super) fn open(
        backend: &Path,
        inputs: &BeginInputs<'_>,
        existing_work: Option<&Path>,
        options: &RestoreBeginCopy,
    ) -> Result<Self> {
        let publisher = document::read(&options.publisher_plan, backend, "原正式备份发布者")?;
        validate_plan(&publisher.value, backend)?;
        let work = files::work(&json!({"plan":publisher.value}), false)?;
        let work = path(&work)?;
        let lock = match existing_work {
            Some(existing) if work.canonicalize()? == existing.canonicalize()? => None,
            _ => Some(Lock::claim(work)?),
        };
        if existing_work.is_none()
            && publisher.value != inputs.backup_receipt.value["result"]["reference_plan"]
        {
            return Err("独立失败副本发布计划与已验备份收据不同".into());
        }
        let copy = verify_copy(
            backend,
            &publisher,
            inputs.root,
            inputs.manifest,
            &options.id,
        )?;
        let window = Self {
            #[cfg(windows)]
            held: if existing_work.is_none() {
                Some(HeldArtifacts::open(&copy.root, &copy.manifest.value)?)
            } else {
                None
            },
            copy,
            publisher,
            lock,
        };
        window.check()?;
        Ok(window)
    }

    pub(super) fn check(&self) -> Result<()> {
        if let Some(lock) = &self.lock {
            lock.check()?;
        }
        self.publisher.assert_unchanged()?;
        self.copy.receipt.assert_unchanged()?;
        self.copy.manifest.assert_unchanged()?;
        #[cfg(windows)]
        if let Some(held) = &self.held {
            held.verify(&self.copy.root, &self.copy.manifest.value)?;
        }
        Ok(())
    }

    pub(super) fn independent_checkpoint(&self) -> Result<()> {
        self.check()?;
        #[cfg(not(windows))]
        verify_artifacts(&self.copy.root, &self.copy.manifest.value)?;
        Ok(())
    }

    pub(super) fn independent_end(&self) -> Result<()> {
        #[cfg(windows)]
        {
            let held = self.held.as_ref().ok_or("缺少独立失败副本原件保护")?;
            super::combine(self.check(), held.check_end())
        }
        #[cfg(not(windows))]
        self.independent_checkpoint()
    }
}

// 独立目标的参考目录只能首次创建。用每份副本专属的同级目录，绝不占用正例。
pub(super) fn independent_work(
    work: &Path,
    backup_root: &Path,
    copy: Option<&RestoreBeginCopy>,
    retry: bool,
) -> Result<()> {
    const PREFIX: &str = "negative-copy-";
    let name = work
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or("参考目录缺少名称")?;
    let Some(copy) = copy else {
        if name.to_ascii_lowercase().starts_with(PREFIX) {
            return Err("负例保留目录不能用于正式恢复或前像接续".into());
        }
        return Ok(());
    };
    identifier(&copy.id)?;
    let parent = backup_root
        .parent()
        .and_then(Path::parent)
        .ok_or("正式备份缺少发布者父目录")?;
    if retry || work != parent.join(format!("{PREFIX}{}", copy.id)) {
        return Err("独立失败副本仅允许使用发布者工作目录同级的 negative-copy-<copy-id> 新目录，禁止前像接续".into());
    }
    Ok(())
}

pub(super) fn directory(
    normal: PathBuf,
    copy: &RestoreBeginCopy,
    original: &Value,
) -> Result<PathBuf> {
    identifier(&copy.id)?;
    if original["id"] == copy.id {
        return Err("失败副本必须有独立演练 ID".into());
    }
    let mut name = normal.into_os_string();
    name.push(format!("-copy-{}", copy.id));
    Ok(PathBuf::from(name))
}

/// 使用原正式备份发布者的参考计划查找副本。恢复侧参考计划可能属于其他目标侧。
fn verify_copy(
    backend: &Path,
    publisher_reference: &Document,
    original_root: &Path,
    original_manifest: &Document,
    copy_id: &str,
) -> Result<VerifiedCopy> {
    identifier(copy_id)?;
    let plan = &publisher_reference.value;
    let work = files::work(&json!({"plan": plan}), false)?;
    let work = path(&work)?;
    if original_root != work.join("backup")
        || original_manifest.path != original_root.join("manifest.json")
        || text(&original_manifest.value["id"])? != text(&plan["id"])?
        || text(&original_manifest.value["scope_id"])? != text(&plan["source"]["scope_id"])?
    {
        return Err("负例副本必须使用原正式备份发布者的根目录、清单和 scope".into());
    }
    let root = work.join(copy_id);
    if copy_id == text(&original_manifest.value["id"])? || root == original_root {
        return Err("失败演练必须使用独立备份ID和目录".into());
    }
    let roots = independent_roots(backend, original_root, &root)?;
    let receipt = document::read(
        &work.join(format!("copy-{copy_id}.json")),
        backend,
        "负例副本成功收据",
    )?;
    let manifest_path = root.join("manifest.json");
    let manifest = document::read(&manifest_path, backend, "负例副本清单")?;
    let documents = [publisher_reference, original_manifest, &receipt, &manifest];
    let guard = Inputs::open(documents.map(|document| document.path.clone()))?;
    verify_receipt(
        &receipt.value,
        plan,
        &document::binding(original_manifest),
        &root,
        &manifest_path,
    )?;
    verify_manifest(&original_manifest.value, &manifest.value, copy_id)?;
    artifact_shape(&manifest.value)?;
    verify_artifacts(&root, &manifest.value)?;
    if independent_roots(backend, original_root, &root)? != roots
        || path(&files::work(&json!({"plan": plan}), false)?)? != work
    {
        return Err("负例副本核验期间原根、副本根或发布者归属变化".into());
    }
    guard.check()?;
    for document in documents {
        document.assert_unchanged()?;
    }
    Ok(VerifiedCopy {
        receipt,
        root,
        manifest,
    })
}

fn independent_roots(backend: &Path, original: &Path, copied: &Path) -> Result<(PathBuf, PathBuf)> {
    for directory in [original, copied] {
        validate_local_test_path(directory, backend, LocalTestPathKind::ExistingDirectory)?;
    }
    let original = fs::canonicalize(original)?;
    let copied = fs::canonicalize(copied)?;
    if original.starts_with(&copied) || copied.starts_with(&original) {
        return Err("负例副本根目录与原正式备份根目录重叠".into());
    }
    Ok((original, copied))
}

fn verify_receipt(
    receipt: &Value,
    publisher_plan: &Value,
    original_manifest_binding: &Value,
    copy_root: &Path,
    copy_manifest: &Path,
) -> Result<()> {
    exact(
        receipt,
        &[
            "command",
            "plan_sha256",
            "started_at",
            "status",
            "completed_at",
            "result",
        ],
    )?;
    let started = rfc3339_order_key(text(&receipt["started_at"])?)?;
    let completed = rfc3339_order_key(text(&receipt["completed_at"])?)?;
    if receipt["command"] != "copy"
        || receipt["status"] != "completed"
        || receipt["plan_sha256"] != native::digest::plan_hash(publisher_plan)?
        || completed < started
    {
        return Err("负例必须使用同一正式备份发布者已经完成的复制收据".into());
    }
    let result = &receipt["result"];
    exact(
        result,
        &["manifest", "backup_root", "next", "source_manifest"],
    )?;
    text(&result["next"])?;
    if path(&result["backup_root"])? != copy_root
        || path(&result["manifest"])? != copy_manifest
        || result["source_manifest"] != *original_manifest_binding
    {
        return Err("复制收据的副本路径或原正式备份清单绑定不同".into());
    }
    Ok(())
}

fn verify_manifest(original: &Value, copied: &Value, copy_id: &str) -> Result<()> {
    if text(&original["id"])? == copy_id || text(&copied["id"])? != copy_id {
        return Err("负例副本清单必须具有本次独立复制ID".into());
    }
    let mut expected = original.clone();
    expected["id"] = json!(copy_id);
    if *copied != expected {
        return Err("负例副本清单除独立ID外必须与原正式备份清单精确相同".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_negative_work_never_claims_the_normal_or_other_copy_directory() -> Result<()> {
        let base = Path::new("drill");
        let backup = base.join("publisher/backup");
        let normal = base.join("restore");
        let reserved = base.join("negative-copy-missing");
        let mut copy = RestoreBeginCopy {
            publisher_plan: base.join("pub.json"),
            id: "missing".into(),
        };
        for retry in [false, true] {
            independent_work(&normal, &backup, None, retry)?;
            assert!(independent_work(&normal, &backup, Some(&copy), retry).is_err());
            assert!(independent_work(&reserved, &backup, None, retry).is_err());
        }
        independent_work(&reserved, &backup, Some(&copy), false)?;
        assert!(independent_work(&reserved, &backup, Some(&copy), true).is_err());
        for other in [
            base.join("negative-copy-corrupt"),
            backup.join("negative-copy-missing"),
            base.join("other/negative-copy-missing"),
        ] {
            assert!(independent_work(&other, &backup, Some(&copy), false).is_err());
        }
        copy.id = "../escape".into();
        assert!(independent_work(&reserved, &backup, Some(&copy), false).is_err());
        Ok(())
    }

    #[test]
    fn independent_copy_rechecks_receipts_lock_and_payload_until_finish() -> Result<()> {
        use crate::recovery::inputs::domain::{BUCKETS, file_sha256};
        let temp = tempfile::tempdir()?;
        let backend = crate::recovery::fixture_control::portable_path(&temp.path().canonicalize()?);
        let work = backend.join(".local-tests/publisher");
        let root = work.join("copy");
        fs::create_dir_all(&root)?;
        let write = |path: PathBuf, value: Value| -> Result<Document> {
            fs::write(&path, serde_json::to_vec(&value)?)?;
            document::read(&path, &backend, "副本测试原件")
        };
        let mut artifacts = Vec::new();
        for bucket in BUCKETS {
            let file = root.join(bucket);
            fs::write(&file, b"test")?;
            artifacts.push(
                json!({"relative_path":bucket, "resource":format!("objects:{bucket}"),
                "bytes":4, "sha256":file_sha256(&file)?}),
            );
        }
        let manifest = write(
            root.join("manifest.json"),
            json!({"databases":[],"artifacts":artifacts}),
        )?;
        let window = CopyWindow {
            lock: Some(Lock::claim(&work)?),
            publisher: write(work.join("publisher.json"), json!({"id":"publisher"}))?,
            #[cfg(windows)]
            held: Some(HeldArtifacts::open(&root, &manifest.value)?),
            copy: VerifiedCopy {
                root: root.clone(),
                manifest,
                receipt: write(work.join("copy.json"), json!({"id":"copy"}))?,
            },
        };
        assert!(Lock::claim(&work).is_err());
        window.independent_checkpoint()?;
        window.independent_end()?;
        let payload = root.join(BUCKETS[0]);
        #[cfg(windows)]
        assert!(fs::write(&payload, b"drft").is_err());
        #[cfg(not(windows))]
        {
            fs::write(&payload, b"drft")?;
            assert!(window.independent_checkpoint().is_err());
            assert!(window.independent_end().is_err());
            fs::write(&payload, b"test")?;
        }
        for document in [
            &window.publisher,
            &window.copy.receipt,
            &window.copy.manifest,
        ] {
            fs::write(&document.path, b"{}")?;
            assert!(window.independent_checkpoint().is_err());
            assert!(window.independent_end().is_err());
            fs::write(&document.path, &document.raw)?;
        }
        window.independent_end()?;
        let lock = work.join(".reference-lock");
        fs::rename(&lock, work.join("previous-lock"))?;
        fs::create_dir(&lock)?;
        assert!(window.independent_checkpoint().is_err());
        assert!(window.independent_end().is_err());
        drop(window);
        assert!(lock.is_dir());
        fs::write(payload, b"done")?;
        Ok(())
    }

    #[test]
    fn completed_copy_requires_the_exact_publisher_source_and_fixed_paths() {
        let work = if cfg!(windows) {
            Path::new(r"D:\reference-copy-fixture")
        } else {
            Path::new("/reference-copy-fixture")
        };
        let copy_root = work.join("copy-a");
        let copy_manifest = copy_root.join("manifest.json");
        let original = json!({
            "path":work.join("backup/manifest.json"),
            "bytes":17,
            "sha256":"a".repeat(64),
        });
        let plan = json!({"id":"original","target_side":"base","work_dir":work});
        let receipt = json!({
            "command":"copy",
            "plan_sha256":native::digest::plan_hash(&plan).unwrap(),
            "started_at":"2026-11-23T00:00:00+00:00",
            "status":"completed",
            "completed_at":"2026-11-23T00:00:01+00:00",
            "result":{
                "manifest":copy_manifest,
                "backup_root":copy_root,
                "next":"登记副本",
                "source_manifest":original,
            },
        });
        let check = |receipt: &Value, plan: &Value| {
            verify_receipt(receipt, plan, &original, &copy_root, &copy_manifest)
        };
        assert!(check(&receipt, &plan).is_ok());

        let mut wrong_side = plan.clone();
        wrong_side["target_side"] = json!("candidate");
        assert!(check(&receipt, &wrong_side).is_err());
        for (pointer, replacement) in [
            ("/command", json!("backup")),
            ("/status", json!("failed")),
            ("/completed_at", json!("2026-11-22T23:59:59+00:00")),
            ("/result/backup_root", json!(work.join("copy-b"))),
            ("/result/manifest", json!(copy_root.join("renamed.json"))),
            (
                "/result/source_manifest/path",
                json!(work.join("other/manifest.json")),
            ),
            ("/result/source_manifest/bytes", json!(18)),
            ("/result/source_manifest/sha256", json!("b".repeat(64))),
        ] {
            let mut invalid = receipt.clone();
            *invalid.pointer_mut(pointer).unwrap() = replacement;
            assert!(check(&invalid, &plan).is_err(), "{pointer}");
        }
        let mut legacy = receipt.clone();
        legacy["result"]
            .as_object_mut()
            .unwrap()
            .remove("source_manifest");
        assert!(check(&legacy, &plan).is_err());
        legacy = receipt;
        legacy["result"]["unknown"] = json!(true);
        assert!(check(&legacy, &plan).is_err());
    }

    #[test]
    fn copy_manifest_can_change_only_to_its_own_id() {
        let original = json!({
            "id":"original","scope_id":"source",
            "artifacts":[{"sha256":"a".repeat(64),"bytes":1}],
        });
        let mut copy = original.clone();
        assert!(verify_manifest(&original, &copy, "original").is_err());
        assert!(verify_manifest(&original, &copy, "copy-a").is_err());
        copy["id"] = json!("copy-a");
        assert!(verify_manifest(&original, &copy, "copy-a").is_ok());
        copy["artifacts"][0]["bytes"] = json!(2);
        assert!(verify_manifest(&original, &copy, "copy-a").is_err());
    }
}
