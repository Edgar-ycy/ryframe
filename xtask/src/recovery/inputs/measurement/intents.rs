//! 独立测量接收已封口的写入证据。对象创建返回不能代替完整后像和实时校验。
use crate::{
    Result,
    recovery::{
        clone::native::{
            digest,
            lifecycle::manifest as paths,
            metadata,
            resources::common,
            s3::protocol::validate_key,
            target_verify::{database::evidence::mysql_client_arguments, guard::Inputs},
        },
        inputs::{
            document::{self, array, text},
            inventory,
        },
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const DATABASES: usize = 4;
const OBJECTS: usize = 256;

pub(super) fn verify(
    backend: &Path,
    plan: &Value,
    manifest: &Value,
    backup_root: &Path,
    execution_root: &Path,
) -> Result<Value> {
    inspect(
        backend,
        plan,
        manifest,
        backup_root,
        execution_root,
        Mode::Complete,
    )
}

#[derive(Clone, Copy)]
pub(in crate::recovery) struct InterruptedBindings<'a> {
    pub(in crate::recovery) failed: &'a Value,
    pub(in crate::recovery) reconciliation_intent: &'a Value,
    pub(in crate::recovery) reconciliation_diagnostic: &'a Value,
}

pub(in crate::recovery) fn interrupted(
    backend: &Path,
    plan: &Value,
    manifest: &Value,
    backup_root: &Path,
    execution_root: &Path,
    bindings: InterruptedBindings<'_>,
) -> Result<Value> {
    inspect(
        backend,
        plan,
        manifest,
        backup_root,
        execution_root,
        Mode::Interrupted(bindings),
    )
}

const INTERRUPTED_COUNT: usize = 39;

#[derive(Clone, Copy)]
enum Mode<'a> {
    Complete,
    Interrupted(InterruptedBindings<'a>),
}

impl Mode<'_> {
    fn count(self) -> usize {
        match self {
            Self::Complete => OBJECTS,
            Self::Interrupted(_) => INTERRUPTED_COUNT,
        }
    }
}

