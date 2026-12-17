use super::{ReadGuard, Result, bind, document, read, with_set};
use crate::recovery::runtime::dataset_authority::reads::{Window, enable_restore_digests};
use serde_json::json;
use std::fs;

#[test]
fn candidate_manifest_completed_window_preserves_full_reads_and_directory_failures() -> Result<()> {
    let root = fixture()?;
    let local = root.path().join(".local-tests");
    let file = local.join("sources.json");
    let original = document::read(&file, root.path(), "原始候选来源")?;
    let descriptor = document::binding(&original);
    {
        let window = Window::begin()?;
        super::super::directory(&local)?;
        super::bind_completed(&original, &descriptor)?;
        assert!(read(&file)?.is_none());
        let checked = document::read(&file, root.path(), "窗口来源")?;
        let mut changed = descriptor.clone();
        changed["sha256"] = json!("0".repeat(64));
        assert!(super::bind_completed(&checked, &changed).is_err());
        assert!(read(&file)?.is_none());
        super::bind_completed(&checked, &descriptor)?;
        let held = read(&file)?.ok_or("已验来源未被保护")?;
        assert_eq!(held.raw, original.raw);
        assert_eq!(held.value, original.value);
        assert!(fs::write(&file, b"{}").is_err());
        window.finish(Ok(()))?;
        assert!(read(&file)?.is_none());
        super::bind_completed(&checked, &descriptor)?;
        assert!(read(&file)?.is_some());
        fs::write(local.join("unexpected"), b"drift")?;
        let error = window
            .finish::<()>(Err("原业务失败".into()))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("原业务失败") && error.contains("目录成员漂移"),
            "{error}"
        );
        assert!(read(&file)?.is_none());
    }
    fs::write(&file, b"{}")?;
    let window = Window::begin()?;
    assert!(read(&file)?.is_none());
    let current = document::read(&file, root.path(), "更新后来源")?;
    assert_eq!(current.value, json!({}));
    super::bind_completed(&current, &document::binding(&current))?;
    assert!(read(&file)?.is_none());
    window.finish(Ok(()))
}

#[test]
fn candidate_manifest_completed_mode_does_not_extend_direct_or_unbound_windows() -> Result<()> {
    let root = fixture()?;
    let path = root.path().join(".local-tests/sources.json");
    for window in [Window::begin, Window::direct] {
        let window = window()?;
        let source = document::read(&path, root.path(), "来源")?;
        bind(&source, &document::binding(&source))?;
        assert!(read(&path)?.is_none());
        window.finish(Ok(()))?;
    }
    let window = Window::direct()?;
    let source = document::read(&path, root.path(), "来源")?;
    enable_restore_digests()?;
    super::bind_completed(&source, &document::binding(&source))?;
    assert!(read(&path)?.is_none());
    window.finish(Ok(()))
}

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
fn failed_rebind_rechecks_held_files_after_the_owner_cleared_the_manifest() -> Result<()> {
    let root = fixture()?;
    let path = root.path().join(".local-tests").join("sources.json");
    let window = Window::begin()?;
    enable_restore_digests()?;
    let source = document::read(&path, root.path(), "来源")?;
    super::bind_completed(&source, &document::binding(&source))?;
    assert!(read(&path)?.is_some());
    window.finish(Ok(()))?;
    assert!(read(&path)?.is_none());
    // 后验尚未重新绑定候选，先遇到来源漂移。模拟仍持有的文件身份也已不符。
    with_set(|set| {
        let Some(ReadGuard::Held { identity, .. }) = set.files.get_mut(&path) else {
            return Err("原候选文件未继续持有".into());
        };
        identity.1 ^= 1;
        Ok(())
    })?;
    let error = Window::finish_checked::<()>(Err("原观察失败".into()), Err("来源漂移".into()))
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("原观察失败"), "{error}");
    assert!(
        error.contains("来源漂移") && error.contains("文件身份发生变化"),
        "{error}"
    );
    assert!(read(&path)?.is_none());
    drop(window);
    fs::write(&path, b"{}")?;
    Ok(())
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
