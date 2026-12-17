use std::fs;

use super::{history::verify_fixture_generation, *};

fn workspace() -> Result<(tempfile::TempDir, PathBuf)> {
    let local = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&local)?;
    let directory = tempfile::tempdir_in(local)?;
    let root = request_configuration::canonical_path(directory.path())?;
    Ok((directory, root))
}

#[test]
fn copy_target_temporary_requires_the_registered_existing_local_directory() -> Result<()> {
    let (_directory, root) = workspace()?;
    let local = root.join(".local-tests");
    let first = local.join("first");
    let other = local.join("other");
    fs::create_dir_all(&first)?;
    fs::create_dir(&other)?;
    let mut environment = BTreeMap::from([
        ("APP_ENV".into(), "test".into()),
        ("TEMP".into(), first.to_string_lossy().into_owned()),
        ("TMP".into(), first.to_string_lossy().into_owned()),
    ]);
    let (selected, identity) = temporary(&root, &environment)?;
    assert_eq!(selected, first);
    assert_eq!(common::directory_identity(&root, &identity)?, selected);

    environment.insert("TMP".into(), other.to_string_lossy().into_owned());
    assert!(temporary(&root, &environment).is_err());
    let missing = local.join("missing");
    environment.insert("TEMP".into(), missing.to_string_lossy().into_owned());
    environment.insert("TMP".into(), missing.to_string_lossy().into_owned());
    assert!(temporary(&root, &environment).is_err());
    assert!(!missing.exists());
    Ok(())
}

#[test]
fn copy_target_objects_bind_original_test_toml_and_only_return_public_facts() -> Result<()> {
    let (_directory, root) = workspace()?;
    let config = root.join("config");
    fs::create_dir(&config)?;
    let file = config.join("app.test.toml");
    fs::write(
        &file,
        "[object_storage]\nendpoint='http://127.0.0.1:19010'\nregion='local'\naccess_key='private-access'\nsecret_key='private-secret'\n",
    )?;
    let environment = BTreeMap::from([("APP_ENV".into(), "test".into())]);
    let (directory, files) = request_configuration::configuration_files(&root, &environment, None)?;
    let mut request = json!({
        "config_dir":config,
        "configuration_sha256":request_configuration::configuration_identity(&directory,&files)?,
        "target":{"s3":{"endpoint":"http://127.0.0.1:19010","region":"local"}},
    });
    let inspect = |request: &Value| {
        object_binding(
            &StorageInputs {
                backend: &root,
                request,
                environment: &environment,
                observation_dir: &root,
            },
            &root,
        )
    };
    let (binding, endpoint, region) = inspect(&request)?;
    assert_eq!(endpoint, "http://127.0.0.1:19010");
    assert_eq!(region, "local");
    assert!(!binding.to_string().contains("private-"));
    request["target"]["s3"]["region"] = json!("other");
    assert!(inspect(&request).is_err());
    request["target"]["s3"]["region"] = json!("local");
    fs::write(&file, "[object_storage]\nregion='local'\n")?;
    assert!(inspect(&request).is_err());
    Ok(())
}

#[test]
fn reference_uses_the_existing_observation_directory_without_a_copy_directory() -> Result<()> {
    let (_directory, root) = workspace()?;
    let local = root.join(".local-tests");
    let observation = local.join("reference-observation");
    let copy = local.join("unused-copy");
    fs::create_dir_all(&observation)?;
    let manifest = json!({"copy_stage":"seed_to_arm","copy_directory":copy});
    let (selected, identity) = reference_observation(&root, &manifest, &observation)?;
    assert_eq!(selected, observation);
    assert_eq!(common::directory_identity(&root, &identity)?, observation);
    assert!(!copy.exists());

    let missing = local.join("missing-reference-observation");
    assert!(reference_observation(&root, &manifest, &missing).is_err());
    assert!(!missing.exists());
    assert!(
        reference_observation(&root, &json!({"copy_stage":"source_to_seed"}), &observation)
            .is_err()
    );
    Ok(())
}