fn inspect(
    backend: &Path,
    plan: &Value,
    manifest: &Value,
    backup_root: &Path,
    execution_root: &Path,
    mode: Mode<'_>,
) -> Result<Value> {
    inventory::validate(plan, manifest)?;
    let scope = text(&plan["target"]["scope_id"], "测量范围")?;
    common::scope_id(scope)?;
    if plan["target_side"] != "candidate"
        || plan["source"]["scope_id"] == scope
        || !execution_root.is_absolute()
    {
        return Err("测量写入来源、目标侧或执行根无效".into());
    }
    let work = common::local_directory(
        backend,
        Path::new(text(&plan["work_dir"], "测量工作目录")?),
        "测量工作目录",
    )?;
    let directory = Inputs::directory(&work)?;
    let path = work.join("restore-candidate.json");
    let receipt_guard = if matches!(mode, Mode::Interrupted(_)) {
        common::common_file(backend, &path, "原失败收据")?;
        Some(Inputs::open([path.clone()])?)
    } else {
        None
    };
    let receipt = document::read(&path, backend, "外部复制")?;
    let completed = &receipt.value;
    let terminal = match mode {
        Mode::Complete => {
            completed["status"] == "completed"
                && completed["result"]["status"] == "external_copy_completed"
        }
        Mode::Interrupted(bindings) => {
            require_bound(backend, &receipt, bindings.failed)?;
            document::exact(
                completed,
                &[
                    "backup_receipt",
                    "begin_receipt",
                    "command",
                    "completed_at",
                    "failure",
                    "plan_sha256",
                    "record",
                    "resource_images",
                    "runtime_registration",
                    "started_at",
                    "status",
                    "target_plan",
                    "target_side",
                ],
                "中断收据",
            )?;
            document::exact(&completed["resource_images"], &["before"], "中断前像")?;
            document::binding_shape(&completed["resource_images"]["before"], "原始前像")?;
            completed["status"] == "failed"
                && completed["failure"]
                    == json!({"error_type":"ReferenceRestoreFailure","message":"参考恢复未完成；保留原输入、写入诊断和资源像，禁止覆盖或自动重放"})
        }
    };
    if !terminal
        || completed["command"] != "restore"
        || completed["target_side"] != "candidate"
        || completed["plan_sha256"] != digest::plan_hash(plan)?
    {
        return Err("必须绑定同一计划和指定外部复制终态".into());
    }
    let record = document::binding_shape(&completed["record"], "原运行记录")?;
    let running = record
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("原运行记录缺少名称")?;
    if record.path.parent() != Some(work.as_path()) {
        return Err("原运行记录越界".into());
    }
    let names = members(&work, running, mode)?;
    let running_record = if matches!(mode, Mode::Interrupted(_)) {
        Some(document::bound_file(backend, &completed["record"], "原运行记录")?.1)
    } else {
        None
    };
    let held = Inputs::open(names.iter().map(|name| work.join(name)))?;
    let (mut expected, order) = expected(backend, plan, manifest, backup_root, execution_root)?;
    let interrupted = match mode {
        Mode::Interrupted(bindings) => Some((restrict_prefix(&mut expected, &order)?, bindings)),
        Mode::Complete => None,
    };
    let bindings = pair_all(backend, &work, &names, &mut expected, interrupted)?;
    held.check()?;
    directory.check()?;
    receipt.assert_unchanged()?;
    if let Some(guard) = receipt_guard {
        guard.check()?;
    }
    if let Some(record) = running_record {
        record.assert_unchanged()?;
    }
    if members(&work, running, mode)? != names {
        return Err("测量写入现场成员变化".into());
    }
    let mut summary = json!({"databases":DATABASES,"objects":mode.count(),"execution_root_sha256":document::hash(&json!(execution_root))?,"bindings":bindings});
    if matches!(mode, Mode::Interrupted(_)) {
        summary["created_unverified"] = json!(INTERRUPTED_COUNT - 1);
        summary["needs_reconciliation"] = json!(1);
        summary["without_intent"] = json!(OBJECTS - INTERRUPTED_COUNT);
    }
    Ok(summary)
}

fn members(work: &Path, running: &str, mode: Mode<'_>) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut fixed = BTreeSet::from(["reference-owner.json", "restore-candidate.json", running]);
    let mut directories = BTreeSet::from([
        "restore-begin-candidate",
        "restore-candidate-before",
        "restore-candidate-after",
    ]);
    if matches!(mode, Mode::Interrupted(_)) {
        directories.remove("restore-candidate-after");
    }
    for entry in fs::read_dir(work)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "写入证据名称无效")?;
        let info = fs::symlink_metadata(entry.path())?;
        if document::linked(&info) {
            return Err("写入证据不得链接".into());
        }
        if info.is_dir() && directories.remove(name.as_str()) {
            continue;
        }
        if !info.is_file() {
            return Err("外部恢复存在未知目录或特殊文件".into());
        }
        if fixed.remove(name.as_str()) {
            continue;
        }
        if !names.insert(name) {
            return Err("写入证据名称重复".into());
        }
    }
    if !fixed.is_empty() || !directories.is_empty() || names.len() != 2 * (DATABASES + mode.count())
    {
        return Err("外部写入证据缺失或存在额外文件".into());
    }
    Ok(names)
}

type Key = (String, String);
type Expected = BTreeMap<Key, Value>;

