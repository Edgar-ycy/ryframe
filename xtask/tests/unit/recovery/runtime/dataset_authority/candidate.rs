use super::{ReadGuard, Result, bind, document, read, with_set};
use crate::recovery::runtime::dataset_authority::reads::{Window, enable_restore_digests};
use serde_json::json;
use std::fs;

fn fixture() -> Result<tempfile::TempDir> {
    let directory = tempfile::tempdir()?;
    let raw = serde_json::to_vec(&json!({"candidate":"a".repeat(1024 * 1024)}))?;
    let local = directory.path().join(".local-tests");
    fs::create_dir(&local)?;
    fs::write(local.join("sources.json"), raw)?;
    Ok(directory)
}

#[test]
fn candidate_manifest_requires_one_bound_original_and_rebuilds_after_failure() -> Result<()> {
    let directory = fixture()?;
    let path = directory.path().join(".local-tests").join("sources.json");
    let other = path.with_file_name("other.json");
    fs::copy(&path, &other)?;
    {
        let window = Window::direct()?;
        let source = document::read(&path, directory.path(), "来源")?;
        let binding = document::binding(&source);
        bind(&source, &binding)?;
        assert!(read(&path)?.is_none());
        enable_restore_digests()?;
        let mut changed = binding.clone();
        changed["bytes"] = json!(1);
        assert!(bind(&source, &changed).is_err());
        assert!(read(&path)?.is_none());
        bind(&source, &binding)?;
        assert_eq!(read(&path)?.unwrap().raw, source.raw);
        source.assert_unchanged()?;
        let mut drift = document::read(&path, directory.path(), "来源")?;
        drift.value["candidate"] = json!("other");
        assert!(drift.assert_unchanged().is_err());
        drift.value = source.value;
        drift.raw.push(b' ');
        assert!(drift.assert_unchanged().is_err());
        let replacement = document::read(&other, directory.path(), "另一文件")?;
        assert!(read(&other)?.is_none());
        assert!(bind(&replacement, &document::binding(&replacement)).is_err());
        assert!(fs::rename(&other, &path).is_err());
        assert!(fs::write(&path, b"{}").is_err());
        assert!(window.finish::<()>(Err("业务失败".into())).is_err());
    }
    fs::write(&path, b"{}")?;
    let window = Window::direct()?;
    enable_restore_digests()?;
    assert!(read(&path)?.is_none());
    assert_eq!(
        document::read(&path, directory.path(), "来源")?.value,
        json!({})
    );
    window.finish(Ok(()))
}

#[test]
fn candidate_manifest_rejects_link_or_identity_drift_on_lookup_and_close() -> Result<()> {
    let directory = fixture()?;
    let path = directory.path().join(".local-tests").join("sources.json");
    let window = Window::direct()?;
    let source = document::read(&path, directory.path(), "来源")?;
    enable_restore_digests()?;
    bind(&source, &document::binding(&source))?;
    assert!(read(&path)?.is_some());
    if fs::hard_link(&path, directory.path().join("alias")).is_err() {
        // 部分卷禁止在保护期间增加硬链接，直接模拟完整文件身份不符。
        with_set(|set| {
            let Some(ReadGuard::Held { identity, .. }) = set.files.get_mut(&path) else {
                return Err("未持有候选原件".into());
            };
            identity.1 ^= 1;
            Ok(())
        })?;
    }
    assert!(source.assert_unchanged().is_err());
    assert!(read(&path).is_err());
    assert!(window.finish(Ok(())).is_err());
    Ok(())
}
