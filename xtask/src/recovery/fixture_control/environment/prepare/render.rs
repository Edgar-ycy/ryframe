//! 私有配置发布复用现有构造和数据库凭据核验，不启动工具或修改进程环境。
use super::super::protocol::GuardError;
use super::{configuration, files};
use crate::Result;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn configuration(
    _execution: &Path,
    output: &Path,
    settings: &Value,
    credentials: &Value,
) -> Result<()> {
    if settings["targets"].as_array().is_none_or(Vec::is_empty) {
        return Err(Box::new(GuardError("夹具配置必须声明租户数据目标")));
    }
    let directory = output.join("config");
    crate::ci::databases::files::private_directory(&directory)
        .map_err(|_| GuardError("无法创建私有夹具配置目录"))?;
    let text = configuration::text(settings)?;
    let mut args = credentials.clone();
    args["output"] = json!(directory.join("app.toml"));
    args["text"] = text["text"].clone();
    crate::recovery::source::evidence::binding::configuration(&args)?;
    files::private_permissions(&directory.join("app.toml"), false)?;
    Ok(())
}

pub(super) fn digest(execution: &Path, app_env: &str, directory: &Path) -> Result<String> {
    let _ = app_env;
    crate::rate_limit::load_app_table(execution, Some(directory))
        .map_err(|_| GuardError("夹具配置无法安全解析；检查 config/app.toml"))?;
    crate::recovery::fixture_control::artifact::runtime::configuration_digest(directory)
}