#[test]
fn copy_missing_temp_rejects_before_native_observation() -> Result<()> {
    let fixture = crate::target_verify_fixture::Fixture::for_status();
    let mut manifest = document::read(&fixture.run.join("manifest.json"))?;
    let environment = fixture.local.join("only-tmp.json");
    fs::write(
        &environment,
        serde_json::to_vec(&json!({
            "environment":{"APP_ENV":"test","TMP":fixture.local}
        }))?,
    )?;
    manifest["target_environment"] = common::binding(&environment)?;
    let observation = fixture.local.join("observation");
    fs::create_dir(&observation)?;
    let error = Target::<Scope>::bind(
        &fixture.backend,
        &manifest,
        &fixture.run,
        &observation,
        None,
        || panic!("缺少 TEMP 时不能打开原生观察范围"),
    )
    .err()
    .expect("只有 TMP 不得进入复制");
    assert_eq!(error.to_string(), "目标必须登记 TEMP 和 TMP");
    assert_eq!(fs::read_dir(observation)?.count(), 0);
    Ok(())
}

#[test]
fn independent_target_uses_original_history_and_the_locked_storage_state() -> Result<()> {
    let fixture = crate::target_verify_fixture::Fixture::for_status();
    let root = &fixture.backend;
    let registration = fixture.local.join("registration.json");
    let registered = document::read(&registration)?;
    let original = &registered["storage_run"];
    let current = fixture.local.join("independent-reference");
    fs::create_dir(&current)?;
    let (observed, identity) = reference_directory(root, &current)?;
    assert_eq!(observed, current);
    assert_eq!(common::directory_identity(root, &identity)?, current);
    let binding = IndependentTargetBinding {
        initialized: common::binding(&fixture.target.join("initialized.json"))?,
        registration: common::binding(&registration)?,
        initialized_files: common::binding(&fixture.local.join("initialized-files.json"))?,
        environment: registered["environment"].clone(),
        generation: json!({"path":original["path"],"manifest":original["manifest"],
            "storage":null,"cache":null}),
        state: original["state"].clone(),
    };
    let mut binding = TargetBinding::Independent(Box::new(binding), None);
    let copy = TargetBinding::Copy(document::read(&fixture.run.join("manifest.json"))?);
    let history = History::read(root, &binding, None)?;
    assert_eq!(
        history.initialized,
        History::read(root, &copy, None)?.initialized
    );
    assert!(binding.successor().is_none());
    assert!(copy.successor().is_none());
    let TargetBinding::Independent(bound, _) = &mut binding else {
        unreachable!();
    };
    let storage = Storage::acquire_independent_target(
        root,
        &current,
        &bound.registration,
        &bound.generation,
    )?;
    assert_eq!(
        bound.locked_storage(root, &storage.directory)?,
        storage.directory
    );
    assert!(
        super::super::super::target_verify::published::IndependentSuccessor::open(
            root,
            &bound.registration,
            &storage
        )?
        .is_none()
    );
    let mut other = registered.clone();
    let next_file = current.join("request.json");
    document::write_new(
        &next_file,
        &json!({"target":{"scope_id":"fixture-candidate-v1p14r4next"}}),
    )?;
    other["request"] = common::binding(&next_file)?;
    let replacement = current.join("registration.json");
    document::write_new(&replacement, &other)?;
    assert!(
        super::super::super::target_verify::published::IndependentSuccessor::open(
            root,
            &common::binding(&replacement)?,
            &storage
        )
        .is_err()
    );
    storage.check()?;
    assert!(bound.locked_storage(root, &current).is_err());
    let original_generation = bound.generation.clone();
    bound.generation["manifest"] = bound.registration.clone();
    assert!(bound.locked_storage(root, &storage.directory).is_err());
    bound.generation = original_generation;
    let original_state = common::binding(&storage.directory.join("state.json"))?;
    let substitute = current.join("state.json");
    fs::copy(storage.directory.join("state.json"), &substitute)?;
    bound.state = common::binding(&substitute)?;
    assert!(bound.locked_storage(root, &storage.directory).is_err());
    bound.state = original_state.clone();
    bound.state["sha256"] = json!("c".repeat(64));
    assert!(bound.locked_storage(root, &storage.directory).is_err());
    storage.finish(Ok(()))?;
    assert_eq!(
        common::binding(path(&original_state["path"], "原账本")?)?,
        original_state
    );
    bound.initialized_files = bound.registration.clone();
    assert!(History::read(root, &binding, None).is_err());
    Ok(())
}

