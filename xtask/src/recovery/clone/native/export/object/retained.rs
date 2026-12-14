//! 只复用已封口的连续前缀，库存顺序与原采集一致；未封口的第 171 项也必须重新采集。
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use super::super::{evidence, inventory_validate};
use super::{Context, Result, Value, digest, json_io};
use crate::recovery::{
    clone::native::{resources::common, s3::app_configuration, target_verify::guard::Inputs},
    source::evidence::verify_object_capture,
};

const TOTAL: usize = 256;
const SEALED: usize = 170;

pub(super) struct Prefix {
    root: PathBuf,
    held: Inputs,
}

impl Prefix {
    pub(super) fn open(context: &Context, inventory: &Value, original: &Path) -> Result<Self> {
        let scope = json_io::text(&context.source()["scope_id"], "原来源范围")?;
        inventory_validate::objects(json_io::object(inventory, "接续库存")?, scope)?;
        let count = json_io::array(&inventory["objects"], "接续对象桶")?
            .iter()
            .map(|bucket| {
                json_io::array(&bucket["entries"], "接续对象条目").map(|entries| entries.len())
            })
            .sum::<Result<usize>>()?;
        require_total(count)?;
        let root = common::local_directory(
            &context.backend,
            &original.join("objects"),
            "原导出对象目录",
        )?;
        let held = Inputs::directory(&root)?;
        Ok(Self { root, held })
    }

    pub(super) fn original(&self, position: usize, token: &str) -> Option<PathBuf> {
        (position < SEALED).then(|| self.root.join(token))
    }

    pub(super) fn check(&self, count: usize) -> Result<()> {
        require_total(count)?;
        self.held.check()
    }
}

fn require_total(count: usize) -> Result<()> {
    if count != TOTAL {
        return Err("接续导出必须精确覆盖 256 项对象".into());
    }
    Ok(())
}

pub(super) fn copy_one(
    context: &Context,
    original: &Path,
    directory: &Path,
    bucket: &str,
    key: &str,
    expected: &Value,
    max_bytes: u64,
) -> Result<Value> {
    let backend = &context.backend;
    let source = context.source();
    let mut names = evidence::capture_names();
    names.insert("object.bin".into());
    common::local_directory(backend, original, "原对象证据目录")?;
    common::local_directory(backend, directory, "接续对象证据目录")?;
    let old_dir = Inputs::directory(original)?;
    let new_dir = Inputs::directory(directory)?;
    check_members(original, &names)?;
    let old = Inputs::open(names.iter().map(|name| original.join(name)))?;
    let value = verify_object_capture(backend, source, original, expected, max_bytes)?;
    if value["bucket"] != bucket || value["key"] != key {
        return Err("接续对象与原库存桶键不同".into());
    }
    let config = app_configuration::private_configuration(backend, &source["s3"]["configuration"])?;
    let secrets = [
        json_io::text(&config["access_key"], "对象访问标识")?,
        json_io::text(&config["secret_key"], "对象密钥")?,
    ];
    for name in &names {
        if name.ends_with(".json") {
            let proof = json_io::read(&original.join(name))?;
            if (name.ends_with(".diagnostic.json") && proof["stderr"] != "")
                || contains_secret(&proof, &secrets)
            {
                return Err("接续对象证明含非空诊断或私有凭据".into());
            }
        }
    }
    // 先复制正文和证明，最后才创建封口收据，任何失败都保留独立现场。
    let mut copied = Vec::new();
    for name in names
        .iter()
        .map(String::as_str)
        .filter(|name| *name != "capture.json")
        .chain(["capture.json"])
    {
        let target = directory.join(name);
        let digest = copy_file(&original.join(name), &target)?;
        copied.push((target, digest));
    }
    check_members(directory, &names)?;
    let new = Inputs::open(copied.iter().map(|(path, _)| path.clone()))?;
    for (path, expected_digest) in &copied {
        if digest::file(path)? != *expected_digest {
            return Err("接续对象副本与原件字节不同".into());
        }
    }
    let saved = verify_object_capture(backend, source, directory, expected, max_bytes)?;
    if saved != value {
        return Err("接续对象重算结果与原件不同".into());
    }
    old.check()?;
    new.check()?;
    check_members(original, &names)?;
    check_members(directory, &names)?;
    old_dir.check()?;
    new_dir.check()?;
    Ok(saved)
}

