//! 后继审阅只证明原 STOP、备份与失败目标的文件血缘，不授权初始化。
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            digest,
            input::BUCKETS,
            target_verify::{
                guard::Inputs,
                input::request_review::{self, Kind},
            },
        },
        inputs::{
            backup::direct,
            document::{self, Document},
        },
    },
};

pub(in crate::recovery::fixture_control) struct VerifiedOrigin {
    pub(in crate::recovery::fixture_control) original: Value,
    pub(in crate::recovery::fixture_control) measurement: Value,
    pub(in crate::recovery::fixture_control) original_review: Value,
    pub(in crate::recovery::fixture_control) measurement_review: Value,
    pub(in crate::recovery::fixture_control) failed_output: Value,
    pub(in crate::recovery::fixture_control) old_work: PathBuf,
    pub(in crate::recovery::fixture_control) relation: Value,
    pub(in crate::recovery::fixture_control) relation_binding: Value,
    originals: Inputs,
    directory: Inputs,
    members: BTreeSet<PathBuf>,
}

impl VerifiedOrigin {
    pub(in crate::recovery::fixture_control) fn check(&self) -> Result<()> {
        self.directory.check()?;
        check_finished_work(&self.old_work)?;
        if diagnostic_paths(&self.old_work)? != self.members {
            return Err("原失败工作目录的写入证据集合发生变化".into());
        }
        self.originals.check()
    }
}

pub(in crate::recovery::fixture_control) fn verify(
    backend: &Path,
    original_review: &Path,
    failed_output: &Path,
    measurement_review: &Path,
) -> Result<VerifiedOrigin> {
    let original = canonical_document(backend, original_review, "原正式候选审阅")?;
    let measurement = canonical_document(backend, measurement_review, "独立测量审阅")?;
    if Kind::read(&original.value)? != Kind::CandidateRecovery
        || Kind::read(&measurement.value)? != Kind::B1RuntimeMeasurement
    {
        return Err("后继候选须绑定原正式审阅与独立测量审阅".into());
    }
    request_review::validate(&original.value)?;
    request_review::validate(&measurement.value)?;
    let failed = canonical_document(backend, failed_output, "原外部复制失败收据")?;
    let old_work = failed.path.parent().ok_or("缺少失败工作目录")?.to_owned();
    validate_local_test_path(&old_work, backend, LocalTestPathKind::ExistingDirectory)?;
    let directory = Inputs::directory(&old_work)?;
    check_finished_work(&old_work)?;
    check_failure(&failed)?;
    let mut files = Vec::new();
    let candidate = &original.value["scopes"]["candidate"];
    let (expected, relation, relation_binding) =
        check_origin(backend, &original, &failed, &old_work, &mut files)?;
    let members = diagnostic_paths(&old_work)?;
    check_intents(backend, candidate, &members, &expected, &mut files)?;
    files.extend([original.clone(), measurement.clone(), failed.clone()]);
    let originals = Inputs::open(files.iter().map(|doc| doc.path.clone()))?;
    for file in &files {
        file.assert_unchanged()?;
    }
    let verified = VerifiedOrigin {
        original_review: document::binding(&original),
        measurement_review: document::binding(&measurement),
        failed_output: document::binding(&failed),
        original: original.value,
        measurement: measurement.value,
        relation,
        relation_binding,
        old_work,
        originals,
        directory,
        members,
    };
    verified.check()?;
    Ok(verified)
}

fn canonical_document(backend: &Path, path: &Path, label: &str) -> Result<Document> {
    validate_local_test_path(path, backend, LocalTestPathKind::ExistingFile)?;
    document::read(
        &super::super::portable_path(&path.canonicalize()?),
        backend,
        label,
    )
}

fn check_failure(doc: &Document) -> Result<()> {
    let value = &doc.value;
    let images = document::object(&value["resource_images"], "原恢复资源像")?;
    if doc.path.file_name().and_then(|name| name.to_str()) != Some("restore-candidate.json")
        || value["command"] != "restore"
        || value["target_side"] != "candidate"
        || value["status"] != "failed"
        || value["failure"]["error_type"] != "ReferenceRestoreFailure"
        || value.get("result").is_some()
        || images.len() != 1
        || !images.contains_key("before")
    {
        return Err("仅接受已经退出且只记录原前像的候选复制失败收据".into());
    }
    let start = crate::recovery::inputs::domain::timestamp(&value["started_at"], "复制开始时间")?;
    let end = crate::recovery::inputs::domain::timestamp(&value["completed_at"], "复制结束时间")?;
    if end < start {
        return Err("复制失败时间早于开始时间".into());
    }
    Ok(())
}

