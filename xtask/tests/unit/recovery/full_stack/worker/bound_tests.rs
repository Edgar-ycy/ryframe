use super::*;

fn temporary() -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let local = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&local)?;
    let directory = tempfile::tempdir_in(local)?;
    let canonical = operation::canonical(directory.path())?;
    Ok((directory, canonical))
}

#[test]
fn no_role_pending_keeps_bound_reconciliation_read_only() -> Result<()> {
    let (_temporary, directory) = temporary()?;
    for role in [Role::Api, Role::Worker] {
        assert_eq!(
            reconcile_completed_bound(
                role,
                &directory,
                &directory,
                &Value::Null,
                &Value::Null,
                "start",
                None
            )?,
            None,
        );
        assert!(!pending(role, &directory)?);
    }
    assert!(
        reconcile_completed_bound(
            Role::Frontend,
            &directory,
            &directory,
            &Value::Null,
            &Value::Null,
            "start",
            None
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn worker_outer_observation_requires_exact_lock_members_and_raw_owner() -> Result<()> {
    let (_temporary, directory) = temporary()?;
    let lock = directory.join(Role::Worker.lock());
    fs::create_dir(&lock)?;
    let path = lock.join("owner.json");
    let identity = super::super::super::process::current()?;
    let owner = json!({"format_version":1,"kind":"devex-clone-runtime-lock","identity":identity,
        "runtime_directory":directory,"operation":"stop","token":"a".repeat(32)});
    operation::write_new(&path, &owner)?;
    let first = outer_lock(&directory, &owner)?;
    assert_eq!(outer_lock(&directory, &owner)?, first);
    assert!(require_no_pending(Role::Worker, &directory).is_err());
    assert!(require_no_pending(Role::Api, &directory).is_ok());
    let file = directory.join("environment.json");
    operation::write_new(&file, &json!({"environment":{"APP_ENV":"test"}}))?;
    let environment = common::binding(&file)?;
    let default = observe_bound(Role::Worker, &directory, &directory, &environment).unwrap_err();
    assert!(default.to_string().contains("角色尚有未完成控制证据"));

    fs::write(&path, serde_json::to_vec_pretty(&owner)?)?;
    assert_ne!(outer_lock(&directory, &owner)?, first);
    let extra = lock.join("request.json");
    operation::write_new(&extra, &json!({}))?;
    assert!(outer_lock(&directory, &owner).is_err());
    assert!(observe_worker_under_outer_lock(&directory, &directory, &environment, &owner).is_err());
    fs::remove_file(extra)?;
    let mut role_owner = owner;
    role_owner["kind"] = json!(Role::Worker.kind("owner"));
    fs::write(&path, serde_json::to_vec(&role_owner)?)?;
    assert!(outer_lock(&directory, &role_owner).is_err());
    Ok(())
}

#[test]
fn worker_start_binds_the_explicit_reserved_id_and_authorized_tree() -> Result<()> {
    let (_temporary, directory) = temporary()?;
    let runtime = json!({"scope_id":"worker-reconcile","worker_ready_url":"http://127.0.0.1:19210/readyz",
        "artifacts":{"worker":{"path":std::env::current_exe()?,"sha256":"d".repeat(64)}}});
    operation::write_new(&directory.join("runtime.json"), &runtime)?;
    let role = Role::Worker;
    let op = Operation::claim(role, "start", &directory, &directory, &runtime, 1.0)?;
    let identity = &op.owner["identity"];
    let id = op.id()?;
    check_original(&op, &directory, &runtime, identity, "start", Some(id))?;
    assert!(check_original(&op, &directory, &runtime, identity, "start", None).is_err());
    assert!(check_original(&op, &directory, &runtime, identity, "start", Some("other")).is_err());
    assert!(check_original(&op, &directory, &runtime, identity, "stop", Some(id)).is_err());
    assert!(check_original(&op, &directory, &runtime, &Value::Null, "start", Some(id)).is_err());

    let mut candidate = op.bound(&role.kind("candidate"))?;
    candidate["identity"] = identity.clone();
    candidate["created_at_ns"] = json!(1);
    op.publish("candidate.json", &candidate, false)?;
    let mut supervisor = op.bound(&role.kind("supervisor"))?;
    supervisor["identity"] = identity.clone();
    supervisor["candidate_sha256"] = json!(documents::hash(&candidate)?);
    supervisor["authorized_at_ns"] = json!(2);
    op.publish("supervisor.json", &supervisor, false)?;
    let mut monitor = identity.clone();
    monitor["pid"] = json!(identity["pid"].as_u64().ok_or("测试控制器缺少 PID")? + 1);
    let ready = json!({"format_version":1,"operation_id":id,"directory":directory,
        "role":role.name(),"scope_id":runtime["scope_id"],"supervisor":identity,"monitor":monitor});
    operation::write_new(
        &super::super::super::tree::path(&directory, role, id, "ready"),
        &ready,
    )?;
    let tree = json!({"operation_id":id,"supervisor":identity,"monitor":monitor});
    require_start_tree(&op, &tree)?;
    let mut changed = tree;
    changed["operation_id"] = json!("0".repeat(32));
    assert!(require_start_tree(&op, &changed).is_err());
    assert!(pending(role, &directory)?);
    Ok(())
}
