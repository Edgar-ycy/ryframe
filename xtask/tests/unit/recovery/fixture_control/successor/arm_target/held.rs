use super::*;
use serde_json::json;

#[test]
fn successor_claim_requires_the_original_review_scope_and_complete_shared_export() {
    let result = json!({"path":"service/resumed/results/0001.json","sha256":"result"});
    let export = json!({"result":result,"source_generation":{"sha256":"stop"}});
    let target =
        json!({"review":{"sha256":"review"},"target":{"scope_id":"fixture-candidate-v1p14r4next"}});
    let relation =
        json!({"review":target["review"],"target":target["target"],"source_export":export});
    assert!(matches_relation(&target, &relation, &result, Some(&export)));
    assert!(matches_relation(&target, &relation, &result, None));
    for field in [
        "/review/sha256",
        "/target/scope_id",
        "/source_export/result/path",
        "/source_export/result/sha256",
    ] {
        let mut changed = relation.clone();
        *changed.pointer_mut(field).unwrap() = json!("other");
        assert!(!matches_relation(&target, &changed, &result, None));
    }
    let mut other = export.clone();
    other["source_generation"]["sha256"] = json!("other");
    assert!(!matches_relation(&target, &relation, &result, Some(&other)));
    let mut previous = target;
    previous["target"]["scope_id"] = json!("fixture-candidate-v1p14r4");
    assert!(!is_r4next(&previous));
}

#[test]
fn successor_scope_cannot_authorize_an_unsigned_request_before_locking() -> Result<()> {
    let backend = crate::workspace::root_dir();
    let local = backend.join(".local-tests");
    fs::create_dir_all(&local)?;
    let root = tempfile::tempdir_in(local)?;
    let path = root.path().join("request.json");
    let value = json!({"format_version":2,"kind":"devex-clone-fresh-target-successor",
        "side":"candidate","target":{"scope_id":"fixture-candidate-v1p14r4next"}});
    fs::write(&path, serde_json::to_vec(&value)?)?;
    let expected = TargetRequest {
        document: input::read(&path, &backend, "测试请求")?,
        execution: root.path().to_owned(),
        selected: Value::Null,
        execution_binding: Value::Null,
    };
    let error = claim_kind(&backend, &expected, root.path(), &json!({})).unwrap_err();
    assert!(error.to_string().contains("已签收的 r4next 原请求"));
    assert!(!root.path().join("run.lock").try_exists()?);
    Ok(())
}

#[test]
fn only_direct_published_candidates_without_bridges_use_the_held_build() -> Result<()> {
    let target = json!({
        "side":"candidate","candidate_relationship":{"sha256":"relationship"},
        "execution_backend":{"path":r"D:\published","execution_source":{"sha256":"source"}}
    });
    let candidate = Kind::CandidateRecovery;
    assert_eq!(
        execution_root(&target, &[], candidate)?,
        Path::new(r"D:\published")
    );
    assert!(execution_root(&target, &[json!({"path":"bridge"})], candidate).is_err());
    assert!(execution_root(&target, &[], Kind::Comparison).is_err());
    assert!(execution_root(&target, &[], Kind::B1RuntimeMeasurement).is_err());
    for pointer in [
        "/side",
        "/candidate_relationship",
        "/execution_backend/execution_source",
    ] {
        let mut changed = target.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(execution_root(&changed, &[], candidate).is_err());
    }
    outer_boundary()?;
    let window = reads::Window::direct()?;
    assert!(outer_boundary().is_err());
    window.finish(Ok(()))
}

#[test]
fn only_reviewed_measurement_uses_the_published_candidate_without_relationship() -> Result<()> {
    let target = json!({
        "side":"candidate",
        "execution_backend":{"path":r"D:\published","execution_source":{"sha256":"source"}}
    });
    let measurement = Kind::B1RuntimeMeasurement;
    assert_eq!(
        execution_root(&target, &[], measurement)?,
        Path::new(r"D:\published")
    );
    assert!(execution_root(&target, &[], Kind::Comparison).is_err());
    assert!(execution_root(&target, &[], Kind::CandidateRecovery).is_err());
    assert!(execution_root(&target, &[json!({"path":"bridge"})], measurement).is_err());
    let mut null_relationship = target.clone();
    null_relationship["candidate_relationship"] = Value::Null;
    assert!(execution_root(&null_relationship, &[], measurement).is_err());
    for pointer in ["/side", "/execution_backend/execution_source"] {
        let mut changed = target.clone();
        *changed.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(execution_root(&changed, &[], measurement).is_err());
    }
    Ok(())
}

#[test]
fn published_measurement_rechecks_review_request_and_original_arm_selection() -> Result<()> {
    use crate::recovery::inputs::target::published_tests::published_measurement;

    let (_fixture, mut target) = published_measurement();
    let backend = target.execution.clone();
    let review = request_review::read(&backend, &target.document.value["review"])?;
    let kind = Kind::read(&review)?;
    assert_eq!(kind, Kind::B1RuntimeMeasurement);
    assert_eq!(execution_root(&target.document.value, &[], kind)?, backend);
    let original = verified_request(&backend, &target, kind)?;
    assert!(verified_request(&backend, &target, Kind::Comparison).is_err());
    let Err(error) = verified_request(&backend, &target, Kind::CandidateRecovery) else {
        panic!("功能候选缺少原关系不得通过");
    };
    assert!(error.to_string().contains("正式候选关系模式"));
    target.selected["scope_id"] = json!("changed");
    assert!(verified_request(&backend, &target, kind).is_err());
    let path = &original.document.path;
    let mut bytes = original.document.raw.clone();
    bytes.push(b'\n');
    fs::write(path, bytes)?;
    assert!(verified_request(&backend, &original, kind).is_err());
    fs::write(path, &original.document.raw)?;
    let review = Path::new(original.document.value["review"]["path"].as_str().unwrap());
    let mut bytes = fs::read(review)?;
    bytes.push(b'\n');
    fs::write(review, bytes)?;
    assert!(verified_request(&backend, &original, kind).is_err());
    Ok(())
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
