//! 同一中断账本的纯投影。只接收外层已核验的原件，不授予写入或创建目录。
use super::{Document, Result, document, native};
use crate::recovery::inputs::domain::{BUCKETS, scope_identifier};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

const DATABASES: usize = 4;
const OBJECTS: usize = 256;
const PRESENT: usize = 39;

// 原快照、Original::read 结果、按外部摘要读取的完整报告和同锁新像分别提供，
// 禁止从报告自身提取期望的原件绑定或当前状态。
pub(super) struct Evidence<'a> {
    pub(super) plan: &'a Value,
    pub(super) manifest: &'a Document,
    pub(super) bindings: &'a Value,
    pub(super) failed: &'a Document,
    pub(super) writes: &'a Value,
    pub(super) report: &'a Document,
    pub(super) report_sha256: &'a str,
    pub(super) current_summary: &'a Value,
    pub(super) current_image: &'a Value,
}

pub(super) struct Plan<'a> {
    directory: PathBuf,
    registration: Value,
    remaining: &'a [Value],
}

impl<'a> Plan<'a> {
    // ordered 只来自同一计划和备份下的 model::resources，按原索引顺序，不接受动作清单。
    pub(super) fn derive(evidence: &Evidence<'_>, ordered: &'a Value) -> Result<Self> {
        let directory = evidence.verify()?;
        let tasks = document::array(ordered, "原恢复任务")?;
        if tasks.len() != DATABASES + OBJECTS {
            return Err("中断接续必须精确覆盖四库和 256 个对象".into());
        }
        let (databases, objects) = tasks.split_at(DATABASES);
        let manifest = &evidence.manifest.value;
        let plan = evidence.plan;
        check_databases(plan, manifest, databases)?;
        check_objects(plan, manifest, objects, evidence.current_image)?;
        let remaining = &objects[PRESENT..];
        let registration = json!({
            "format_version":1,"kind":"interrupted-copy-object-continuation",
            "directory":directory,"scope_id":plan["target"]["scope_id"],
            "bindings":evidence.bindings,"failed":document::binding(evidence.failed),
            "report":document::binding(evidence.report),"manifest":document::binding(evidence.manifest),
            "plan_sha256":document::hash(plan)?,"ordered_tasks_sha256":document::hash(ordered)?,
            "reconciled_object":PRESENT,"first_object":PRESENT+1,"last_object":OBJECTS,
            "remaining_sha256":document::hash(&json!(remaining))?,
            "operation":"put-if-absent","automatic_retry_permitted":false,
        });
        Ok(Self {
            directory,
            registration,
            remaining,
        })
    }

    pub(super) fn registration(&self) -> &Value {
        &self.registration
    }

    pub(super) fn remaining(&self, directory: &Path, registered: &Value) -> Result<&'a [Value]> {
        if directory.as_os_str() != self.directory.as_os_str() || *registered != self.registration {
            return Err("接续目录、原始绑定或有序任务登记不符".into());
        }
        Ok(self.remaining)
    }
}

impl Evidence<'_> {
    fn verify(&self) -> Result<PathBuf> {
        let work = Path::new(document::text(&self.plan["work_dir"], "原工作目录")?);
        let failed = &self.failed.value;
        let report = &self.report.value;
        let observation = &report["observation"];
        if !work.is_absolute()
            || work
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            || self.failed.path != work.join("restore-candidate.json")
            || self.report.path.parent() != work.parent()
            || self.plan["target_side"] != "candidate"
            || failed["command"] != "restore"
            || failed["status"] != "failed"
            || failed["plan_sha256"] != document::hash(self.plan)?
            || observation["failed"] != document::binding(self.failed)
            || observation["manifest"] != document::binding(self.manifest)
            || observation["before"] != failed["resource_images"]["before"]
            || observation["bindings"] != *self.bindings
            || observation["writes"] != *self.writes
            || self.report.sha256() != self.report_sha256
        {
            return Err("接续报告与原失败、计划、备份或登记不符".into());
        }
        document::binding_shape(&observation["before"], "原前像")?;
        for name in [
            "target_plan",
            "runtime_registration",
            "begin_receipt",
            "record",
            "backup_receipt",
        ] {
            document::binding_shape(&self.bindings[name], "开始登记绑定")?;
            if failed[name] != self.bindings[name] {
                return Err("接续开始登记与原失败不符".into());
            }
        }
        if self.bindings["target_side"] != "candidate"
            || failed["target_side"] != "candidate"
            || self.writes["databases"] != DATABASES
            || self.writes["objects"] != PRESENT
            || self.writes["created_unverified"] != PRESENT - 1
            || self.writes["needs_reconciliation"] != 1
            || self.writes["without_intent"] != OBJECTS - PRESENT
            || document::array(&self.writes["bindings"], "原意图配对")?.len() != DATABASES + PRESENT
        {
            return Err("接续必须固定原四库、38 个已发送对象和唯一未决项".into());
        }
        check_report(report, self.current_summary)?;
        if self.current_summary["image_sha256"] != document::hash(self.current_image)? {
            return Err("当前实物清单与已核对的完整像不同".into());
        }
        let mut name = work.file_name().ok_or("原工作目录缺少名称")?.to_owned();
        name.push(".continuation");
        let directory = work.with_file_name(name);
        if directory == self.report.path {
            return Err("接续目录与观察报告重叠".into());
        }
        Ok(directory)
    }
}

