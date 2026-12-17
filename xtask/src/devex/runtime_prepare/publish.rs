//! 只发布到登记执行树。临时目录先收紧权限，再写入私有内容。
use crate::{
    Result,
    devex::job_evidence::mysql::options::permissions,
    local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path},
    recovery::clone::native::{lifecycle::lock::ProcessGuard, resources::common},
};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

const BOOTSTRAP_LOCK: &str = "runtime-prepare.guard";

pub(super) fn exclusive(backend: &Path, build: impl FnOnce() -> Result<Value>) -> Result<()> {
    let boundary = backend.join(".local-tests");
    let parent = boundary.join("devex");
    validate_absolute_path(&boundary, LocalTestPathKind::ExistingDirectory)?;
    validate_local_test_path(&parent, backend, LocalTestPathKind::StateDirectory)?;
    let exists = parent.try_exists()?;
    let bootstrap = match fs::symlink_metadata(boundary.join(BOOTSTRAP_LOCK)) {
        Ok(_) => Some(ProcessGuard::acquire_existing_named(
            &boundary,
            BOOTSTRAP_LOCK,
        )?),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if exists {
        return publish_locked(backend, &parent, || encode(build()?));
    }

    // 首次使用先在内存完成全部输入核验，再在父级互斥下创建唯一的直接子目录。
    validate_local_test_path(&parent, backend, LocalTestPathKind::NewDirectory)?;
    let boundary_id = same_file::Handle::from_path(&boundary)?;
    let data = encode(build()?)?;
    validate_absolute_path(&boundary, LocalTestPathKind::ExistingDirectory)?;
    if same_file::Handle::from_path(&boundary)? != boundary_id {
        return Err("测量准备父目录已被替换".into());
    }
    let bootstrap = match bootstrap {
        Some(guard) => guard,
        None => ProcessGuard::acquire_named(&boundary, BOOTSTRAP_LOCK)?,
    };
    bootstrap.check_named(&boundary, BOOTSTRAP_LOCK)?;
    validate_local_test_path(&parent, backend, LocalTestPathKind::NewDirectory)?;
    fs::create_dir(&parent)?;
    bootstrap.check_named(&boundary, BOOTSTRAP_LOCK)?;
    publish_locked(backend, &parent, || Ok(data))
}

fn encode(value: Value) -> Result<Vec<u8>> {
    let data = serde_json::to_vec(&value)?;
    if data.len() > 16 * 1024 * 1024 {
        return Err("测量配置超过 16 MiB".into());
    }
    Ok(data)
}

fn publish_locked(
    backend: &Path,
    parent: &Path,
    build: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<()> {
    validate_local_test_path(parent, backend, LocalTestPathKind::ExistingDirectory)?;
    let output = parent.join("runtime.json");
    validate_local_test_path(&output, backend, LocalTestPathKind::OutputFile)?;
    let lock = parent.join("runtime-prepare.lock");
    match fs::symlink_metadata(&lock) {
        Ok(_) => {
            validate_local_test_path(&lock, backend, LocalTestPathKind::ExistingFile)?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            validate_local_test_path(&lock, backend, LocalTestPathKind::OutputFile)?;
        }
        Err(error) => return Err(error.into()),
    }
    let guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)?;
    guard
        .try_lock()
        .map_err(|_| "已有测量准备任务占用执行目录或无法取得独占锁")?;
    let verify_lock = || -> Result<()> {
        validate_local_test_path(&lock, backend, LocalTestPathKind::ExistingFile)?;
        if common::link_count_for(&lock, &fs::symlink_metadata(&lock)?)? != 1
            || same_file::Handle::from_path(&lock)?
                != same_file::Handle::from_file(guard.try_clone()?)?
        {
            return Err("测量准备锁身份变化或存在额外链接".into());
        }
        Ok(())
    };
    verify_lock()?;
    validate_local_test_path(&output, backend, LocalTestPathKind::OutputFile)?;
    let data = build()?;
    verify_lock()?;
    validate_local_test_path(&output, backend, LocalTestPathKind::OutputFile)?;
    let directory = tempfile::Builder::new()
        .prefix(".runtime-")
        .tempdir_in(parent)?
        .keep();
    let result = publish(&directory, &output, &data);
    fs::remove_dir(&directory).map_err(|_| "私有暂存目录未能正常清理，请核对目录状态")?;
    result?;
    validate_local_test_path(&output, backend, LocalTestPathKind::ExistingFile)?;
    permissions::verify(&output, false)?;
    if fs::read(&output)? != data {
        return Err("测量配置发布后回读不一致".into());
    }
    Ok(())
}

fn publish(directory: &Path, output: &Path, data: &[u8]) -> Result<()> {
    permissions::secure_directory(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    permissions::verify(temporary.path(), false)?;
    temporary.write_all(data)?;
    temporary.as_file().sync_all()?;
    if fs::read(temporary.path())? != data {
        return Err("私有测量配置写入不完整".into());
    }
    temporary
        .persist_noclobber(output)
        .map_err(|_| "测量配置已存在或无法无覆盖发布")?;
    Ok(())
}
