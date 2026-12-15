//! 只发布到登记执行树。临时目录先收紧权限，再写入私有内容。
use crate::{
    Result,
    devex::job_evidence::mysql::options::permissions,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

pub(super) fn exclusive(backend: &Path, build: impl FnOnce() -> Result<Value>) -> Result<()> {
    let parent = backend.join(".local-tests/devex");
    validate_local_test_path(&parent, backend, LocalTestPathKind::ExistingDirectory)?;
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
    validate_local_test_path(&lock, backend, LocalTestPathKind::ExistingFile)?;
    let output = parent.join("runtime.json");
    validate_local_test_path(&output, backend, LocalTestPathKind::OutputFile)?;
    let data = serde_json::to_vec(&build()?)?;
    if data.len() > 16 * 1024 * 1024 {
        return Err("测量配置超过 16 MiB".into());
    }
    validate_local_test_path(&output, backend, LocalTestPathKind::OutputFile)?;
    let directory = tempfile::Builder::new()
        .prefix(".runtime-")
        .tempdir_in(&parent)?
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