fn check_origin(
    backend: &Path,
    original: &Document,
    failed: &Document,
    work: &Path,
    files: &mut Vec<Document>,
) -> Result<(Vec<ObjectKey>, Value, Value)> {
    let failure = &failed.value;
    let target = bound(backend, &failure["target_plan"], "原目标计划")?;
    let running = bound(backend, &failure["record"], "原 Running")?;
    let begin = bound(backend, &failure["begin_receipt"], "原开始登记")?;
    let registration = bound(backend, &failure["runtime_registration"], "原运行登记")?;
    let reference = bound(backend, &registration.value["reference_plan"], "原参考计划")?;
    let backup = bound(backend, &failure["backup_receipt"], "原正式备份")?;
    let before = bound(backend, &failure["resource_images"]["before"], "原完整前像")?;
    let plan = &reference.value["reference_plan"];
    if registration.value["target_plan"] != failure["target_plan"]
        || target.value["backup_receipt"] != failure["backup_receipt"]
        || running.value["status"] != "running"
        || running.value["plan"] != target.value["product_plan"]
        || running.path.parent() != Some(work)
        || !begin.path.starts_with(work)
        || Path::new(document::text(&plan["work_dir"], "原参考工作目录")?) != work
        || failure["plan_sha256"] != digest::plan_hash(plan)?
        || before.value["matches_expected"] != true
        || before.value["target_plan"] != failure["target_plan"]
        || before.path != work.join("restore-candidate-before/image.json")
    {
        return Err("原复制失败的产品登记、目标、工作目录或前像不一致".into());
    }
    let export = &backup.value["result"]["source_export"];
    if !direct::is_direct(export) || reference.value["source_export"] != *export {
        return Err("原正式备份与停止来源不一致".into());
    }
    let stopped = bound(backend, &export["source_generation"], "原正式 STOP")?;
    let admission = bound(backend, &stopped.value["candidate_admission"], "原种子准入")?;
    let result = bound(backend, &export["result"], "原已发布导出")?;
    let arm = bound(backend, &target.value["arm_input"], "原候选 ARM")?;
    let arm_request = bound(backend, &arm.value["request"], "原候选 ARM 请求")?;
    let relation = bound(
        backend,
        &arm_request.value["direct_relationship"],
        "原直建候选关系",
    )?;
    let mut reviewed = document::binding(original);
    reviewed["canonical_sha256"] = json!(digest::plan_hash(&original.value)?);
    if stopped.value["status"] != "candidate_direct_source_stopped"
        || stopped.value["remote_writes"] != 0
        || admission.value["admission"]["review"] != reviewed
        || admission.value["admission"]["scope_id"] != original.value["scopes"]["seed"]["scope_id"]
        || result.value["source_generation"] != export["source_generation"]
        || arm_request.value["independent_b1_review"] != reviewed
        || arm_request.value["source_export"] != *export
        || relation.value["review"] != reviewed
        || relation.value["source_export"] != *export
        || running.value["plan"]["scope_id"] != original.value["scopes"]["candidate"]["scope_id"]
    {
        return Err("原 STOP、种子、正式备份或旧候选没有绑定同一份审阅".into());
    }
    let expected = ordered_object_keys(backend, &backup, plan, &original.value, files)?;
    let original_relation = relation.value.clone();
    let relation_binding = document::binding(&relation);
    files.extend([
        target,
        running,
        begin,
        registration,
        reference,
        backup,
        before,
        stopped,
        admission,
        result,
        arm,
        arm_request,
        relation,
    ]);
    Ok((expected, original_relation, relation_binding))
}

type ObjectKey = (String, String);

