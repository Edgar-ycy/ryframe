//! 仅提交原中断点之后的条件创建。每个结果仍须经独立完整后像确认。
#[cfg(windows)]
use super::super::object_write;
#[cfg(windows)]
use super::{ApplySnapshot, ReferenceTarget, continuation_plan::Plan};
use super::{Document, Result, document, native};
use crate::recovery::inputs::{domain::BUCKETS, publish::publish_verified};
use native::{resources::common, s3, target_verify::guard::Inputs};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

// 外层已取得工作、运行和两侧存储锁，且已在唯一新目录内独占发布登记。
#[cfg(windows)]
pub(super) fn run(
    plan: &Plan<'_>,
    registration: &Document,
    target: &ReferenceTarget<'_>,
    snapshot: &ApplySnapshot,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let directory = registration.path.parent().ok_or("续传登记缺少父目录")?;
    let tasks = plan.remaining(directory, &registration.value)?;
    let storage = target.inputs();
    let execution = storage.execution_backend()?;
    let reference = snapshot.plan();
    let scope = document::text(&reference["target"]["scope_id"], "测量目标范围")?;
    if registration.value["plan_sha256"] != document::hash(reference)?
        || registration.value["bindings"] != snapshot.bindings()
        || registration.value["manifest"] != document::binding(snapshot.manifest())
        || registration.value["scope_id"] != scope
        || *storage.request != snapshot.target_request().document.value
        || execution != snapshot.target_request().execution
    {
        return Err("续传计划与运行登记、原目标或执行根不同".into());
    }
    let guard = || {
        checkpoint()?;
        snapshot.checkpoint()?;
        target.checkpoint()
    };
    guard()?;
    target.check()?;
    let result = submit(registration, tasks, &guard, |task, check| {
        object_write::send_once(
            &object_write::Create {
                backend: storage.backend,
                configuration_root: &execution,
                work: directory,
                artifact_root: snapshot.root(),
                task,
                manifest: &snapshot.manifest().value,
                target_s3: &reference["target"]["s3"],
                scope,
            },
            check,
            s3::put_if_absent,
        )
    });
    super::combine(result, super::combine(target.check(), guard()))
}

struct Ledger<'a> {
    root: &'a Path,
    registration: &'a Document,
    directory: Inputs,
    registered: Inputs,
    files: BTreeSet<PathBuf>,
    held: Vec<Inputs>,
}

impl<'a> Ledger<'a> {
    fn open(registration: &'a Document) -> Result<Self> {
        let root = registration.path.parent().ok_or("续传登记缺少父目录")?;
        if registration.path != root.join("registration.json")
            || registration.value["directory"] != json!(root)
        {
            return Err("续传目录或固定登记名不符".into());
        }
        let ledger = Self {
            root,
            registration,
            directory: Inputs::directory(root)?,
            registered: Inputs::open([registration.path.clone()])?,
            files: BTreeSet::from([registration.path.clone()]),
            held: Vec::new(),
        };
        ledger.check()?;
        ledger.check_members()?;
        Ok(ledger)
    }

    // 发布时同目录短暂出现 pending 和硬链接，只对固定原件做逐次身份检查。
    fn check(&self) -> Result<()> {
        self.directory.check()?;
        self.registered.check()?;
        self.registration.assert_unchanged()?;
        unique(&self.registration.path)
    }

    fn check_members(&self) -> Result<()> {
        let mut count = 0;
        for item in fs::read_dir(self.root)? {
            let item = item?;
            if !item.file_type()?.is_file() || !self.files.contains(&item.path()) {
                return Err("续传目录已有执行痕迹、未知文件或悬空发布".into());
            }
            count += 1;
        }
        if count != self.files.len() {
            return Err("续传账本成员缺失".into());
        }
        Ok(())
    }

    fn retain(&mut self, file: &Path) -> Result<Value> {
        if file.parent() != Some(self.root) || !self.files.insert(file.to_owned()) {
            return Err("续传证据重复或越出本次目录".into());
        }
        let held = Inputs::open([file.to_owned()])?;
        unique(file)?;
        let binding = common::binding(file)?;
        held.check()?;
        self.held.push(held);
        Ok(binding)
    }

    fn publish(&mut self, name: String, value: &Value) -> Result<Value> {
        let path = self.root.join(name);
        publish_verified(&path, value, || self.check().map(|()| true))?;
        let binding = self.retain(&path)?;
        if native::json::read(&path)? != *value {
            return Err("续传记录发布后漂移".into());
        }
        Ok(binding)
    }

