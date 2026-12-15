use std::fs;

use super::*;

fn fixture() -> Result<(tempfile::TempDir, PathBuf, PathBuf)> {
    let backend = crate::workspace::root_dir();
    let parent = backend.join(".local-tests");
    fs::create_dir_all(&parent)?;
    let temporary = tempfile::tempdir_in(parent)?;
    let target = temporary.path().join("target");
    fs::create_dir_all(target.join("nested"))?;
    fs::write(target.join("initialized.json"), b"{}")?;
    fs::write(target.join("nested/input"), b"data")?;
    fs::write(target.join("copy-target.guard"), [0])?;
    Ok((temporary, backend, target))
}

#[test]
fn held_tree_requires_original_path_and_blocks_writes_until_final_scan() -> Result<()> {
    let (temporary, backend, target) = fixture()?;
    let before = tree::snapshot(&backend, &target, false)?;
    let input = target.join("nested/input");
    let replacement = temporary.path().join("replacement");
    fs::write(&replacement, b"data")?;
    let held = HeldTree::open(&backend, &target)?;
    assert_eq!(held.checkpoint(&target)?, &before);
    assert!(held.checkpoint(&target.join(".")).is_err());
    assert!(held.checkpoint(&target.with_file_name("TARGET")).is_err());
    assert!(fs::write(&input, b"fake").is_err());
    assert!(fs::write(target.join("copy-target.guard"), [1]).is_err());
    assert!(fs::rename(&replacement, &input).is_err());
    assert!(fs::rename(target.join("nested"), target.join("moved")).is_err());
    held.check_end(&backend)?;
    drop(held);
    fs::write(input, b"fake")?;
    Ok(())
}

#[test]
fn held_tree_rejects_new_members_locks_missing_receipts_and_hard_links() -> Result<()> {
    let (temporary, backend, target) = fixture()?;
    let held = HeldTree::open(&backend, &target)?;
    let extra = target.join("nested/extra");
    fs::write(&extra, b"new")?;
    assert!(held.checkpoint(&target).is_err());
    assert!(held.check_end(&backend).is_err());
    fs::remove_file(&extra)?;
    fs::create_dir(&extra)?;
    assert!(held.checkpoint(&target).is_err());
    fs::remove_dir(&extra)?;
    held.check_end(&backend)?;
    let lock = target.join("initialize.lock");
    fs::create_dir(&lock)?;
    assert!(held.checkpoint(&target).is_err());
    drop(held);
    assert!(HeldTree::open(&backend, &target).is_err());
    fs::remove_dir(lock)?;
    let alias = temporary.path().join("alias");
    fs::hard_link(target.join("nested/input"), &alias)?;
    assert!(HeldTree::open(&backend, &target).is_err());
    fs::remove_file(alias)?;
    fs::remove_file(target.join("initialized.json"))?;
    assert!(HeldTree::open(&backend, &target).is_err());
    Ok(())
}
