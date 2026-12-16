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

#[test]
fn held_prepare_single_group_rechecks_external_inputs_and_full_close() -> Result<()> {
    use crate::recovery::clone::native::{
        json as document,
        resources::common,
        target_verify::{
            fresh::selection::Selected, prepare_observations, resume_baseline::single_group,
        },
    };
    use serde_json::json;

    let fixture = crate::target_verify_fixture::Fixture::for_registration();
    let backend = &fixture.backend;
    let target = &fixture.target;
    let selected = Selected {
        value: fixture.request["storage"].clone(),
        runtime: None,
    };
    let mut names =
        std::collections::BTreeSet::from(["request.json".to_owned(), "prepare.json".to_owned()]);
    for slot in prepare_observations::slots(backend, &fixture.request, &selected)? {
        let mut value = slot.expected;
        let mut suffix = "json";
        if value.get("operation").is_some() {
            suffix = "command.json";
            let response = if value["operation"] == "list-objects-v2" {
                json!({"IsTruncated":false,"Contents":[]})
            } else {
                json!({})
            };
            value.as_object_mut().unwrap().extend(json!({"transport":"rust-s3-sigv4","returncode":0,"error_type":null,
                "response":response,"key":null,"destination":null,"remote_writes":0,"continuation":null}).as_object().unwrap().clone());
        } else if value.get("command").is_some() {
            suffix = "command.json";
            value["returncode"] = json!(0);
            value["error_type"] = Value::Null;
            value["stderr"] = json!("");
        }
        let name = format!("{}-{}.{suffix}", slot.name, uuid::Uuid::new_v4().simple());
        document::write_new(&target.join(&name), &value)?;
        assert!(names.insert(name));
    }
    let manifest = fixture.local.join("prepared-files.json");
    let mut prepared = document::read(&manifest)?;
    let mut files = tree::snapshot(backend, target, false)?;
    files
        .as_array_mut()
        .unwrap()
        .retain(|entry| names.contains(entry["path"].as_str().unwrap()));
    assert_eq!(files.as_array().unwrap().len(), names.len());
    prepared["files"] = files;
    crate::published_target_fixture::write(&manifest, &prepared);
    crate::published_target_fixture::refresh(&fixture);
    let mut held = HeldTree::open(backend, target)?;
    held.prepare = Some(single_group::fixture_history(&fixture)?);
    let verify = || {
        super::super::tree::initialized_snapshot(
            backend,
            target,
            None,
            held.history_source(),
            Some(&held),
        )
    };
    let initial = verify()?;
    assert!(matches!(held.group.get(), Some(Some(_))));
    assert!(initial == verify()?);
    held.check_end(backend)?;
    let launch = fixture.local.join("storage/launch.json");
    let original = fs::read(&launch)?;
    fs::write(&launch, b"{}")?;
    assert!(verify().is_err());
    assert!(held.check_end(backend).is_err());
    fs::write(&launch, original)?;
    assert!(initial == verify()?);
    let binding = common::binding(&manifest)?;
    prepared["files"].as_array_mut().unwrap().pop();
    crate::published_target_fixture::write(&manifest, &prepared);
    assert_ne!(binding, common::binding(&manifest)?);
    assert!(verify().is_err());
    assert!(held.check_end(backend).is_err());
    Ok(())
}
