//! 接续时只接受与中断导出完全对应的新快照；原时钟保留在各自的库存中。
use std::{
    io::Read,
    path::{Path, PathBuf},
};

use super::super::{evidence, input};
use super::{Context, Result, Value, digest, inventory, json, json_io};
use crate::recovery::clone::native::{
    input::BUCKETS, resources::common, target_verify::input::request::KEYS,
};

pub(super) struct Retained<'a> {
    pub(super) root: &'a Path,
    inventory: Value,
    dumps: &'a Value,
}

impl<'a> Retained<'a> {
    pub(super) fn load(context: &Context, root: &'a Path, prefix: &'a Value) -> Result<Self> {
        check_prefix(prefix)?;
        let original = common::local_directory(&context.backend, root, "中断导出原目录")?;
        let output = common::local_directory(&context.backend, &context.output(), "接续导出目录")?;
        if output.starts_with(&original) || original.starts_with(&output) {
            return Err("接续导出目录不得与原件重叠".into());
        }
        if read(root, "request.json")? != input::public_request(&context.backend, &context.request)?
        {
            return Err("接续请求与中断导出原请求不同".into());
        }
        let path = member(root, "inventory-before.json")?;
        if prefix["inventory_sha256"] != digest::file(&path)?.sha256 {
            return Err("中断导出库存与已登记摘要不同".into());
        }
        evidence::inventory_files(context.source(), root, "before")?;
        let inventory = json_io::read(&path)?;
        let databases = context.databases()?;
        let selected = databases
            .iter()
            .map(|row| json_io::text(&row["key"], "接续数据库"))
            .collect::<Result<std::collections::BTreeSet<_>>>()?;
        if databases.len() != KEYS.len() || KEYS.iter().any(|(key, _, _)| !selected.contains(key)) {
            return Err("接续请求没有精确覆盖原四库".into());
        }
        let dumps = &prefix["observed_dumps"];
        for (key, _, _) in KEYS {
            let actual = digest::file(&member(root, &format!("databases/{key}.sql"))?)?;
            check_digest(&dumps[key], &actual)?;
        }
        Ok(Self {
            root,
            inventory,
            dumps,
        })
    }

    pub(super) fn check_phase(
        &self,
        context: &Context,
        phase: &str,
        current: &Value,
    ) -> Result<()> {
        let output = context.output();
        evidence::inventory_files(context.source(), &output, phase)?;
        if read(&output, &format!("inventory-{phase}.json"))? != *current {
            return Err("接续库存文件与本次实际采集不同".into());
        }
        compare_inventory(&self.inventory, current)?;
        let schema = read(self.root, "schema-before.json")?;
        if schema != read(&output, &format!("schema-{phase}.json"))? {
            return Err("接续四库 schema 与原快照不同".into());
        }
        for (key, _, _) in KEYS {
            for group in ["inventory", "schema"] {
                let suffix = if group == "inventory" { "target-" } else { "" };
                let old = read(self.root, &format!("{group}-before-{suffix}{key}.json"))?;
                let new = read(&output, &format!("{group}-{phase}-{suffix}{key}.json"))?;
                if old != new {
                    return Err("接续逐库库存、保留表或实际列定义与中断前不同".into());
                }
            }
        }
        for bucket in BUCKETS {
            let previous = member(self.root, &format!("owner-before-{bucket}.bin"))?;
            let actual = member(&output, &format!("owner-{phase}-{bucket}.bin"))?;
            if digest::file(&previous)? != digest::file(&actual)? {
                return Err("接续五桶实际归属与中断前不同".into());
            }
        }
        Ok(())
    }

    pub(super) fn check_dump(&self, output: &Path, key: &str, artifact: &Value) -> Result<()> {
        let file = format!("databases/{key}.sql");
        let expected = &self.dumps[key];
        let actual = member(output, &file)?;
        let prior = member(self.root, &file)?;
        let hash = digest::file(&actual)?;
        check_digest(expected, &hash)?;
        if artifact != &json!({"file":file,"bytes":hash.bytes,"sha256":hash.sha256}) {
            return Err("接续转储描述与当前实际文件不同".into());
        }
        compare_bytes(&prior, &actual, hash.bytes)
    }
}

fn check_prefix(prefix: &Value) -> Result<()> {
    json_io::exact(
        prefix,
        &[
            "verified",
            "unverified",
            "incomplete_directory",
            "inventory_sha256",
            "observed_dumps",
        ],
        "中断对象前缀",
    )?;
    if prefix["verified"] != 170
        || prefix["unverified"] != 86
        || prefix["incomplete_directory"] != true
    {
        return Err("接续只接受已封口 170 项及第 171 项未完成的原导出".into());
    }
    json_io::exact(
        &prefix["observed_dumps"],
        &KEYS.map(|(key, _, _)| key),
        "中断四库转储",
    )?;
    Ok(())
}

fn check_digest(expected: &Value, actual: &digest::FileDigest) -> Result<()> {
    if expected != &json!({"bytes":actual.bytes,"sha256":actual.sha256}) {
        return Err("四库转储与事故观察的字节数或摘要不同".into());
    }
    Ok(())
}

