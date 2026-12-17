use super::*;
use crate::recovery::clone::native::digest;
use std::{fs, rc::Rc};

const LARGE: usize = 1024 * 1024;

#[test]
fn arm_digest_scope_reopens_bytes_for_both_terminal_paths() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?.join("body.bin");
    fs::write(&path, vec![7; LARGE])?;
    let original = digest::file(&path)?;
    let owner = Rc::new(());
    let window = Window::direct()?;
    with_arm_digests(&owner, || {
        assert_eq!(digest::file(&path)?, original);
        assert_eq!(restore_digest(&path)?, Some(original.clone()));
        assert!(!tracks_completed_candidate()?);
        Ok(())
    })?;
    assert_eq!(window.recorded_files(), BTreeSet::from([path.clone()]));
    assert!(fs::write(&path, b"changed").is_err());
    // 独占字节锁不会改变文件身份或内容。命中的摘要可用，真正读取正文必须失败。
    let bytes = fs::File::open(&path)?;
    bytes.try_lock()?;
    with_arm_digests(&owner, || {
        assert_eq!(digest::file(&path)?, original);
        Ok(())
    })?;
    assert!(digest::file(&path).is_err());
    assert!(window.finish(Ok(())).is_err());
    let failure = Window::finish_checked::<()>(Err("原故障".into()), Err("前序故障".into()))
        .unwrap_err()
        .to_string();
    assert!(failure.starts_with("原故障"), "{failure}");
    assert!(failure.contains("前序故障"), "{failure}");
    assert_eq!(
        failure.matches("输入集合后验同时失败").count(),
        2,
        "{failure}"
    );
    bytes.unlock()?;
    assert!(with_arm_digests(&owner, || restore_digest(&path))?.is_none());
    window.finish(Ok(()))?;
    assert_eq!(window.recorded_files(), BTreeSet::from([path.clone()]));
    drop(window);
    drop(bytes);
    fs::write(&path, vec![8; LARGE])?;
    let next = Window::direct()?;
    with_arm_digests(&owner, || {
        assert_ne!(digest::file(&path)?, original);
        Ok(())
    })?;
    next.finish(Ok(()))
}

#[test]
fn arm_digest_scope_restores_switch_on_error_and_rejects_cross_lock_reuse() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?.join("large.bin");
    fs::write(&path, vec![9; LARGE])?;
    let first = Rc::new(());
    assert!(with_arm_digests(&first, || restore_digest(&path))?.is_none());
    {
        let ordinary = Window::begin()?;
        assert!(with_arm_digests(&first, || restore_digest(&path))?.is_none());
        assert!(ordinary.recorded_files().is_empty());
        ordinary.finish(Ok(()))?;
    }
    let direct = Window::direct()?;
    let failed = with_arm_digests::<()>(&first, || {
        assert!(restore_digest(&path)?.is_some());
        Err("原导出失败".into())
    });
    assert_eq!(failed.unwrap_err().to_string(), "原导出失败");
    assert!(restore_digest(&path)?.is_none());
    assert!(with_arm_digests(&Rc::new(()), || restore_digest(&path))?.is_none());
    assert!(with_arm_digests(&first, || restore_digest(&path))?.is_none());
    direct.finish(Ok(()))
}

#[test]
fn arm_digest_scope_preserves_first_read_and_existing_protection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let early = root.join("early.bin");
    let small = root.join("small.bin");
    let late = root.join("late.bin");
    fs::write(&early, vec![1; LARGE])?;
    fs::write(&small, b"small")?;
    fs::write(&late, vec![2; LARGE])?;
    let owner = Rc::new(());
    let direct = Window::direct()?;
    file(&early)?;
    with_arm_digests(&owner, || {
        assert!(restore_digest(&early)?.is_none());
        assert!(restore_digest(&small)?.is_none());
        Ok(())
    })?;
    assert!(restore_digest(&late)?.is_none());
    assert!(!direct.recorded_files().contains(&late));
    direct.finish(Ok(()))?;
    drop(direct);
    let existing = Window::direct()?;
    enable_restore_digests()?;
    let failed = with_arm_digests::<()>(&owner, || Err("保留原开关".into()));
    assert!(failed.is_err());
    assert!(restore_digest(&late)?.is_some());
    existing.finish(Ok(()))
}
