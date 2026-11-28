use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
};

/// 返回后端 Cargo Workspace 根目录。
pub(crate) fn root_dir() -> PathBuf {
    if let Ok(current) = std::env::current_dir()
        && let Some(root) = current.ancestors().find(|candidate| {
            candidate.join("Cargo.toml").is_file() && candidate.join("xtask").is_dir()
        })
    {
        return root.to_path_buf();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask 必须位于 Cargo Workspace 根目录下")
        .to_path_buf()
}

/// 返回前后端并列检出时的默认前端目录。
pub(crate) fn default_frontend_dir() -> Result<PathBuf> {
    let root = root_dir();
    Ok(ryframe_config::ToolSettings::load(&root)?.frontend_dir(&root))
}

/// 从显式前端根核对同一脚本的两条登记路径，只允许其中一个普通文件存在。
pub(crate) fn frontend_script(
    root: &Path,
    legacy: &'static str,
    current: &'static str,
) -> Result<PathBuf> {
    validate_absolute_path(root, LocalTestPathKind::ExistingDirectory)?;
    let entry = |relative: &str| -> Result<Option<PathBuf>> {
        let path = root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(_) => Ok(Some(validate_absolute_path(
                &path,
                LocalTestPathKind::ExistingFile,
            )?)),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                validate_absolute_path(&path, LocalTestPathKind::OutputFile)?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    };
    match (entry(legacy)?, entry(current)?) {
        (Some(path), None) | (None, Some(path)) => Ok(path),
        (None, None) => Err(format!("前端脚本缺少入口：{legacy} 或 {current}").into()),
        (Some(_), Some(_)) => Err(format!("前端脚本存在两个入口：{legacy} 和 {current}").into()),
    }
}

/// 删除显式隔离根目录内的单个子目录，并拒绝越界或根目录目标。
pub(crate) fn remove_isolated_directory(root: &Path, target: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("无法规范化隔离目录 {}：{error}", root.display()))?;
    let target = target
        .canonicalize()
        .map_err(|error| format!("无法规范化待删除目录 {}：{error}", target.display()))?;
    if target == root || !target.starts_with(&root) {
        return Err(format!(
            "拒绝删除隔离边界外的目录：root={}，target={}",
            root.display(),
            target.display()
        )
        .into());
    }
    fs::remove_dir_all(target)?;
    Ok(())
}