    fn finish(&self) -> Result<()> {
        self.check()?;
        self.check_members()?;
        for held in &self.held {
            held.check()?;
        }
        Ok(())
    }
}

fn unique(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || common::link_count_for(path, &metadata)? != 1 {
        return Err("续传证据非唯一原件".into());
    }
    Ok(())
}

fn validate_tasks(registration: &Value, tasks: &[Value]) -> Result<()> {
    if tasks.len() != 217
        || registration["first_object"] != 40
        || registration["last_object"] != 256
        || registration["operation"] != "put-if-absent"
        || registration["automatic_retry_permitted"] != false
        || registration["remaining_sha256"] != document::hash(&json!(tasks))?
    {
        return Err("续传只允许原序第 40 至 256 项条件创建".into());
    }
    let scope = document::text(&registration["scope_id"], "续传范围")?;
    common::scope_id(scope)?;
    let mut keys = BTreeSet::new();
    for task in tasks {
        let bucket = document::text(&task["bucket"], "续传对象桶")?;
        let key = document::text(&task["key"], "续传对象键")?;
        s3::protocol::validate_key(scope, key, false)?;
        if task["kind"] != "object" || !BUCKETS.contains(&bucket) || !keys.insert((bucket, key)) {
            return Err("续传动作不是唯一的同范围对象".into());
        }
    }
    Ok(())
}

fn submit(
    registration: &Document,
    tasks: &[Value],
    checkpoint: &dyn Fn() -> Result<()>,
    write: impl Fn(&Value, &dyn Fn() -> Result<()>) -> Result<Value>,
) -> Result<Value> {
    validate_tasks(&registration.value, tasks)?;
    checkpoint()?;
    let mut ledger = Ledger::open(registration)?;
    let registered = document::binding(registration);
    let mut results = Vec::new();
    for (index, task) in tasks.iter().enumerate() {
        let ordinal = index + 40;
        let claim = ledger.publish(
            format!("claim-{ordinal:03}.json"),
            &json!({
                "format_version":1,"kind":"continuation-object-claim","ordinal":ordinal,
                "registration":registered,"task_sha256":document::hash(task)?,
                "operation":"put-if-absent","automatic_retry_permitted":false
            }),
        )?;
        ledger.check_members()?;
        let held = ledger.held.last().ok_or("缺少本次对象意图保护")?;
        let check = || {
            ledger.check()?;
            held.check()?;
            checkpoint()?;
            ledger.check()?;
            held.check()
        };
        let output = write(task, &check)?;
        if output["status"] != "created_unverified" {
            return Err("条件写入未确认，保留意图并停止".into());
        }
        let request = Path::new(document::text(&output["request_file"], "对象请求")?);
        let diagnostic = Path::new(document::text(&output["diagnostic_file"], "对象诊断")?);
        if diagnostic != request.with_extension("diagnostic.json") {
            return Err("对象诊断与本次请求不配对".into());
        }
        let intent = ledger.retain(request)?;
        let status = ledger.retain(diagnostic)?;
        let recorded = native::json::read(request)?;
        if recorded["kind"] != "ryframe-native-s3-put-if-absent-intent"
            || recorded["scope_id"] != registration.value["scope_id"]
            || ["bucket", "key", "metadata"]
                .iter()
                .any(|&k| recorded[k] != task[k])
            || native::json::read(diagnostic)?
                != json!({
                "format_version":1,"request_file":request,"outcome":"created_unverified","returncode":null,
                "error_type":null,"remote_write_may_have_occurred":true,"automatic_retry_permitted":false})
        {
            return Err("对象请求或返回诊断与本次原定动作不符".into());
        }
        let provisional = ledger.publish(
            format!("provisional-{ordinal:03}.json"),
            &json!({
                "format_version":1,"kind":"continuation-object-provisional","ordinal":ordinal,
                "claim":claim,"intent":intent,"diagnostic":status,"response":output["response"],
                "status":"created_unverified","automatic_retry_permitted":false
            }),
        )?;
        results.push(provisional);
    }
    checkpoint()?;
    ledger.finish()?;
    Ok(
        json!({"kind":"continuation-objects-provisional","format_version":1,
        "registration":registered,"objects":results,"copy_complete":false,
        "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}),
    )
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_objects.rs"]
mod tests;
