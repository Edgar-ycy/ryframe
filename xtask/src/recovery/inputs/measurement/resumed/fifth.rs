//! 仅交叉核对第五代续传所需原件。调用方须持原三锁、验证精确签收和实时现场。
//! 不取得锁、不派发任务、不产生批准。原 ARM 仍按首次登记的原始字节核验。
use super::{Document, Path, Result, Value, binding, document, json};
use crate::recovery::clone::native::lifecycle::state;
use std::collections::BTreeSet;

pub(in crate::recovery) mod approval;
pub(in crate::recovery) mod approved;

pub(in crate::recovery) struct Fifth<'a> {
    pub registration: &'a Document,
    pub state: &'a Document,
    pub restart: &'a Document,
    pub generation: &'a Document,
    pub close: &'a Document,
}

impl Fifth<'_> {
    // 调用方已核验原 Recorded、源历史、当前完整登记与标记封口，rebuilt 来自 Bound::intent。
    pub(in crate::recovery) fn check_arm(&self, intent: &Document, rebuilt: &Value) -> Result<()> {
        let initial = self.history()?;
        let run = &self.registration.value["storage_run"];
        let old = &intent.value;
        if old["format_version"] != 1
            || old["kind"] != "devex-clone-independent-b1-arm-intent"
            || old["target_side"] != "candidate"
            || old["target_registration"] != binding(self.registration)
            || old["initialized"] != self.post_binding()["initialized"]
            || old["remote_writes"] != 0
            || old["restore_qualified"] != false
            || rebuilt["target_storage_run"] != selected(run, binding(self.restart))
            || rebuilt["target_storage_state"] != binding(self.state)
        {
            return Err("原测量 ARM 或重建的当前服务绑定不同".into());
        }
        let mut historical = rebuilt.clone();
        historical["target_storage_run"] = selected(run, initial);
        historical["target_storage_state"] = run["state"].clone();
        if *old != historical || intent.raw != document::canonical_bytes(&historical)? {
            return Err("原 ARM 除已验初代服务与精确前缀之外存在漂移".into());
        }
        Ok(())
    }

    fn post_binding(&self) -> &Value {
        &self.close.value["operation"]["current"]["image"]["binding"]
    }

    fn history(&self) -> Result<Value> {
        let run = &self.registration.value["storage_run"];
        let path = Path::new(document::text(&run["path"], "测量服务目录")?);
        let rows = state::attempts(&self.state.value)?;
        let [storage, cache, _, recover, restart] = rows else {
            return Err("独立测量服务只能从首次登记接续至第五步".into());
        };
        for (index, (item, (stage, mode))) in rows
            .iter()
            .zip([
                ("storage-target", "initial"),
                ("cache-target", "initial"),
                ("fixture-buckets", "prepare"),
                ("fixture-services", "recover"),
                ("fixture-services", "restart"),
            ])
            .enumerate()
        {
            if item["stage"] != stage
                || item["mode"] != mode
                || item["number"] != index + 1
                || item["status"] != "passed"
            {
                return Err("服务首代、事故封口或重启顺序不符".into());
            }
        }
        for (count, item) in [(3, recover), (4, restart)] {
            let prefix = document::binding_shape(&item["sources"]["state_before"], "服务历史前缀")?;
            if prefix.path != self.state.path
                || state::prefix::count(&self.state.raw, prefix.bytes, &prefix.sha256)? != count
            {
                return Err("服务首代或事故封口不属于原账本".into());
            }
        }
        let initial = json!({"kind":"initial","rustfs":storage["result"],"redis":cache["result"]});
        let current = &self.generation.value;
        let post = self.post_binding();
        let close = &self.close.value;
        document::binding_shape(&post["initialized"], "测量初始化")?;
        if !path.is_absolute()
            || self.state.path != path.join("state.json")
            || self.state.value["manifest"] != run["manifest"]
            || run["state"] != recover["sources"]["state_before"]
            || restart["sources"]["restart_predecessor"] != recover["result"]
            || restart["result"] != binding(self.restart)
            || self.restart.value["generation"] != binding(self.generation)
            || self.restart.value["previous_generation"] != initial
            || self.generation.path != path.join("lifecycle-0005/restart.json")
            || current["previous_generation"] != initial
            || current["run"] != run["path"]
            || current["attempt"] != 5
            || current["owner"] != restart["sources"]["state_before"]
            || current["predecessor"] != recover["result"]
            || current["services"] != json!({"rustfs":"running","redis":"running"})
            || close["kind"] != "measurement-marker-close"
            || close["status"] != "confirmed"
            || close["operation"]["status"] != "confirmed"
            || close["state"] != binding(self.state)
            || post["state"] != close["state"]
            || post["registration"] != binding(self.registration)
            || post["restart"] != binding(self.restart)
            || post["generation"] != binding(self.generation)
            || post["target_plan"] != close["target_plan"]
            || post["report"] != close["report"]
            || close["operation"]["current"]["image"]["generation_sha256"]
                != document::hash(current)?
        {
            return Err("原测量服务、第五代重启收据与已签标记后像不一致".into());
        }
        Ok(initial)
    }

    // 每次由持锁方校验实时进程、端口及 Redis 后，传入本次服务上下文和登记投影。
    pub(in crate::recovery) fn check_current(
        &self,
        context: &Value,
        registered: &Value,
    ) -> Result<()> {
        let generation = &self.generation.value;
        let storage = &generation["rustfs"]["storage"];
        let runtime = &generation["redis"]["runtime"];
        let history = &context["history"];
        if context["run"] != generation["run"]
            || context["state"] != self.state.value
            || history["active_generation"] != binding(self.restart)
            || history["closed"] != false
            || history["initial_complete"] != true
            || history["unsettled"]
                .as_array()
                .is_none_or(|items| !items.is_empty())
            || history.get("external_recovery") != Some(&Value::Null)
            || history.get("restart_predecessor") != Some(&Value::Null)
            || !history["rustfs_handoff"].is_null()
            || !storage.is_object()
            || !runtime.is_object()
            || registered["storage"] != *storage
            || registered["runtime"] != *runtime
            || registered["tree"]["process"] != storage["identity"]
            || registered["evidence"]["rustfs_tree"] != storage["tree"]
            || registered.get("cache_effective") != Some(&Value::Null)
        {
            return Err("续传守卫未观察到同一第五代存储与缓存".into());
        }
        Ok(())
    }

    // registration 由原 Plan::derive 独立重建，ordered 由原索引及同一备份重建。
    // 审批文件须经上层精确摘要、完整字段、独占与未领用核对；此处仅复核交叉绑定。
    fn check_range(
        &self,
        report: &Document,
        review: &Document,
        authority: &Value,
        registration: &Value,
        ordered: &Value,
    ) -> Result<()> {
        let value = &review.value;
        let current = &value["current"];
        let image = &current["image"];
        let old = &report.value["observation"]["observed"]["state"];
        let seal = &self.close.value;
        let post = &seal["operation"]["current"]["image"];
        if authority["review"] != binding(review)
            || authority["observation"] != binding(report)
            || authority["operation"] != "put-if-absent"
            || authority["scope_id"] != value["scope"]
            || value["format_version"] != 2
            || value["kind"] != "p16-r2-object-reconciliation-review"
            || value["ready_for_execution"] != false
            || value["successor_authorized"] != false
            || value["marker_close"] != binding(self.close)
            || value["observation"] != binding(report)
            || value["current_state"] != binding(self.state)
            || seal["report"] != binding(report)
            || value["registration"] != *registration
            || registration["scope_id"] != value["scope"]
            || registration["report"] != binding(report)
            || registration["bindings"]["target_plan"] != seal["target_plan"]
            || value["current_generation_sha256"] != document::hash(&self.generation.value)?
            || value["current_image_sha256"] != document::hash(image)?
            || current["summary"]["redis_state"] != "registered_markers"
            || current["binding"] != *self.post_binding()
            || image["inventory"]["observations"] != post["inventory"]["observations"]
            || [
                "generation_sha256",
                "binding",
                "tasks_sha256",
                "objects",
                "contents",
                "redis",
            ]
            .iter()
            .any(|&key| image[key].is_null() || image[key] != post[key])
            || image["tasks_sha256"] != registration["ordered_tasks_sha256"]
            || old["object_39"] != "present_verified"
            || old["original_unresolved"] != 1
            || old["object_39_diagnostic"]["original_outcome"] != "needs_reconciliation"
            || old["object_39_diagnostic"]["original_write_result_inferred"] != false
            || old["object_39_diagnostic"]["automatic_retry_permitted"] != false
        {
            return Err("独立批准、原未决项、审阅或受管后继不是同一组证据".into());
        }
        self.history()?;
        check_objects(value, registration, ordered)
    }
}