#[test]
fn independent_fixture_requires_both_projected_services_from_the_same_arm_generation() -> Result<()>
{
    let initial = json!({"kind":"initial"});
    verify_fixture_generation(&initial, None, None)?;
    let restart = json!({"kind":"restart","attempt":4});
    let storage = json!({"generation":restart,"storage":{"identity":{"pid":1}}});
    let cache = json!({"generation":restart,"redis":{"pid":2}});
    let other_cache = json!({"generation":{"kind":"restart","attempt":5},"redis":{"pid":2}});
    verify_fixture_generation(&restart, Some(&storage), Some(&cache))?;
    assert!(verify_fixture_generation(&restart, Some(&storage), Some(&other_cache)).is_err());
    assert!(verify_fixture_generation(&restart, Some(&storage), None).is_err());
    assert!(verify_fixture_generation(&initial, Some(&storage), Some(&cache)).is_err());
    Ok(())
}

#[test]
fn reference_fence_checks_the_borrowed_authority_even_when_the_read_fails() {
    use std::cell::Cell;

    let checks = Cell::new(0);
    let result: Result<()> = reference_fence(
        || {
            let count = checks.get();
            checks.set(count + 1);
            if count == 0 {
                Ok(())
            } else {
                Err("目标存储账本变化".into())
            }
        },
        || Err("原观察失败".into()),
    );
    assert_eq!(checks.get(), 2);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("原观察失败"));
    assert!(error.contains("目标存储账本变化"));
}

#[test]
fn independent_candidate_requires_exact_successor_and_original_redis() -> Result<()> {
    use history::verify_candidate_generation;

    let initial = json!({"kind":"initial"});
    let expected = Selected {
        value: json!({"rustfs":{"identity":{"pid":42}},"redis":{"pid":43,"run_id":"original"}}),
        runtime: Some(json!({"storage":{"identity":{"pid":42}},"generation":{"sha256":"bound"}})),
    };
    verify_candidate_generation(&initial, &expected, None, &expected, None)?;
    let restart = json!({"kind":"restart"});
    assert!(verify_candidate_generation(&restart, &expected, None, &expected, None).is_err());
    assert!(
        verify_candidate_generation(&initial, &expected, None, &expected, Some(&Value::Null))
            .is_err()
    );
    let mut changed = expected.clone();
    changed.value["rustfs"]["identity"]["pid"] = json!(41);
    assert!(verify_candidate_generation(&initial, &expected, None, &changed, None).is_err());
    let mut changed = expected.clone();
    changed.value["redis"]["run_id"] = json!("replacement");
    assert!(verify_candidate_generation(&initial, &expected, None, &changed, None).is_err());
    let mut changed = expected.clone();
    changed.runtime =
        Some(json!({"storage":{"identity":{"pid":42}},"generation":{"sha256":"other"}}));
    assert!(verify_candidate_generation(&initial, &expected, None, &changed, None).is_err());
    changed.runtime = None;
    assert!(verify_candidate_generation(&initial, &expected, None, &changed, None).is_err());
    Ok(())
}