fn ordered_object_keys(
    backend: &Path,
    backup: &Document,
    plan: &Value,
    review: &Value,
    files: &mut Vec<Document>,
) -> Result<Vec<ObjectKey>> {
    let result = &backup.value["result"];
    let root = Path::new(document::text(&result["backup_root"], "原备份根目录")?);
    let manifest = bound(backend, &result["manifest"], "原备份清单")?;
    if manifest.path != root.join("manifest.json") {
        return Err("原备份清单不在已登记根目录".into());
    }
    let source = ryframe_config::ResourceScopeId::parse(document::text(
        &plan["source"]["scope_id"],
        "参考计划来源范围",
    )?)?
    .object_prefix();
    let candidate = ryframe_config::ResourceScopeId::parse(document::text(
        &review["scopes"]["candidate"]["scope_id"],
        "原候选范围",
    )?)?
    .object_prefix();
    let mut keys = Vec::new();
    let mut buckets = BTreeSet::new();
    for group in document::array(&manifest.value["objects"], "原备份五桶清单")? {
        let bucket = document::text(&group["bucket"], "原备份对象桶")?;
        if !BUCKETS.contains(&bucket) || !buckets.insert(bucket) || group["prefix"] != source {
            return Err("原备份对象桶或来源范围不一致".into());
        }
        let relative = format!("objects/{bucket}/index.json");
        let resource = format!("objects:{bucket}");
        let mut bindings = document::array(&manifest.value["artifacts"], "原备份文件清单")?
            .iter()
            .filter(|entry| entry["relative_path"] == relative);
        let binding = bindings.next().ok_or("原备份缺少对象索引绑定")?;
        let index = document::read(&root.join(&relative), backend, "原对象索引")?;
        if bindings.next().is_some()
            || binding["resource"] != resource
            || binding["bytes"].as_u64() != Some(index.raw.len() as u64)
            || binding["sha256"] != index.sha256()
        {
            return Err("原备份对象索引摘要或归属不一致".into());
        }
        let mut inventory = BTreeMap::new();
        for entry in document::array(&group["entries"], "原备份对象库存")? {
            let key = document::text(&entry["key"], "原备份库存对象键")?;
            if inventory.insert(key, entry).is_some() {
                return Err("原备份库存对象键重复".into());
            }
        }
        for entry in document::array(&index.value["entries"], "原对象索引条目")? {
            let key = document::text(&entry["key"], "原备份索引对象键")?;
            let original = inventory.remove(key).ok_or("原对象索引与库存不匹配")?;
            if entry["bytes"] != original["bytes"] || entry["sha256"] != original["sha256"] {
                return Err("原对象索引与库存内容不匹配".into());
            }
            let suffix = key
                .strip_prefix(source.as_str())
                .filter(|suffix| !suffix.is_empty())
                .ok_or("原对象键不属于来源范围")?;
            keys.push((bucket.to_owned(), format!("{candidate}{suffix}")));
        }
        if !inventory.is_empty() {
            return Err("原对象索引缺少库存条目".into());
        }
        files.push(index);
    }
    if buckets.len() != BUCKETS.len() {
        return Err("原备份对象桶清单不完整".into());
    }
    files.push(manifest);
    Ok(keys)
}

fn bound(backend: &Path, value: &Value, label: &str) -> Result<Document> {
    Ok(document::bound_file(backend, value, label)?.1)
}

fn check_finished_work(work: &Path) -> Result<()> {
    match fs::symlink_metadata(work.join(".reference-lock")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err("原恢复工作目录仍有锁或无法确认释放".into()),
    }
}

fn diagnostic_paths(work: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    for item in fs::read_dir(work)? {
        let path = item?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("诊断文件名无效")?;
        if name.ends_with(".pending") || name.ends_with(".tmp") {
            return Err("原失败工作目录仍有未封口文件".into());
        }
        if name.starts_with("object-create-") || name.starts_with("restore-mysql-") {
            paths.insert(path);
        }
    }
    Ok(paths)
}

