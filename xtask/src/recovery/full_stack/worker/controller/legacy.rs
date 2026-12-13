use super::{Path, Result, Role, Value, free, fs, json, operation, process, verify_running};

pub(super) fn legacy(role: Role, directory: &Path, runtime: &Value, source: &str) -> Result<()> {
    if role != Role::Worker {
        return Err("该角色存在未知旧控制锁；保留现场，不接管旧启动".into());
    }
    let path = directory.join(role.lock());
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_dir()
        || crate::recovery::clone::native::digest::linked(&metadata)
        || fs::read_dir(&path)?.next().is_some()
    {
        return Err(super::super::Rejection(format!("旧{}锁不是空真实目录", role.label())).into());
    }
    let inode =
        crate::recovery::clone::native::resources::common::device_inode_for(&path, &metadata)?;
    let identity = process::registered(role, directory, runtime)?;
    if let Some(identity) = &identity {
        verify_running(role, directory, runtime, identity)?;
    } else {
        free(role, runtime, 0.0)?;
    }
    let id = json!(uuid::Uuid::new_v4().simple().to_string());
    let mut value = operation::common(
        "full-stack-worker-legacy-lock-reconciliation",
        &id,
        directory,
        &json!(source),
    );
    value["reconciler_identity"] = process::current()?;
    value["state"] = json!(if identity.is_some() {
        "running"
    } else {
        "stopped"
    });
    value["worker_identity"] = identity.unwrap_or(Value::Null);
    value["completed_at_ns"] = json!(operation::now());
    let archive = directory.join(role.archive());
    if !archive.exists() {
        fs::create_dir(&archive)?;
    }
    operation::canonical(&archive)?;
    if crate::recovery::clone::native::resources::common::device_inode_for(
        &path,
        &fs::symlink_metadata(&path)?,
    )? != inode
        || fs::read_dir(&path)?.next().is_some()
    {
        return Err(
            super::super::Rejection(format!("旧{}锁在核对期间发生变化", role.label())).into(),
        );
    }
    operation::write_new(
        &archive.join(format!("legacy-{}.json", id.as_str().ok_or("ID无效")?)),
        &value,
    )?;
    fs::remove_dir(&path)?;
    Ok(())
}