#[test]
fn independent_candidate_requires_the_complete_registered_redis_successor() -> Result<()> {
    use history::verify_candidate_generation;

    let initial = json!({"kind":"initial"});
    let cache = json!({
        "redis":{"pid":44,"run_id":"successor"},
        "request":{"sha256":"request"},"runtime":{"sha256":"runtime"},
        "restart_result":{"sha256":"result"}
    });
    let expected = Selected {
        value: json!({"rustfs":{"identity":{"pid":42}},"redis":cache["redis"]}),
        runtime: Some(json!({"storage":{"identity":{"pid":42}}})),
    };
    let check = |selected: &Selected, actual: Option<&Value>| {
        verify_candidate_generation(&initial, &expected, Some(&cache), selected, actual)
    };
    check(&expected, Some(&cache))?;
    assert!(check(&expected, None).is_err());
    for field in ["request", "runtime", "restart_result"] {
        let mut swapped = cache.clone();
        swapped[field]["sha256"] = json!("foreign");
        assert!(check(&expected, Some(&swapped)).is_err());
    }
    let mut original = expected.clone();
    original.value["redis"]["run_id"] = json!("original");
    assert!(check(&original, Some(&cache)).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn fifth_target_compares_before_admission_and_after_the_last_checkpoint() -> Result<()> {
    use std::cell::RefCell;
    let calls = RefCell::new(Vec::new());
    let full = || {
        calls.borrow_mut().push("full");
        Ok(5)
    };
    let held = || {
        calls.borrow_mut().push("held");
        Ok(5)
    };
    measurement::compared(full, held, |checkpoint| {
        calls.borrow_mut().push("admitted");
        checkpoint()?;
        checkpoint()
    })?;
    assert_eq!(
        calls.into_inner(),
        ["full", "held", "admitted", "held", "held", "full"]
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn fifth_target_rejects_mismatched_entry_drift_and_terminal_failure() {
    use std::cell::Cell;
    for fail_at in [1, 2, 3] {
        let tick = Cell::new(0);
        let sample = || {
            let index = tick.get();
            tick.set(index + 1);
            Ok(if index == fail_at { 6 } else { 5 })
        };
        let admitted = Cell::new(false);
        let result = measurement::compared(sample, sample, |check| {
            admitted.set(true);
            check()
        });
        assert!(result.is_err());
        assert_eq!(admitted.get(), fail_at != 1);
        assert_eq!(tick.get(), if fail_at == 1 { 3 } else { 4 });
    }
    let calls = Cell::new(0);
    let full = || {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            Ok(5)
        } else {
            Err("end-failed".into())
        }
    };
    let error = measurement::compared(full, || Ok(5), |_| Err::<(), _>("body-failed".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("body-failed") && error.contains("end-failed"));
    assert_eq!(calls.get(), 2);
}

#[cfg(windows)]
#[test]
fn fifth_target_rechecks_real_tree_members_and_cannot_borrow_another_directory() -> Result<()> {
    use crate::recovery::clone::native::target_verify::published::{self, held_tree::HeldTree};
    let fixture = crate::published_target_fixture::complete();
    let path = fixture.target.join("initialized.json");
    let tree = HeldTree::open(&fixture.backend, &fixture.target)?;
    assert!(!tree.measurement_prepare(&fixture.target, &fixture.backend)?);
    assert!(
        tree.measurement_prepare(&fixture.backend, &fixture.backend)
            .is_err()
    );
    let full = || published::unlocked_history(&fixture.backend, &path);
    let held = || {
        published::observe_arm_history(&fixture.backend, &path, Some(&tree), |init, request| {
            Ok((init, request))
        })
    };
    let late = fixture.target.join("fifth-unexpected-member");
    let result = measurement::compared(full, held, |checkpoint| {
        checkpoint()?;
        fs::create_dir(&late)?;
        checkpoint()
    });
    assert!(late.is_dir());
    assert!(result.is_err());
    assert!(tree.check_end(&fixture.backend).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn fifth_target_never_replaces_a_lost_protection_with_another_full_read() {
    use std::cell::Cell;
    let full = Cell::new(0);
    let held = Cell::new(0);
    let error = measurement::compared(
        || {
            full.set(full.get() + 1);
            Ok(5)
        },
        || {
            held.set(held.get() + 1);
            if held.get() == 1 {
                Ok(5)
            } else {
                Err("lost-protection".into())
            }
        },
        |checkpoint| checkpoint(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("lost-protection"));
    assert_eq!((full.get(), held.get()), (2, 2));
}