fn check_intents(
    backend: &Path,
    candidate: &Value,
    members: &BTreeSet<PathBuf>,
    expected: &[ObjectKey],
    files: &mut Vec<Document>,
) -> Result<()> {
    let scope = ryframe_config::ResourceScopeId::parse(document::text(
        &candidate["scope_id"],
        "原候选范围",
    )?)?;
    let mut remaining = members.clone();
    let mut outcomes = BTreeMap::new();
    let mut database_keys = BTreeSet::new();
    let prefix = scope.object_prefix();
    for path in members {
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".diagnostic.json"))
        else {
            continue;
        };
        let receipt = document::read(path, backend, "原写入诊断")?;
        let sql = name.starts_with("restore-mysql-");
        let suffix = if sql { "intent.json" } else { "json" };
        let selected = path.with_file_name(format!("{name}.{suffix}"));
        let intent = if sql {
            bound(backend, &receipt.value["intent"], "原 SQL 意图")?
        } else {
            let value = Path::new(document::text(
                &receipt.value["request_file"],
                "原对象意图",
            )?);
            document::read(value, backend, "原对象意图")?
        };
        if intent.path != selected || !remaining.remove(path) || !remaining.remove(&selected) {
            return Err("原写入诊断与唯一意图不匹配".into());
        }
        if receipt.value["automatic_retry_permitted"] != false {
            return Err("原失败诊断未明确禁止自动重试".into());
        }
        if sql {
            let key = document::text(&intent.value["target_key"], "原 SQL 目标")?;
            let registered = document::array(&candidate["databases"], "原候选四库")?
                .iter()
                .find(|request| request["key"] == key)
                .ok_or("原 SQL 目标不在旧候选四库内")?;
            if receipt.value["status"] != "exited_zero"
                || receipt.value["returncode"] != 0
                || intent.value["target_database"] != registered["database"]
                || intent.value["target_server_uuid"] != registered["expected_server_uuid"]
                || !database_keys.insert(key.to_owned())
            {
                return Err("原 SQL 写入没有对应旧候选范围或明确退出".into());
            }
        } else {
            let bucket = document::text(&intent.value["bucket"], "原对象桶")?;
            let key = document::text(&intent.value["key"], "原对象键")?;
            if !BUCKETS.contains(&bucket)
                || !key.starts_with(prefix.as_str())
                || intent.value["scope_id"] != scope.as_str()
            {
                return Err("对象意图不属原候选或存在重复写入".into());
            }
            let outcome = match receipt.value["outcome"].as_str() {
                Some("created_unverified")
                    if receipt.value["remote_write_may_have_occurred"] == true =>
                {
                    true
                }
                Some("not_started") if receipt.value["remote_write_may_have_occurred"] == false => {
                    false
                }
                _ => return Err("原对象写入结果不明确，先保留现场".into()),
            };
            if outcomes
                .insert((bucket.to_owned(), key.to_owned()), outcome)
                .is_some()
            {
                return Err("原对象写入意图重复".into());
            }
        }
        files.extend([receipt, intent]);
    }
    if !remaining.is_empty() || database_keys.len() != 4 || !matches_prefix(expected, &outcomes) {
        return Err("原失败工作目录未保留完整有序意图或失败形状不符".into());
    }
    Ok(())
}

fn matches_prefix(expected: &[ObjectKey], outcomes: &BTreeMap<ObjectKey, bool>) -> bool {
    let successes = outcomes.len().saturating_sub(1);
    successes > 0
        && expected
            .get(successes)
            .is_some_and(|key| outcomes.get(key) == Some(&false))
        && expected[..successes]
            .iter()
            .all(|key| outcomes.get(key) == Some(&true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successor_diagnostics_require_complete_ordered_prefix_ending_in_no_send() {
        let keys: Vec<_> = (0..4)
            .map(|i| ("uploads".to_owned(), i.to_string()))
            .collect();
        let mut outcomes = BTreeMap::from([
            (keys[0].clone(), true),
            (keys[1].clone(), true),
            (keys[2].clone(), false),
        ]);
        assert!(matches_prefix(&keys, &outcomes));
        outcomes.remove(&keys[1]);
        assert!(!matches_prefix(&keys, &outcomes));
        outcomes.insert(keys[1].clone(), true);
        outcomes.insert(keys[3].clone(), true);
        assert!(!matches_prefix(&keys, &outcomes));
        outcomes.insert(keys[2].clone(), true);
        assert!(!matches_prefix(&keys, &outcomes));
        assert!(!matches_prefix(&keys, &BTreeMap::new()));
    }
}
