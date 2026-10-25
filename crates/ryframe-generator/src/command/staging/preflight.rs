use std::{path::Path, process::Command};

/// 复用正式组合根和 SDK 全量校验；关闭前端同步也不能安装冲突的业务模块。
pub(super) fn validate(backend: &Path, target: &Path) -> Result<(), String> {
    println!("→ 核验全部已注册业务模块、权限与路由");
    let output = Command::new("cargo")
        .args([
            "run",
            "--locked",
            "--offline",
            "--no-default-features",
            "--features",
            "bin-api",
            "--manifest-path",
        ])
        .arg(backend.join("crates/ryframe/Cargo.toml"))
        .args(["--bin", "export_openapi", "--target-dir"])
        .arg(target)
        .arg("--")
        .arg(backend.join(".local-tests/business-module-preflight.json"))
        .current_dir(backend)
        .output()
        .map_err(|error| format!("业务模块预检无法启动：{error}；本批未安装"))?;
    if !output.status.success() {
        return Err(format!(
            "业务模块预检失败：{}\n{}\n本批未安装",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}