fn contains_secret(value: &Value, secrets: &[&str]) -> bool {
    let sensitive = |text: &str| secrets.iter().any(|secret| text.contains(*secret));
    match value {
        Value::Object(fields) => fields
            .iter()
            .any(|(name, item)| sensitive(name) || contains_secret(item, secrets)),
        Value::Array(items) => items.iter().any(|item| contains_secret(item, secrets)),
        Value::String(text) => sensitive(text),
        _ => false,
    }
}

fn copy_file(source: &Path, target: &Path) -> Result<digest::FileDigest> {
    let mut reader = digest::HashingIo::new(digest::open(source)?);
    let mut writer = fs::File::create_new(target)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_all()?;
    let (_, copied) = reader.finish();
    if digest::file(source)? != copied {
        return Err("接续对象复制时原件发生变化".into());
    }
    Ok(copied)
}

fn check_members(directory: &Path, names: &BTreeSet<String>) -> Result<()> {
    let mut missing = names.clone();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "对象证明文件名无效")?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if !missing.remove(&name)
            || !metadata.is_file()
            || digest::linked(&metadata)
            || common::link_count_for(&path, &metadata)? != 1
        {
            return Err("接续对象含额外成员、链接或非普通文件".into());
        }
    }
    if !missing.is_empty() {
        return Err("接续对象缺少正文或证明".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_copy_stops_before_the_interrupted_object() -> Result<()> {
        let directory = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let root = directory.path().to_path_buf();
        let prefix = Prefix {
            held: Inputs::directory(&root)?,
            root,
        };
        assert!(prefix.original(169, "sealed").is_some());
        assert!(prefix.original(170, "interrupted").is_none());
        assert_eq!(
            (0..256)
                .filter(|i| prefix.original(*i, "key").is_none())
                .count(),
            86
        );
        assert!(prefix.check(255).is_err());
        assert!(prefix.check(257).is_err());
        prefix.check(256)
    }

    #[test]
    fn retained_members_reject_links_missing_proofs_and_extra_files() -> Result<()> {
        let directory = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let root = directory.path();
        let mut names = evidence::capture_names();
        names.insert("object.bin".into());
        assert_eq!(names.len(), 39);
        for name in &names {
            fs::write(root.join(name), b"original")?;
        }
        check_members(root, &names)?;
        let body = root.join("object.bin");
        let capture = root.join("capture.json");
        assert!(copy_file(&body, &capture).is_err());
        assert_eq!(fs::read(&capture)?, b"original");
        fs::remove_file(&capture)?;
        assert!(check_members(root, &names).is_err());
        let copied = copy_file(&body, &capture)?;
        assert_eq!(copied, digest::file(&capture)?);
        check_members(root, &names)?;
        fs::remove_file(&capture)?;
        fs::hard_link(&body, &capture)?;
        assert!(check_members(root, &names).is_err());
        fs::remove_file(&capture)?;
        fs::write(&capture, b"original")?;
        fs::write(root.join("failure.json"), b"unexpected")?;
        assert!(check_members(root, &names).is_err());
        Ok(())
    }

    #[test]
    fn private_object_configuration_cannot_enter_retained_proofs() {
        let secrets = ["fixture-access", "fixture-secret"];
        for proof in [
            serde_json::json!({"Metadata":{"fixture-access":"value"}}),
            serde_json::json!({"nested":[{"message":"prefix fixture-secret"}]}),
        ] {
            assert!(contains_secret(&proof, &secrets));
        }
        assert!(!contains_secret(
            &serde_json::json!({"stderr":""}),
            &secrets
        ));
    }
}