fn member(root: &Path, name: &str) -> Result<PathBuf> {
    let path = digest::safe_file(root, name)?;
    if common::link_count_for(&path, &std::fs::symlink_metadata(&path)?)? != 1 {
        return Err("接续原件或新证据存在额外硬链接".into());
    }
    Ok(path)
}

fn read(root: &Path, name: &str) -> Result<Value> {
    json_io::read(&member(root, name)?)
}

fn compare_inventory(original: &Value, current: &Value) -> Result<()> {
    let comparable = |value: &Value| -> Result<Value> {
        let mut logical = inventory::logical(value)?;
        logical
            .as_object_mut()
            .ok_or("接续库存必须为对象")?
            .remove("quiesced_at");
        Ok(logical)
    };
    let time = |value: &Value, key: &str| {
        crate::utc_timestamp::rfc3339_order_key(json_io::text(&value[key], "接续库存时间")?)
    };
    let times = [
        time(original, "quiesced_at")?,
        time(original, "captured_at")?,
        time(current, "quiesced_at")?,
        time(current, "captured_at")?,
    ];
    if times.windows(2).any(|pair| pair[0] > pair[1])
        || original["objects"] != current["objects"]
        || comparable(original)? != comparable(current)?
    {
        return Err("接续库存时序、四库逻辑像或完整对象顺序与中断证据不符".into());
    }
    Ok(())
}

fn compare_bytes(original: &Path, current: &Path, mut remaining: u64) -> Result<()> {
    let mut before = digest::open(original)?;
    let mut after = digest::open(current)?;
    let mut left = vec![0; 64 * 1024];
    let mut right = vec![0; left.len()];
    while remaining > 0 {
        let size = remaining.min(left.len() as u64) as usize;
        before.read_exact(&mut left[..size])?;
        after.read_exact(&mut right[..size])?;
        if left[..size] != right[..size] {
            return Err("重新导出的 SQL 与原转储字节不同".into());
        }
        remaining -= size as u64;
    }
    if before.read(&mut left[..1])? != 0 || after.read(&mut right[..1])? != 0 {
        return Err("接续比较期间 SQL 长度发生变化".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_requires_the_exact_partial_object_and_four_dump_bindings() -> Result<()> {
        let prefix = json!({"verified":170,"unverified":86,"incomplete_directory":true,
        "inventory_sha256":"a".repeat(64),"observed_dumps":{
            "shared-control":{},"shared":{},"dedicated-a":{},"dedicated-b":{}
        }});
        check_prefix(&prefix)?;
        for (name, value) in [
            ("verified", json!(171)),
            ("unverified", json!(85)),
            ("incomplete_directory", json!(false)),
            (
                "observed_dumps",
                json!({"shared-control":{},"shared":{},"dedicated-a":{},"other":{}}),
            ),
        ] {
            let mut changed = prefix.clone();
            changed[name] = value;
            assert!(check_prefix(&changed).is_err());
        }
        let digest = digest::FileDigest {
            bytes: 3,
            sha256: "b".repeat(64),
        };
        check_digest(&json!({"bytes":3,"sha256":"b".repeat(64)}), &digest)?;
        assert!(check_digest(&json!({"bytes":4,"sha256":"b".repeat(64)}), &digest).is_err());
        assert!(check_digest(&json!({"bytes":3,"sha256":"c".repeat(64)}), &digest).is_err());
        Ok(())
    }

    #[test]
    fn retained_inventory_requires_original_order_and_new_real_times() -> Result<()> {
        let old = json!({"quiesced_at":"2026-12-14T01:00:00Z","captured_at":"2026-12-14T01:00:01Z",
            "databases":[{"key":"shared","tables":[{"table":"orders","rows":1}]}],
            "objects":[{"bucket":"uploads","entries":[{"key":"first"},{"key":"second"}]}]});
        let mut current = old.clone();
        current["quiesced_at"] = json!("2026-12-14T02:00:00Z");
        current["captured_at"] = json!("2026-12-14T02:00:01Z");
        compare_inventory(&old, &current)?;
        assert!(compare_inventory(&current, &old).is_err());
        let mut changed = current.clone();
        changed["objects"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert!(compare_inventory(&old, &changed).is_err());
        changed = current.clone();
        changed["databases"][0]["tables"][0]["rows"] = json!(2);
        assert!(compare_inventory(&old, &changed).is_err());
        current["objects"][0]["entries"][0]["sha256"] = json!("changed");
        assert!(compare_inventory(&old, &current).is_err());
        Ok(())
    }

    #[test]
    fn sql_copy_requires_identical_bytes_and_exact_end_of_both_files() -> Result<()> {
        let directory = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let first = directory.path().join("old.sql");
        let second = directory.path().join("current.sql");
        let mut bytes = vec![b'a'; 65537];
        std::fs::write(&first, &bytes)?;
        std::fs::write(&second, &bytes)?;
        compare_bytes(&first, &second, 65537)?;
        assert!(compare_bytes(&first, &second, 65536).is_err());
        bytes[65536] = b'b';
        std::fs::write(&second, &bytes)?;
        assert!(compare_bytes(&first, &second, 65537).is_err());
        bytes.pop();
        std::fs::write(&second, &bytes)?;
        assert!(compare_bytes(&first, &second, 65537).is_err());
        Ok(())
    }
}
