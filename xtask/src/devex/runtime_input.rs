use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{Result, devex::DevexSuite};

const MAX_OPENAPI_BYTES: u64 = 16 * 1024 * 1024;
const CONFIG: &str = "运行时测量配置无效";
const CONCURRENCY: &str = "运行时并发数必须是 10、50 或 100";
const IDENTITY: &str = "运行时身份池或租户分布校验失败";
const AUTHORITY: &str = "无法读取运行时测量的实际限流配置";
const OPENAPI: &str = "运行时 OpenAPI 必须是可读取的普通文件";
const OPENAPI_LIMIT: &str = "运行时 OpenAPI 超过 16 MiB";
const OPENAPI_JSON: &str = "运行时 OpenAPI 不是有效 JSON";
const CATALOG: &str = "运行时 OpenAPI 操作目录无效";
const PACING: &str = "运行时固定节奏不满足实际限流";
const AUTHORITY_DIGEST: &str = "实际限流配置与固定节奏摘要不一致";

pub(super) fn test_environment() -> Result<String> {
    match std::env::var("APP_ENV") {
        Ok(name) if name == "test" => Ok(name),
        _ => Err("运行时测量要求显式设置 APP_ENV=test".into()),
    }
}

/// 正式测量前只读核验配置、身份分布、实际限流和当前 OpenAPI，不生成收据。
pub(crate) fn validate(
    root: &Path,
    config: &Value,
    suite: DevexSuite,
    count: u64,
    app_env: &str,
) -> Result<()> {
    validate_model(root, config, suite, count, app_env)?;
    super::runtime_identities::verify(&crate::workspace::root_dir(), config)
}

pub(crate) fn validate_model(
    root: &Path,
    config: &Value,
    suite: DevexSuite,
    count: u64,
    app_env: &str,
) -> Result<()> {
    let suite = suite
        .as_str()
        .strip_prefix("runtime-")
        .ok_or("只有运行时场景可以核验测量输入")?;
    super::runtime_configuration::validate(config, suite)
        .map_err(|reason| format!("{CONFIG}：{reason}"))?;
    let count = if suite == "homepage" { 0 } else { count };
    if suite != "homepage" && !matches!(count, 10 | 50 | 100) {
        return Err(CONCURRENCY.into());
    }
    super::runtime_selection::validate_suite(config, suite, count)
        .map_err(|reason| format!("{IDENTITY}：{reason}"))?;
    let config_dir = match config["bindings"].get("app_config_dir") {
        None => None,
        Some(value) => {
            Some(Path::new(value.as_str().ok_or(
                "bindings.app_config_dir 必须是文本路径；请修正运行测量配置文件",
            )?))
        }
    };
    let authority = crate::rate_limit::authority(root, config_dir, app_env)
        .map_err(|reason| format!("{AUTHORITY}：{}：{}", reason.code(), reason.message()))?;
    let authority = serde_json::to_value(authority).map_err(|_| AUTHORITY)?;
    let document = read_openapi(root)?;
    let catalog = super::runtime_configuration::operation_catalog(&document)
        .map_err(|reason| format!("{CATALOG}：{reason}"))?;
    let pacing = &config["contract"]["pacing"];
    super::runtime_pacing::validate_authority(pacing, &authority, &catalog)
        .map_err(|reason| format!("{PACING}：{reason}"))?;
    let bytes = serde_json::to_vec(&authority).map_err(|_| AUTHORITY)?;
    let digest = hex::encode(Sha256::digest(bytes));
    if pacing["authority_sha256"].as_str() != Some(digest.as_str()) {
        return Err(AUTHORITY_DIGEST.into());
    }
    Ok(())
}

fn read_openapi(root: &Path) -> Result<Value> {
    let path = root.join("openapi/openapi.json");
    let metadata = fs::symlink_metadata(&path).map_err(|_| OPENAPI)?;
    ordinary(&metadata)?;
    let file = File::open(&path).map_err(|_| OPENAPI)?;
    ordinary(&file.metadata().map_err(|_| OPENAPI)?)?;
    let mut bytes = Vec::new();
    file.take(MAX_OPENAPI_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| OPENAPI)?;
    if bytes.len() as u64 > MAX_OPENAPI_BYTES {
        return Err(OPENAPI_LIMIT.into());
    }
    ordinary(&fs::symlink_metadata(path).map_err(|_| OPENAPI)?)?;
    serde_json::from_slice(&bytes).map_err(|error| {
        let category = match error.classify() {
            serde_json::error::Category::Io => "读取错误",
            serde_json::error::Category::Syntax => "语法错误",
            serde_json::error::Category::Data => "数据类型错误",
            serde_json::error::Category::Eof => "输入不完整",
        };
        format!(
            "{OPENAPI_JSON}：第 {} 行第 {} 列，{category}",
            error.line(),
            error.column()
        )
        .into()
    })
}

fn ordinary(metadata: &fs::Metadata) -> Result<()> {
    if !metadata.is_file() || linked(metadata) {
        return Err(OPENAPI.into());
    }
    if metadata.len() > MAX_OPENAPI_BYTES {
        return Err(OPENAPI_LIMIT.into());
    }
    Ok(())
}

#[cfg(windows)]
fn linked(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn linked(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}
