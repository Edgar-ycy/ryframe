use super::*;

#[test]
fn signed_first_generation_is_only_borrowed_while_the_same_inputs_are_held() -> Result<()> {
    let local = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&local)?;
    let temp = tempfile::tempdir_in(local)?;
    let root = temp.path();
    let run = root.join(".local-tests/service-run");
    let rustfs = run.join("rustfs");
    let redis = run.join("redis");
    for directory in [&rustfs, &redis] {
        fs::create_dir_all(directory)?;
    }
    let actor = rustfs.join("actor.json");
    fs::write(&actor, b"original")?;
    let paths = Origins::new(root, &run, &rustfs, &redis)?;
    let boot = json!({"boot_ticks":10});
    let (snapshot, fence) = history_reads::Fence::capture(|| {
        let mut directories = Vec::new();
        for directory in [&rustfs, &redis] {
            history_reads::entries(directory)?.collect::<std::io::Result<Vec<_>>>()?;
            directories.push(common::device_inode_for(
                directory,
                &fs::symlink_metadata(directory)?,
            )?);
        }
        let data = |index: usize, directory: &Path| {
            json!({
            "path":directory,"device":directories[index].0,"inode":directories[index].1})
        };
        Ok(Snapshot {
            requests: json!({"rustfs":{"data_directory":data(0,&rustfs)},"redis":{"directory":data(1,&redis)}}),
            tree: Value::Null,
            cache: Value::Null,
            evidence: json!({"directory_identities":directories,"host_boot":boot,
                "monitor_contract":{"actor":actor_binding::snapshot(&actor)?}}),
        })
    })?;
    let mut held = IncidentWindow(Arc::new(Bound {
        failed: AtomicBool::new(false),
        backend: root.to_owned(),
        rustfs: rustfs.clone(),
        redis: redis.clone(),
        modified: role_times(&rustfs, &redis)?,
        snapshot,
        fence,
    }));
    let original = held.0.modified;
    Arc::get_mut(&mut held.0).unwrap().modified[0] = std::time::UNIX_EPOCH;
    assert!(held.0.checkpoint().is_err());
    Arc::get_mut(&mut held.0).unwrap().modified = original;
    held.check()?;
    assert!(lookup(&paths, &boot)?.is_none());
    held.observe(|| {
        assert!(lookup(&paths, &boot)?.as_ref() == Some(&held.0.snapshot));
        assert!(lookup(&paths, &json!({"boot_ticks":11})).is_err());
        let other = Origins {
            backend: root,
            rustfs: redis.clone(),
            redis: rustfs.clone(),
        };
        assert!(lookup(&other, &boot).is_err());
        assert!(held.observe(|| Ok(())).is_err());
        assert!(fs::write(&actor, b"changed").is_err());
        Ok(())
    })?;
    assert!(lookup(&paths, &boot)?.is_none());
    let interrupted = held.observe(|| {
        held.0.failed.store(true, Ordering::Release);
        assert!(lookup(&paths, &boot).is_err());
        Ok(())
    });
    assert!(
        interrupted
            .unwrap_err()
            .to_string()
            .contains("观察期间失效")
    );
    // 只在夹具中恢复初始条件，单独检验现场失败和额外成员同时出现。
    Arc::get_mut(&mut held.0).unwrap().failed = AtomicBool::new(false);
    let failure = held
        .observe(|| {
            fs::write(redis.join("extra.json"), b"late")?;
            Err("live failure".into())
        })
        .unwrap_err()
        .to_string();
    assert!(failure.contains("live failure") && failure.contains("历史终检"));
    fs::remove_file(redis.join("extra.json"))?;
    assert!(held.observe(|| panic!("成员恢复后也不可再进入")).is_err());
    assert!(held.check().is_err());
    drop(held);
    fs::write(&actor, b"released")?;
    assert!(lookup(&paths, &boot)?.is_none());
    Ok(())
}