fn selected(run: &Value, generation: Value) -> Value {
    json!({"path":run["path"],"manifest":run["manifest"],"generation":generation})
}

fn check_objects(review: &Value, registration: &Value, ordered: &Value) -> Result<()> {
    let tasks = document::array(ordered, "备份原有序任务")?;
    let pending = document::array(&review["pending"], "续传批准条目")?;
    if tasks.len() != 260
        || pending.len() != 217
        || review["pending_count"] != 217
        || review["preserved_objects"] != 39
        || review["if_none_match"] != "*"
        || registration["first_object"] != 40
        || registration["last_object"] != 256
        || registration["reconciled_object"] != 39
        || registration["operation"] != "put-if-absent"
        || registration["automatic_retry_permitted"] != false
        || registration["ordered_tasks_sha256"] != document::hash(ordered)?
        || registration["remaining_sha256"] != document::hash(&json!(&tasks[43..]))?
        || review["pending_sha256"] != document::hash(&review["pending"])?
    {
        return Err("续传范围必须严格保留原四库及前 39 项".into());
    }
    let scope = document::text(&registration["scope_id"], "测量目标范围")?;
    let mut keys = BTreeSet::from([format!("{scope}/.ryframe-owner")]);
    for (index, task) in tasks[4..].iter().enumerate() {
        let key = document::text(&task["key"], "原任务键")?;
        if task["kind"] != "object" || task["bucket"] != "uploads" || !keys.insert(key.to_owned()) {
            return Err("原上传任务重复或不在测量上传桶".into());
        }
        if index == 38 && review["current"]["image"]["objects"]["uploads"]["keys"] != json!(keys) {
            return Err("第 39 项必须包含在已核实的原前缀".into());
        }
        if index >= 39 {
            let row = &pending[index - 39];
            if row["ordinal"] != index + 1
                || row["bucket"] != task["bucket"]
                || row["target_key"] != task["key"]
                || row["backup_file"] != task["relative"]
                || row["content_type"] != task["metadata"]["ContentType"]
            {
                return Err("只允许按原备份顺序选择第 40 至 256 项".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/inputs/measurement/resumed/fifth.rs"]
mod tests;
