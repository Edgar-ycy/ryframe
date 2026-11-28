use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::{ResourceError, failure};

#[cfg(windows)]
const COREPACK: &str = "corepack.cmd";
#[cfg(not(windows))]
const COREPACK: &str = "corepack";

pub(super) fn invoke(
    backend: &Path,
    frontend: &Path,
    input: &[u8],
) -> Result<Vec<u8>, ResourceError> {
    let frontend = std::path::absolute(frontend)
        .map_err(|error| failure(format!("无法解析前端路径：{error}；本批未安装")))?;
    let script = renderer_entry(&frontend)?;
    if !frontend.join("package.json").is_file() {
        return Err(
            failure("前端资源渲染入口或 package.json 不存在；本批未安装")
                .with_file(script.to_string_lossy()),
        );
    }
    let runtime = runtime_root(&frontend)?;
    let cache = ryframe_config::ToolSettings::load(backend)
        .and_then(|settings| settings.pnpm_cache_dir(backend))
        .map_err(|error| failure(error.message()))?;
    let mut command = Command::new(COREPACK);
    command.arg("pnpm");
    if let Some(cache) = cache {
        command.arg(format!("--config.cache-dir={}", cache.display()));
    }
    let mut child = command
        .args(["--config.verifyDepsBeforeRun=error", "exec", "node"])
        .arg(&script)
        .current_dir(runtime)
        .env("COREPACK_ENABLE_NETWORK", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failure(format!("前端资源渲染进程无法启动：{error}；本批未安装")))?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("没有取得渲染进程标准输入"))
        .and_then(|mut stdin| stdin.write_all(input));
    // 请求失败仍须等待并回收本次进程，保留退出状态及渲染器诊断。
    let output = child
        .wait_with_output()
        .map_err(|error| failure(format!("无法等待前端资源渲染结果：{error}；本批未安装")))?;
    if !output.status.success() || written.is_err() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.trim();
        let input_error = written
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        return Err(failure(format!(
            "前端资源渲染失败：{}；标准输入：{}；渲染器诊断：{}；本批未安装",
            output.status,
            if input_error.is_empty() {
                "已完整传递"
            } else {
                &input_error
            },
            if reason.is_empty() {
                "无标准错误输出"
            } else {
                reason
            },
        )));
    }
    if !output.stderr.is_empty() {
        return Err(failure(format!(
            "前端渲染进程成功退出但包含标准错误输出：{}；本批未安装",
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    Ok(output.stdout)
}

fn renderer_entry(frontend: &Path) -> Result<PathBuf, ResourceError> {
    let mut directory = frontend.to_path_buf();
    for name in ["scripts", "resource-render"] {
        directory.push(name);
        let metadata = fs::symlink_metadata(&directory).map_err(|error| {
            failure(format!(
                "无法读取前端资源渲染入口所在目录：{error}；本批未安装"
            ))
            .with_file(directory.to_string_lossy())
        })?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(
                failure("前端资源渲染入口所在目录必须是普通目录；本批未安装")
                    .with_file(directory.to_string_lossy()),
            );
        }
    }
    let mut selected = None;
    for name in ["cli.mjs", "cli.ts"] {
        let path = directory.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !is_link(&metadata) => {
                if selected.replace(path).is_some() {
                    return Err(failure(
                        "前端资源渲染入口必须在 cli.mjs 与 cli.ts 中唯一；本批未安装",
                    )
                    .with_file(directory.to_string_lossy()));
                }
            }
            Ok(_) => {
                return Err(failure("前端资源渲染入口必须是普通文件；本批未安装")
                    .with_file(path.to_string_lossy()));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(
                    failure(format!("无法读取前端资源渲染入口：{error}；本批未安装"))
                        .with_file(path.to_string_lossy()),
                );
            }
        }
    }
    selected.ok_or_else(|| {
        failure("前端资源渲染入口 cli.mjs 和 cli.ts 均不存在；本批未安装")
            .with_file(directory.to_string_lossy())
    })
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_type().is_symlink()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

// 候选副本没有 node_modules；复用匹配的已安装环境，禁止 pnpm 在副本隐式安装。
fn runtime_root(frontend: &Path) -> Result<PathBuf, ResourceError> {
    let package = fs::read(frontend.join("package.json"))
        .map_err(|error| failure(format!("无法读取前端 package.json：{error}")))?;
    for root in frontend.ancestors() {
        if !root.join("node_modules/.modules.yaml").is_file() {
            continue;
        }
        let installed = fs::read(root.join("package.json"))
            .map_err(|error| failure(format!("无法读取已安装前端环境：{error}")))?;
        if installed != package {
            return Err(failure(
                "候选前端 package.json 与已安装环境不一致；本批未安装",
            ));
        }
        return Ok(root.to_path_buf());
    }
    Err(failure("没有找到匹配且已安装依赖的前端环境；本批未安装"))
}

#[cfg(test)]
#[path = "../../../tests/internal/frontend_runtime.rs"]
mod tests;
