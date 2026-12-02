//! 回读跨尝试复用的数据库原件；原命令仍按各自记录目录校验。
use super::{
    BTreeMap, BTreeSet, Path, PathBuf, Result, Value, common, descriptor, digest, documents, fs,
};
use crate::{
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::target_verify::guard::Inputs,
        inputs::source_runtime::{RESUME_DIRECTORY, RETRY_DIRECTORY},
    },
};
use serde_json::json;

pub(super) const MANIFEST: &str = "before/databases/reused-prefix.json";
const KEYS: [&str; 4] = ["shared-control", "shared", "dedicated-a", "dedicated-b"];

pub(super) struct ReusedPrefix {
    old: PathBuf,
    original_directory_id: (u64, u64),
    originals: BTreeMap<String, PathBuf>,
    protected: Inputs,
}

impl ReusedPrefix {
    pub(super) fn open(directory: &Path, inputs: &[Value]) -> Result<Option<Self>> {
        let resume = directory
            .file_name()
            .is_some_and(|leaf| leaf == RESUME_DIRECTORY);
        let row = match (resume, inputs.iter().find(|row| row["path"] == MANIFEST)) {
            (false, None) => return Ok(None),
            (true, Some(row)) => row,
            _ => return Err("数据库跨尝试复用必须采用同代受管续采与前置清单".into()),
        };

        let manifest_path = directory.join(MANIFEST);
        let database = manifest_path.parent().ok_or("续采缺少数据库目录")?;
        let old = directory
            .parent()
            .ok_or("数据库续采缺少原代次目录")?
            .join(RETRY_DIRECTORY)
            .join("before/databases");
        validate_absolute_path(&old, LocalTestPathKind::ExistingDirectory)?;
        validate_absolute_path(database, LocalTestPathKind::ExistingDirectory)?;
        let original_directory_id = directory_identity(&old)?;
        if directory_identity(database)? == original_directory_id {
            return Err("数据库续采目录不能与原目录共享物理身份".into());
        }
        let manifest = documents::read(&manifest_path)?;
        let next = validate_manifest(&manifest, &old)?;
        let original_rows = documents::array(&manifest["originals"], "数据库复用原件集合")?;
        let inputs = index_inputs(inputs)?;
        let mut originals = BTreeMap::new();
        let mut protected = vec![manifest_path.clone()];
        for original in original_rows {
            admit_file(
                &old,
                database,
                original,
                &inputs,
                &mut originals,
                &mut protected,
            )?;
        }
        verify_profile(&manifest, next, &originals)?;
        let origin = Self {
            old,
            original_directory_id,
            originals,
            protected: Inputs::open(protected)?,
        };
        // 抓取保护句柄后，再对照父授权清单与同一原件的物理摘要及身份。
        if documents::read(&manifest_path)? != manifest {
            return Err("数据库复用清单在取得句柄时变化".into());
        }
        check_bound_member(&manifest_path, row)?;
        for original in original_rows {
            let path = Path::new(documents::text(&original["path"], "数据库复用原件路径")?);
            check_bound_member(path, original)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("数据库复用原件文件名无效")?;
            if name != "failure.json" {
                let input = copied_input(&inputs, name, original)?;
                check_bound_member(&database.join(name), input)?;
            }
        }
        verify_source_binding(database, &manifest)?;
        origin.check()?;
        Ok(Some(origin))
    }

    pub(super) fn physical_record(&self, directory: &Path, name: &str) -> PathBuf {
        name.strip_prefix("before/databases/")
            .and_then(|file| self.originals.get(file))
            .cloned()
            .unwrap_or_else(|| directory.join(name))
    }

    pub(super) fn check(&self) -> Result<()> {
        self.protected.check()?;
        if directory_identity(&self.old)? != self.original_directory_id {
            return Err("数据库复用原目录物理身份发生变化".into());
        }
        let mut current = BTreeSet::new();
        for entry in fs::read_dir(&self.old)?.take(self.originals.len() + 1) {
            current.insert(
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| "数据库复用原文件名无效")?,
            );
        }
        if current.iter().ne(self.originals.keys()) {
            return Err("数据库复用原目录成员在读回期间变化".into());
        }
        Ok(())
    }
}

fn validate_manifest<'a>(value: &'a Value, old: &Path) -> Result<Option<&'a str>> {
    documents::exact(
        value,
        &[
            "format_version",
            "kind",
            "directory",
            "binding_sha256",
            "originals",
            "completed_targets",
            "next_inventory",
        ],
        "数据库复用清单",
    )?;
    if value["format_version"] != 1
        || value["kind"] != "source-inventory-reused-prefix"
        || Path::new(documents::text(&value["directory"], "数据库复用原目录")?) != old
    {
        return Err("数据库复用清单没有绑定同代原恢复目录".into());
    }
    let count = value["completed_targets"]
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .filter(|count| (1..=KEYS.len()).contains(count))
        .ok_or("数据库复用清单封口目标数量无效")?;
    if value["next_inventory"].is_null() {
        return Ok(None);
    }
    let key = documents::text(&value["next_inventory"], "数据库下一目标库存")?;
    if KEYS.get(count) != Some(&key) {
        return Err("数据库复用下一库存必须紧邻原封口目标".into());
    }
    Ok(Some(key))
}

