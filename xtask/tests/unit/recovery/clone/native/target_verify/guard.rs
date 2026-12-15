use super::{Inputs, digest, digest::held::HeldDigests, fs};
use crate::Result;

#[test]
fn held_file_binds_exact_path_blocks_changes_and_rechecks_digest() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("input");
    let replacement = root.path().join("replacement");
    fs::write(&file, b"first")?;
    fs::write(&replacement, b"other")?;
    let expected = digest::file(&file)?;
    let mut held = Inputs::hold_file(&file)?;
    assert_eq!(held.lookup(&file)?, Some(expected));
    assert!(held.lookup(&root.path().join("INPUT"))?.is_none());
    assert!(held.lookup(&replacement)?.is_none());
    assert!(fs::write(&file, b"other").is_err());
    assert!(fs::rename(&replacement, &file).is_err());
    held.check()?;
    held.entries[0].sha256 = Some(digest::file(&replacement)?.sha256);
    assert!(held.check().is_err());
    drop(held);
    fs::rename(&replacement, &file)?;
    Ok(())
}

#[test]
fn held_file_rejects_link_count_drift_on_lookup_and_final_check() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("input");
    fs::write(&file, b"input")?;
    let mut held = Inputs::hold_file(&file)?;
    if fs::hard_link(&file, root.path().join("alias")).is_err() {
        // 部分卷在持有句柄期间禁止新增硬链接，模拟原链接数与现场不符。
        held.entries[0].identity.links += 1;
    }
    assert!(held.lookup(&file).is_err());
    assert!(held.check().is_err());
    Ok(())
}
