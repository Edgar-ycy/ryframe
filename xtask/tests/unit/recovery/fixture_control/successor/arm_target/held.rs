use super::*;
use serde_json::json;

#[test]
fn only_direct_published_candidates_without_bridges_use_the_held_build() -> Result<()> {
    let target = json!({
        "side":"candidate","candidate_relationship":{"sha256":"relationship"},
        "execution_backend":{"path":r"D:\published","execution_source":{"sha256":"source"}}
    });
    assert_eq!(execution_root(&target, &[])?, Path::new(r"D:\published"));
    assert!(execution_root(&target, &[json!({"path":"bridge"})]).is_err());
    for pointer in [
        "/side",
        "/candidate_relationship",
        "/execution_backend/execution_source",
    ] {
        let mut changed = target.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(execution_root(&changed, &[]).is_err());
    }
    outer_boundary()?;
    let window = reads::Window::direct()?;
    assert!(outer_boundary().is_err());
    window.finish(Ok(()))
}

#[test]
fn held_build_rejects_new_members_failure_receipts_and_swapped_artifacts() -> Result<()> {
    let temp = tempfile::tempdir_in(crate::workspace::root_dir())?;
    let root = temp.path();
    let build = root.join("build.json");
    let mut receipt = json!({"artifacts":{}});
    for role in ["reset", "migrate", "tenant-data"] {
        let executable = root.join(format!("{role}.exe"));
        fs::write(&executable, role)?;
        receipt["artifacts"][role] = json!({"executable":executable});
        for suffix in ["jsonl", "log"] {
            fs::write(root.join(format!("{role}.cargo.{suffix}")), role)?;
        }
    }
    document::write_new(&build, &receipt)?;
    let held = BuildDirectory::open(&build, &receipt)?;
    held.check()?;
    for path in &held.members {
        assert!(fs::write(path, "changed").is_err());
    }
    for name in ["failed.json", "extra.json"] {
        let path = root.join(name);
        fs::write(&path, "extra")?;
        assert!(held.check().is_err());
        fs::remove_file(path)?;
    }
    held.check()?;
    drop(held);
    receipt["artifacts"]["migrate"]["executable"] =
        receipt["artifacts"]["reset"]["executable"].clone();
    assert!(BuildDirectory::open(&build, &receipt).is_err());
    fs::create_dir(root.join("failed.json"))?;
    assert!(present(&root.join("failed.json")).is_err());
    Ok(())
}

#[test]
fn held_settings_bind_both_file_contents_and_a_missing_override() -> Result<()> {
    let temp = tempfile::tempdir_in(crate::workspace::root_dir())?;
    let root = temp.path();
    fs::create_dir(root.join("config"))?;
    fs::create_dir(root.join(".local-tests"))?;
    let public = root.join("config/tools.toml");
    let private = root.join(".local-tests/tools.toml");
    fs::write(&public, "[verification]\nbuild_jobs = 2\n")?;
    let settings = Settings::open(root)?;
    settings.check()?;
    assert!(fs::write(&public, "changed").is_err());
    fs::write(&private, "[verification]\nbuild_jobs = 2\n")?;
    assert!(settings.check().is_err());
    drop(settings);
    let both = Settings::open(root)?;
    assert!(fs::write(&private, "changed").is_err());
    both.check()
}