pub(in crate::recovery::inputs) fn expected(
    backend: &Path,
    plan: &Value,
    manifest: &Value,
    root: &Path,
    execution: &Path,
) -> Result<(Expected, Vec<Key>)> {
    let mut order = Vec::new();
    let root = common::local_directory(backend, root, "正式备份根")?;
    let mut artifacts = BTreeMap::new();
    for row in array(&manifest["artifacts"], "备份产物")? {
        if artifacts
            .insert(text(&row["relative_path"], "产物路径")?, row)
            .is_some()
        {
            return Err("备份产物路径重复".into());
        }
    }
    let artifact = |file: &str, resource: &str| -> Result<Value> {
        let row = artifacts.get(file).ok_or("写入缺少原产物")?;
        if row["resource"] != resource {
            return Err("写入产物资源越界".into());
        }
        let binding = json!({"path":digest::safe_file(&root,file)?,"bytes":row["bytes"],"sha256":row["sha256"]});
        document::binding_shape(&binding, "原产物")?;
        Ok(binding)
    };
    let mut result = BTreeMap::new();
    let databases = array(&plan["target"]["databases"], "物理目标")?;
    let mut physical = BTreeSet::new();
    for row in array(&manifest["databases"], "原库")? {
        let key = text(&row["key"], "库键")?;
        let db = databases
            .iter()
            .find(|v| v["key"] == key)
            .ok_or("目标库缺失")?;
        let uuid = text(&db["server_uuid"], "物理实例")?;
        if !physical.insert((uuid, text(&db["database"], "物理库")?.to_lowercase())) {
            return Err("目标物理库重复".into());
        }
        let relative = format!("databases/{key}.sql");
        let tables = array(&row["tables"], "原表集合")?
            .iter()
            .map(|r| &r["table"])
            .collect::<Vec<_>>();
        let value = json!({"format_version":1,"kind":"restore-reference-mysql-intent","target_key":key,
            "target_database":db["database"],"target_server_uuid":uuid,"relative":relative,"tables":tables,
            "artifact":artifact(&relative,&format!("db:{key}"))?,"mysql":plan["tools"]["mysql"],
            "arguments":mysql_client_arguments(db)?,"execution_root":execution,"automatic_retry_permitted":false,"output_policy":"status_only"});
        let id = (String::new(), key.to_owned());
        order.push(id.clone());
        result.insert(id, value);
    }
    if databases.len() != DATABASES || result.len() != DATABASES {
        return Err("测量必须覆盖四个数据库".into());
    }
    let scope = text(&plan["target"]["scope_id"], "测量范围")?;
    for bucket in array(&manifest["objects"], "原桶")? {
        let name = text(&bucket["bucket"], "桶")?;
        let resource = format!("objects:{name}");
        let binding = artifact(&format!("objects/{name}/index.json"), &resource)?;
        let (_, index) = document::bound_file(backend, &binding, "对象索引")?;
        let entries = array(&index.value["entries"], "原始对象索引")?;
        let objects = array(&bucket["entries"], "正式对象")?;
        if entries.len() != objects.len() {
            return Err("对象索引数量不符".into());
        }
        for entry in entries {
            let source = text(&entry["key"], "原始对象键")?;
            let original = objects
                .iter()
                .find(|v| v["key"] == source)
                .ok_or("未登记对象")?;
            let key = target_key(scope, bucket, source)?;
            let relative = format!(
                "objects/{name}/{}.bin",
                hex::encode(Sha256::digest(source.as_bytes()))
            );
            let file = artifact(&relative, &resource)?;
            if entry["file"] != relative
                || ["bytes", "sha256"]
                    .into_iter()
                    .any(|k| entry[k] != original[k] || file[k] != original[k])
            {
                return Err("对象来源与原索引、产物或清单不同".into());
            }
            let metadata = metadata::copy(
                &json!({"ContentType":text(&entry["content_type"],"对象类型")?,
                "CacheControl":null,"ContentDisposition":null,"ContentEncoding":null,"ContentLanguage":null,
                "Expires":null,"WebsiteRedirectLocation":null,"Metadata":{}}),
            )?;
            let s3 = &plan["target"]["s3"];
            let value = json!({"format_version":1,"kind":"ryframe-native-s3-put-if-absent-intent","transport":"rust-s3-sigv4",
                "scope_id":scope,"endpoint":s3["endpoint"],"region":s3["region"],"bucket":name,"key":key,
                "source":file["path"],"expected":{"bytes":file["bytes"],"sha256":file["sha256"]},"metadata":metadata});
            let id = (name.to_owned(), key);
            order.push(id.clone());
            if result.insert(id, value).is_some() {
                return Err("目标对象重复".into());
            }
        }
        index.assert_unchanged()?;
    }
    if result.len() != DATABASES + OBJECTS {
        return Err("测量对象必须恰好为 256 个".into());
    }
    Ok((result, order))
}

