//! 只核对失败前已封口的连续对象，不发布、不补写、不推断当前远端状态。
use std::{collections::BTreeSet, fs, path::Path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Paths, common, compare_inventory, compare_object, document, rfc3339_order_key};
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::{evidence, input, inventory_validate},
            target_verify::guard::Inputs,
        },
        source::evidence::verify_object_capture,
    },
};

pub(super) fn inspect(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    after: &Value,
    request: &Value,
    record: &Value,
) -> Result<Value> {
    let root = paths.output();
    let objects = root.join("objects");
    match fs::symlink_metadata(&objects) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        result => {
            result?;
        }
    }
    common::local_directory(backend, &objects, "中断对象目录")?;
    let source = &request["source"];
    let mut fixed = [
        "request.json",
        "inventory-before.json",
        "inventory-before-targets.json",
        "schema-before.json",
    ]
    .map(|name| root.join(name))
    .to_vec();
    for file in &fixed {
        common::common_file(backend, file, "中断导出原件")?;
    }
    fixed.extend(evidence::inventory_files(source, &root, "before")?);
    let held = Inputs::open(fixed)?;
    let inventory_path = root.join("inventory-before.json");
    let binding = common::binding(&inventory_path)?;
    let before = common::read_bound(backend, &binding, "中断前原库存")?;
    let public = input::public_request(backend, request)?;
    if document::read(&root.join("request.json"))? != public {
        return Err("中断前公开请求与原请求不同".into());
    }
    evidence::inventory_files(source, &root, "before")?;
    compare_inventory(backend, paths, snapshot, after, &before)?;
    let times = [
        &record["started_at"],
        &before["quiesced_at"],
        &before["captured_at"],
        &record["finished_at"],
    ]
    .into_iter()
    .map(|v| rfc3339_order_key(document::text(v, "中断导出时间")?))
    .collect::<Result<Vec<_>>>()?;
    if times.windows(2).any(|t| t[0] > t[1]) {
        return Err("导出原库存采集不在失败尝试内".into());
    }
    inventory_validate::objects(
        document::object(&before, "中断原库存")?,
        document::text(&source["scope_id"], "原来源范围")?,
    )?;
    let max = request["max_object_bytes"]
        .as_u64()
        .ok_or("原对象上限缺失")?;
    let mut report = scan(
        backend,
        &objects,
        &before,
        source,
        max,
        &after["image"]["objects"],
    )?;
    report["observed_dumps"] = super::frozen::inspect_dumps(
        backend,
        &root,
        request,
        &before,
        &public["source"]["s3"]["endpoint"],
    )?;
    held.check()?;
    report["inventory_sha256"] = binding["sha256"].clone();
    Ok(report)
}

fn members(root: &Path, directories: bool) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if (directories && !kind.is_dir()) || (!directories && !kind.is_file()) {
            return Err("中断对象目录含非预期类型或链接".into());
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "中断对象文件名无效")?;
        if !names.insert(name) {
            return Err("中断对象成员重复".into());
        }
    }
    Ok(names)
}

fn scan(
    backend: &Path,
    root: &Path,
    inventory: &Value,
    source: &Value,
    max: u64,
    original: &Value,
) -> Result<Value> {
    let initial = members(root, true)?;
    let mut remaining = initial.clone();
    let mut required = evidence::capture_names();
    required.insert("object.bin".into());
    let mut complete = 0_usize;
    let mut total = 0_usize;
    let mut incomplete = false;
    // 必须沿采集器读取的原数组顺序遍历，不能使用按逻辑键重排的库存。
    for bucket in document::array(&inventory["objects"], "原对象桶")? {
        let name = document::text(&bucket["bucket"], "桶名")?;
        for entry in document::array(&bucket["entries"], "对象行")? {
            let key = document::text(&entry["key"], "对象键")?;
            let token = hex::encode(Sha256::digest(format!("{name}:{key}").as_bytes()));
            let position = total;
            total += 1;
            if !remaining.remove(&token) {
                continue;
            }
            if position != complete {
                return Err("中断对象序列存在空洞或未封口项之后仍有目录".into());
            }
            let dir = root.join(token);
            common::local_directory(backend, &dir, "中断单对象目录")?;
            let files = members(&dir, false)?;
            if !sealed(&files, &required)? {
                for file in &files {
                    common::common_file(backend, &dir.join(file), "未封口对象成员")?;
                }
                incomplete = true;
                continue;
            }
            let expected = json!({"bytes":entry["bytes"],"sha256":entry["sha256"]});
            let value = verify_object_capture(backend, source, &dir, &expected, max)?;
            if value["bucket"] != name || value["key"] != key || members(&dir, false)? != required {
                return Err("对象采集与原库存桶键或目录成员不同".into());
            }
            compare_object(&value, &original[name][key])?;
            complete += 1;
        }
    }
    if total != 256 || !remaining.is_empty() || members(root, true)? != initial {
        return Err("中断对象目录越界、变化或库存不是完整的 256 项".into());
    }
    Ok(json!({"verified":complete,"unverified":total-complete,"incomplete_directory":incomplete}))
}

fn sealed(files: &BTreeSet<String>, required: &BTreeSet<String>) -> Result<bool> {
    if !files.is_subset(required) || (files.contains("capture.json") && files != required) {
        return Err("对象收据未精确覆盖正文和证明或含额外文件".into());
    }
    Ok(files == required)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_export_requires_every_proof_and_rejects_extra_members() -> Result<()> {
        let mut full = evidence::capture_names();
        full.insert("object.bin".into());
        assert_eq!(full.len(), 39);
        assert!(sealed(&full, &full)?);
        for name in &full {
            let mut changed = full.clone();
            changed.remove(name);
            if name == "capture.json" {
                assert!(!sealed(&changed, &full)?);
            } else {
                assert!(sealed(&changed, &full).is_err());
            }
        }
        let mut extra = full.clone();
        extra.insert("failure.json".into());
        assert!(sealed(&extra, &full).is_err());
        Ok(())
    }
}