fn index_inputs(inputs: &[Value]) -> Result<BTreeMap<&str, &Value>> {
    inputs
        .iter()
        .map(|row| Ok((documents::text(&row["path"], "数据库复用保存路径")?, row)))
        .collect()
}

fn admit_file(
    old: &Path,
    database: &Path,
    row: &Value,
    inputs: &BTreeMap<&str, &Value>,
    originals: &mut BTreeMap<String, PathBuf>,
    protected: &mut Vec<PathBuf>,
) -> Result<()> {
    documents::exact(
        row,
        &["path", "bytes", "sha256", "identity"],
        "数据库复用原件",
    )?;
    let path = PathBuf::from(documents::text(&row["path"], "数据库复用原件路径")?);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("数据库复用原件文件名无效")?;
    if path != old.join(name) || originals.insert(name.to_owned(), path.clone()).is_some() {
        return Err("数据库复用原件路径越出原采集目录或重复".into());
    }
    check_bound_member(&path, row)?;
    protected.push(path.clone());
    if name == "failure.json" {
        if database.join(name).try_exists()? {
            return Err("数据库续采目录不能把原失败作为本次产物".into());
        }
        let failure = documents::read(&path)?;
        if failure
            != json!({"format_version":1,"status":"side_inventory_failed","stage":"inventory_before","error_type":"RustError","remote_writes":0,"target_ready":false,"clone_verified":false})
        {
            return Err("数据库复用缺少原库存采集阶段的精确只读失败".into());
        }
        return Ok(());
    }
    let copied = database.join(name);
    check_bound_member(&copied, copied_input(inputs, name, row)?)?;
    protected.push(copied);
    Ok(())
}

fn copied_input<'a>(
    inputs: &BTreeMap<&str, &'a Value>,
    name: &str,
    original: &Value,
) -> Result<&'a Value> {
    let relative = format!("before/databases/{name}");
    let input = *inputs
        .get(relative.as_str())
        .ok_or("数据库复用副本缺少授权前文件登记")?;
    if input["bytes"] != original["bytes"] || input["sha256"] != original["sha256"] {
        return Err("数据库复用副本与原件的摘要不同".into());
    }
    Ok(input)
}

fn check_bound_member(path: &Path, row: &Value) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || digest::linked(&metadata)
        || common::link_count_for(path, &metadata)? != 1
    {
        return Err("数据库复用证据必须是无链接的单个普通文件".into());
    }
    let binding = descriptor(path)?;
    if binding["bytes"] != row["bytes"] || binding["sha256"] != row["sha256"] {
        return Err("数据库复用证据文件内容变化".into());
    }
    if let Some(identity) = row.get("identity") {
        let (device, inode) = common::device_inode_for(path, &metadata)?;
        if *identity != json!([device, inode]) {
            return Err("数据库复用原件的物理身份变化".into());
        }
    }
    Ok(())
}

fn verify_profile(
    value: &Value,
    next: Option<&str>,
    originals: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    let completed = usize::try_from(
        value["completed_targets"]
            .as_u64()
            .ok_or("数据库复用封口数无效")?,
    )?;
    let raw = KEYS
        .iter()
        .take(completed)
        .copied()
        .chain(next)
        .map(|key| format!("before-target-{key}.json"))
        .collect::<BTreeSet<_>>();
    let pattern = regex::Regex::new(
        r"^(?:command-[a-f0-9]{32}\.json|mysql-(?:identity|ownership)-[a-f0-9]{32}\.(?:json|stdout))$",
    )?;
    let mut actual_raw = BTreeSet::new();
    let mut counts = [0; 5];
    for name in originals.keys() {
        if raw.contains(name) {
            actual_raw.insert(name.clone());
        } else if pattern.is_match(name) {
            let index = if name.starts_with("command-") {
                0
            } else {
                1 + usize::from(name.starts_with("mysql-ownership-")) * 2
                    + usize::from(name.ends_with(".stdout"))
            };
            counts[index] += 1;
        } else if !matches!(name.as_str(), "binding-before.json" | "failure.json") {
            return Err("数据库复用原目录有未知或未封口成员".into());
        }
    }
    if actual_raw != raw
        || counts
            != [
                8 + completed * 2 + usize::from(next.is_some()),
                4,
                4,
                4 + completed,
                4 + completed,
            ]
        || !originals.contains_key("failure.json")
        || !originals.contains_key("binding-before.json")
    {
        return Err("数据库复用原件集合与开场、封口及下一库存不一致".into());
    }
    Ok(())
}

fn verify_source_binding(database: &Path, manifest: &Value) -> Result<()> {
    let binding = documents::read(&database.join("binding-before.json"))?;
    if manifest["binding_sha256"] != digest::plan_hash(&binding)? {
        return Err("数据库复用清单与来源绑定 SHA 不同".into());
    }
    Ok(())
}

fn directory_identity(path: &Path) -> Result<(u64, u64)> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_dir() || digest::linked(&info) {
        return Err("数据库复用目录不是无链接普通目录".into());
    }
    common::device_inode_for(path, &info)
}