fn restrict_prefix<'a>(expected: &mut Expected, order: &'a [Key]) -> Result<&'a [Key]> {
    if order.len() != DATABASES + OBJECTS || expected.len() != order.len() {
        return Err("原写入清单不完整".into());
    }
    let (prefix, absent) = order.split_at(DATABASES + INTERRUPTED_COUNT);
    for key in absent {
        expected.remove(key).ok_or("原写入任务次序有重复")?;
    }
    Ok(prefix)
}

fn target_key(scope: &str, bucket: &Value, source: &str) -> Result<String> {
    let prefix = text(&bucket["prefix"], "原对象范围")?;
    let suffix = source.strip_prefix(prefix).ok_or("原对象越界")?;
    let key = format!("{scope}/{suffix}");
    validate_key(scope, &key, false)?;
    Ok(key)
}

// 按文件名稳定排序。先核全体配对，再读取固定成员，不跟随诊断中自报的路径。
fn pair_all(
    backend: &Path,
    work: &Path,
    names: &BTreeSet<String>,
    expected: &mut Expected,
    prefix: Option<(&[Key], InterruptedBindings<'_>)>,
) -> Result<Vec<Value>> {
    let mut tokens = BTreeSet::new();
    let mut bindings = Vec::new();
    for name in names {
        if name.ends_with(".diagnostic.json") {
            continue;
        }
        let (stem, db, token) = parse_name(name)?;
        let diagnostic_name = format!("{stem}.diagnostic.json");
        if !tokens.insert(token) || !names.contains(&diagnostic_name) {
            return Err("写入标识重复或缺少固定配对".into());
        }
        let intent = document::read(&work.join(name), backend, "写入意图")?;
        let diagnostic = document::read(&work.join(diagnostic_name), backend, "写入终态")?;
        let key = match db {
            Some(key) => (String::new(), key.to_owned()),
            None => {
                let bucket = text(&intent.value["bucket"], "写入桶")?;
                if bucket.is_empty() {
                    return Err("写入桶为空".into());
                }
                (
                    bucket.to_owned(),
                    text(&intent.value["key"], "写入键")?.to_owned(),
                )
            }
        };
        let original = expected.remove(&key).ok_or("写入证据重复或目标未登记")?;
        if intent.value != original {
            return Err("写入意图与登记的原件、范围或物理目标不同".into());
        }
        let terminal = if db.is_some() {
            json!({"format_version":1,"kind":"restore-reference-mysql-diagnostic",
                "intent":{"path":paths::path_text(&intent.path,"SQL 写入意图")?,"bytes":intent.raw.len(),"sha256":intent.sha256()},
                "returncode":0,"error_type":null,"status":"exited_zero","remote_write_may_have_occurred":true,
                "automatic_retry_permitted":false,"output_policy":"status_only"})
        } else if let Some((order, bindings)) = prefix
            && order.last() == Some(&key)
        {
            require_bound(backend, &intent, bindings.reconciliation_intent)?;
            require_bound(backend, &diagnostic, bindings.reconciliation_diagnostic)?;
            json!({"format_version":1,"request_file":intent.path,"outcome":"needs_reconciliation",
                "returncode":null,"error_type":"PostWriteBindingChanged","remote_write_may_have_occurred":true,"automatic_retry_permitted":false})
        } else {
            json!({"format_version":1,"request_file":intent.path,"outcome":"created_unverified",
                "returncode":null,"error_type":null,"remote_write_may_have_occurred":true,"automatic_retry_permitted":false})
        };
        if diagnostic.value != terminal {
            return Err("外部写入缺少同一意图的明确终态，禁止自动重放".into());
        }
        let ordinal = match prefix {
            Some((order, _)) => order
                .iter()
                .position(|current| current == &key)
                .ok_or("写入位置越过原中断点")?,
            None => bindings.len(),
        };
        bindings.push((
            ordinal,
            json!({"intent_sha256":intent.sha256(),"diagnostic_sha256":diagnostic.sha256()}),
        ));
    }
    if !expected.is_empty() || names.len() != bindings.len() * 2 {
        return Err("写入配对未完整覆盖计划或存在孤立诊断".into());
    }
    bindings.sort_unstable_by_key(|(ordinal, _)| *ordinal);
    Ok(bindings.into_iter().map(|(_, value)| value).collect())
}

fn require_bound(backend: &Path, file: &document::Document, descriptor: &Value) -> Result<()> {
    let original = document::binding_shape(descriptor, "中断原件")?;
    if original.path != file.path
        || original.bytes != file.raw.len() as u64
        || original.sha256 != file.sha256()
        || !crate::local_test_path::same_local_test_file(backend, &original.path, &file.path)?
    {
        return Err("中断原件与本次工作目录中的证据不匹配".into());
    }
    Ok(())
}

pub(super) fn parse_name(name: &str) -> Result<(&str, Option<&str>, uuid::Uuid)> {
    let (stem, db, token) = if let Some(stem) = name.strip_suffix(".intent.json") {
        let (key, token) = stem
            .strip_prefix("restore-mysql-")
            .and_then(|s| s.rsplit_once('-'))
            .ok_or("SQL 意图名称无效")?;
        (stem, Some(key), token)
    } else {
        let stem = name.strip_suffix(".json").ok_or("外部写入成员异常")?;
        (
            stem,
            None,
            stem.strip_prefix("object-create-").ok_or("未知写入类型")?,
        )
    };
    let id = uuid::Uuid::parse_str(token)?;
    if id.get_version_num() != 4
        || id.get_variant() != uuid::Variant::RFC4122
        || id.simple().to_string() != token
    {
        return Err("写入标识必须为原始随机 UUID".into());
    }
    Ok((stem, db, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_intents_interrupted_requires_same_path_bytes_and_digest() -> Result<()> {
        let backend = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let dir = backend.path().join(".local-tests/proofs");
        fs::create_dir_all(&dir)?;
        let path = dir.join("intent.json");
        let other = dir.join("other.json");
        fs::write(&path, b"{}")?;
        fs::write(&other, b"{}")?;
        let file = document::read(&path, backend.path(), "测试意图")?;
        let bound = document::binding(&file);
        require_bound(backend.path(), &file, &bound)?;
        for (field, wrong) in [
            ("path", json!(other)),
            ("bytes", json!(3)),
            ("sha256", json!("0".repeat(64))),
        ] {
            let mut changed = bound.clone();
            changed[field] = wrong;
            assert!(require_bound(backend.path(), &file, &changed).is_err());
        }
        Ok(())
    }

    #[test]
    fn measurement_intents_interrupted_keeps_only_the_exact_index_prefix() -> Result<()> {
        let order: Vec<_> = (0..DATABASES)
            .map(|i| (String::new(), format!("db-{i}")))
            .chain((0..OBJECTS).map(|i| ("uploads".to_string(), format!("dst/{i}"))))
            .collect();
        let mut expected: Expected = order.iter().cloned().map(|k| (k, Value::Null)).collect();
        let prefix = restrict_prefix(&mut expected, &order)?;
        assert_eq!(expected.len(), 43);
        assert_eq!(prefix.last(), Some(&("uploads".into(), "dst/38".into())));
        assert!(prefix.iter().all(|item| expected.contains_key(item)));
        assert!(!expected.contains_key(&("uploads".into(), "dst/39".into())));
        Ok(())
    }

    #[test]
    fn measurement_intents_require_exact_scope_and_filenames() -> Result<()> {
        let bucket = json!({"prefix":"src/"});
        assert_eq!(target_key("dst", &bucket, "src/a/b")?, "dst/a/b");
        for key in ["dst/a", "src/../a", "src/.ryframe-owner"] {
            assert!(target_key("dst", &bucket, key).is_err());
        }
        let token = "123456781234423482341234567890ab";
        assert_eq!(
            parse_name(&format!("restore-mysql-shared-control-{token}.intent.json"))?.1,
            Some("shared-control")
        );
        for file in [
            format!("object-create-{token}.tmp"),
            format!("unknown-{token}.json"),
            "object-create-00000000000000000000000000000000.json".into(),
        ] {
            assert!(parse_name(&file).is_err());
        }
        Ok(())
    }

    #[test]
    fn measurement_intents_require_matching_final_pairs() -> Result<()> {
        let backend = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let work = backend.path().join(".local-tests/work");
        fs::create_dir_all(&work)?;
        let obj = "object-create-123456781234423482341234567890ab";
        let sql = "restore-mysql-shared-control-123456781234423482341234567890ac";
        let create = work.join(format!("{obj}.json"));
        let database = work.join(format!("{sql}.intent.json"));
        let put = work.join(format!("{obj}.diagnostic.json"));
        let exit = work.join(format!("{sql}.diagnostic.json"));
        let object = json!({"bucket":"uploads","key":"dst/file","scope_id":"dst"});
        let intent = json!({"target_server_uuid":"server","automatic_retry_permitted":false});
        fs::write(&create, serde_json::to_vec(&object)?)?;
        fs::write(&database, serde_json::to_vec(&intent)?)?;
        let created = json!({"format_version":1,"request_file":create,"outcome":"created_unverified","returncode":null,
            "error_type":null,"remote_write_may_have_occurred":true,"automatic_retry_permitted":false});
        let success = json!({"format_version":1,"kind":"restore-reference-mysql-diagnostic","intent":common::binding(&database)?,
            "returncode":0,"error_type":null,"status":"exited_zero","remote_write_may_have_occurred":true,
            "automatic_retry_permitted":false,"output_policy":"status_only"});
        let expected = Expected::from([
            (("uploads".into(), "dst/file".into()), object.clone()),
            ((String::new(), "shared-control".into()), intent.clone()),
        ]);
        let names = BTreeSet::from([
            format!("{obj}.json"),
            format!("{obj}.diagnostic.json"),
            format!("{sql}.intent.json"),
            format!("{sql}.diagnostic.json"),
        ]);
        let check = |files: &BTreeSet<String>| {
            pair_all(backend.path(), &work, files, &mut expected.clone(), None)
        };
        fs::write(&exit, serde_json::to_vec(&success)?)?;
        fs::write(&put, serde_json::to_vec(&created)?)?;
        let result = check(&names)?;
        assert_eq!(result.len(), 2);
        assert!(!json!(result).to_string().contains("dst/file"));
        let mut missing = names.clone();
        missing.remove(&format!("{obj}.diagnostic.json"));
        assert!(check(&missing).is_err());
        let mut extra = names.clone();
        extra.insert("unknown.diagnostic.json".into());
        assert!(check(&extra).is_err());
        for (file, original, field, invalid) in [
            (&put, &created, "outcome", json!("needs_reconciliation")),
            (
                &put,
                &created,
                "error_type",
                json!("WriteResultNotRecorded"),
            ),
            (
                &put,
                &created,
                "request_file",
                json!(backend.path().join("foreign.json")),
            ),
            (&put, &created, "automatic_retry_permitted", json!(true)),
            (&exit, &success, "returncode", json!(1)),
            (&exit, &success, "status", json!("pending")),
            (&exit, &success, "intent", json!({})),
            (&create, &object, "key", json!("src/file")),
            (&create, &object, "bucket", json!("foreign")),
            (&create, &object, "scope_id", json!("src")),
            (&database, &intent, "target_server_uuid", json!("other")),
        ] {
            let mut wrong = original.clone();
            wrong[field] = invalid;
            fs::write(file, serde_json::to_vec(&wrong)?)?;
            assert!(check(&names).is_err(), "{field}");
            fs::write(file, serde_json::to_vec(original)?)?;
        }
        Ok(())
    }
}