fn check_report(report: &Value, current: &Value) -> Result<()> {
    let observed = &report["observation"]["observed"];
    let state = &observed["state"];
    if report["kind"] != "interrupted-copy-observation"
        || report["format_version"] != 1
        || report["remote_writes"] != 0
        || report["original_pid_absent"] != true
        || [
            "automatic_retry_permitted",
            "authoritative_exit",
            "structured_exit_receipt",
            "successor_authorized",
            "copy_complete",
            "measurement_qualified",
            "restore_qualified",
        ]
        .iter()
        .any(|&name| report[name] != false)
        || state != current
        || state["present"] != PRESENT
        || state["missing"] != OBJECTS - PRESENT
        || state["without_intent"] != OBJECTS - PRESENT
        || state["original_unresolved"] != 1
        || state["object_39"] != "present_verified"
        || state["object_39_diagnostic"]
            != json!({"original_http_status":200,
            "original_http_source":"terminal_log_classification","original_outcome":"needs_reconciliation",
            "current_absent_head_statuses":null,"absence_after_success_response":false,
            "original_write_result_inferred":false,"automatic_retry_permitted":false})
    {
        return Err("中断接续须与零写入观察及同代现场的 39 项已验前缀一致".into());
    }
    for key in ["image_sha256", "generation_sha256"] {
        document::digest(&state[key], "完整像或代次摘要")?;
    }
    for name in ["first", "last"] {
        let image = &observed[name];
        document::binding_shape(&image["resource_image"], "首末像")?;
        document::digest(&image["files_sha256"], "首末像目录")?;
        if image.get("absent") != Some(&Value::Null) {
            return Err("中断接续不得带有缺失观察".into());
        }
    }
    if observed["first"]["resource_image"]["path"] == observed["last"]["resource_image"]["path"] {
        return Err("接续首末像不能复用同一文件".into());
    }
    Ok(())
}

fn check_databases(plan: &Value, manifest: &Value, tasks: &[Value]) -> Result<()> {
    let originals = document::array(&manifest["databases"], "原四库")?;
    let targets = document::array(&plan["target"]["databases"], "目标四库")?;
    let mut keys = BTreeSet::new();
    if originals.len() != DATABASES || targets.len() != DATABASES {
        return Err("原数据库或目标数据库数量不符".into());
    }
    for (row, task) in originals.iter().zip(tasks) {
        let key = document::text(&row["key"], "原库键")?;
        let target = targets
            .iter()
            .find(|item| item["key"] == key)
            .ok_or("缺少原目标库")?;
        let tables = document::array(&row["tables"], "原表")?
            .iter()
            .map(|t| &t["table"])
            .collect::<Vec<_>>();
        if !keys.insert(key)
            || *task
                != json!({"kind":"database","target":target,
            "tables":tables,"relative":format!("databases/{key}.sql")})
        {
            return Err("四库任务有重复或偏离原顺序、表及目标".into());
        }
    }
    Ok(())
}

fn check_objects(plan: &Value, manifest: &Value, tasks: &[Value], current: &Value) -> Result<()> {
    let source = document::text(&plan["source"]["scope_id"], "原范围")?;
    let scope = document::text(&plan["target"]["scope_id"], "目标范围")?;
    scope_identifier(source)?;
    scope_identifier(scope)?;
    if source == scope || manifest["scope_id"] != source {
        return Err("接续来源范围不符或与目标重叠".into());
    }
    let mut buckets = BTreeSet::new();
    document::exact(&current["objects"], &BUCKETS, "当前五桶")?;
    let mut content_types = BTreeSet::new();
    let mut ordered = tasks.iter();
    for bucket in document::array(&manifest["objects"], "原对象桶")? {
        let name = document::text(&bucket["bucket"], "桶名")?;
        if !BUCKETS.contains(&name)
            || !buckets.insert(name)
            || bucket["prefix"] != format!("{source}/")
        {
            return Err("接续桶重复、未登记或原前缀变化".into());
        }
        let mut present = BTreeSet::from([format!("{scope}/.ryframe-owner")]);
        for task in tasks[..PRESENT].iter().filter(|row| row["bucket"] == name) {
            present.insert(document::text(&task["key"], "前缀对象")?.to_owned());
        }
        if current["objects"][name]["keys"] != json!(present) {
            return Err("原对象索引前 39 项与当前五桶实物不同".into());
        }
        let entries = document::array(&bucket["entries"], "桶内容")?;
        let mut keys = entries
            .iter()
            .map(|entry| document::text(&entry["key"], "原键"))
            .collect::<Result<BTreeSet<_>>>()?;
        if keys.len() != entries.len() {
            return Err("来源对象重复".into());
        }
        for _ in entries {
            let task = ordered.next().ok_or("缺少接续对象")?;
            document::exact(
                task,
                &["kind", "bucket", "key", "relative", "metadata"],
                "对象任务",
            )?;
            let key = document::text(&task["key"], "目标键")?;
            native::s3::protocol::validate_key(scope, key, false)?;
            let suffix = key
                .strip_prefix(&format!("{scope}/"))
                .ok_or("接续对象越界")?;
            let original = format!("{source}/{suffix}");
            let digest = hex::encode(Sha256::digest(original.as_bytes()));
            let content_type = document::text(&task["metadata"]["ContentType"], "原对象类型")?;
            let expected = json!({"ContentType":content_type,"CacheControl":null,
                "ContentDisposition":null,"ContentEncoding":null,"ContentLanguage":null,
                "Expires":null,"WebsiteRedirectLocation":null,"Metadata":{}});
            if task["kind"] != "object"
                || task["bucket"] != name
                || !keys.remove(original.as_str())
                || task["relative"] != format!("objects/{name}/{digest}.bin")
                || task["metadata"] != expected
                || (content_types.insert(content_type)
                    && native::metadata::copy(&expected)? != expected)
            {
                return Err("接续对象重复或与原桶、键、载荷或元数据不符".into());
            }
        }
    }
    if ordered.next().is_some() || buckets.len() != BUCKETS.len() {
        return Err("接续任务与五桶范围不一致".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_plan.rs"]
mod tests;
