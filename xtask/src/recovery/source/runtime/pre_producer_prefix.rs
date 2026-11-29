//! 仅核验原来源验证在生产者启动前留下的文件前缀。
use std::{fs, io::ErrorKind, path::Path};

use regex::Regex;
use serde_json::{Value, json};

#[cfg(any(not(windows), test))]
use super::inventory;
use crate::{
    Result,
    recovery::clone::native::{json as document, resources::common},
};

const PREFIX_FILES: &str = concat!(
    r"\A(?:failed\.json|",
    r"audit/(?:login-before\.tsv|mysql-shared-control-[a-f0-9]{32}\.command\.json)|",
    r"before/(?:storage-layout-[a-f0-9]{32}\.json|",
    r"schema-before-(?:dedicated-a|dedicated-b|shared-control|shared)\.json|",
    r"migrate-migrations-(?:control|target-(?:dedicated-a|dedicated-b|shared-control|shared))\.",
    r"(?:command|diagnostic)\.json|",
    r"databases/(?:binding-before\.json|failure\.json|command-[a-f0-9]{32}\.json|",
    r"mysql-(?:identity|ownership)-[a-f0-9]{32}\.(?:json|stdout))))\z",
);

pub(super) fn verify(backend: &Path, directory: &Path) -> Result<Value> {
    let directory = common::local_directory(backend, directory, "原来源验证前缀目录")?;
    if directory.file_name().and_then(|name| name.to_str()) != Some("verification") {
        return Err("原来源验证前缀必须位于 verification 目录".into());
    }
    for entry in fs::read_dir(&directory)? {
        if !matches!(
            entry?.file_name().to_str(),
            Some("audit" | "before" | "failed.json")
        ) {
            return Err("原来源验证目录存在前置失败之外的根目录成员".into());
        }
    }
    common::common_file(
        backend,
        &directory.join("audit/login-before.tsv"),
        "原登录前像",
    )?;
    for relative in ["before/image.json", "before/databases/inventory.json"] {
        match fs::symlink_metadata(directory.join(relative)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err("原来源验证已产生完整前像或数据库库存，拒绝前缀接续".into()),
        }
    }

    let failure = receipt(
        backend,
        &directory.join("failed.json"),
        &json!({"status":"failed","error":"SourceRuntimeError"}),
    )?;
    let inventory_failure = receipt(
        backend,
        &directory.join("before/databases/failure.json"),
        &json!({
            "format_version": 1,
            "status": "side_inventory_failed",
            "stage": "inventory_before",
            "error_type": "RustError",
            "remote_writes": 0,
            "target_ready": false,
            "clone_verified": false,
        }),
    )?;
    #[cfg(windows)]
    let files = super::images::window::held_history_manifest(backend, &directory)?;
    #[cfg(not(windows))]
    let files = inventory::manifest(&directory)?;
    let files = files.as_slice();
    let allowed = Regex::new(PREFIX_FILES)?;
    for file in files {
        let relative = document::text(&file["path"], "原来源验证前缀相对路径")?;
        if !allowed.is_match(relative) {
            return Err("原来源验证前缀含有不属于本次写前失败的文件".into());
        }
    }
    for (relative, bound) in [
        ("failed.json", &failure),
        ("before/databases/failure.json", &inventory_failure),
    ] {
        let expected = json!({"path":relative,"bytes":bound["bytes"],"sha256":bound["sha256"]});
        if !files.contains(&expected) {
            return Err("原来源验证失败收据在清单生成期间发生变化".into());
        }
    }
    Ok(json!({"failure":failure,"inventory_failure":inventory_failure,"files":files}))
}

fn receipt(backend: &Path, path: &Path, expected: &Value) -> Result<Value> {
    let label = "原来源验证前置失败收据";
    let path = common::common_file(backend, path, label)?;
    let binding = common::binding(&path)?;
    if common::read_bound(backend, &binding, label)? != *expected {
        return Err("原来源验证失败收据与写前失败合同不同".into());
    }
    Ok(binding)
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/source/runtime/pre_producer_prefix.rs"]
mod tests;
