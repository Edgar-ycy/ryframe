//! 原控制器同步重读 ARM 时只允许借用本次已独立核准的第五代证明。
use super::{Kind, Path, Result, Value, check_scale, document, domain, json, verify_timeout};
use document::{Document, binding};
use std::{cell::RefCell, rc::Rc};
pub(in crate::recovery) mod archive;
pub(super) mod publication;
pub(in crate::recovery) use publication::check_runtime_services;

pub(in crate::recovery::inputs) fn finish<T>(operation: Result<T>, end: Result<()>) -> Result<T> {
    match (operation, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(end)) => Err(format!("{error}；测量原件终检也失败：{end}").into()),
    }
}
pub(in crate::recovery) mod fifth;
use crate::recovery::inputs::product_record::product_hash;
use fifth::approved::Approved;

thread_local! {
    static CURRENT: RefCell<Option<Rc<Approved>>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        CURRENT.with(|slot| slot.borrow_mut().take());
    }
}

pub(in crate::recovery) fn with_approval<T>(
    backend: &Path,
    approval: &Document,
    review: &Document,
    report: &Document,
    operation: impl FnOnce(Option<&Approved>) -> Result<T>,
) -> Result<T> {
    if CURRENT.with(|slot| slot.borrow().is_some()) {
        return Err("禁止嵌套领用续传批准".into());
    }
    if review.value["format_version"] == 1 {
        return operation(None);
    }
    let held = Rc::new(Approved::open(backend, approval, review, report)?);
    CURRENT.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&held)));
    let reset = Reset;
    let result = operation(Some(&held));
    drop(reset);
    match (result, held.finish()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(e), Ok(())) | (Ok(_), Err(e)) => Err(e),
        (Err(e), Err(end)) => Err(format!("{e}；第五代原件终检失败：{end}").into()),
    }
}

pub(in crate::recovery) fn check_arm(intent: &Document, expected: &Value) -> Result<()> {
    CURRENT.with(|slot| {
        let slot = slot.try_borrow()?;
        if let Some(held) = slot.as_ref() {
            held.checkpoint()?;
            held.fifth().check_arm(intent, expected)
        } else if intent.value == *expected {
            Ok(())
        } else {
            Err("独立 B1 ARM 意图与当前源历史、目标初始化或存储账本不同".into())
        }
    })
}

pub(in crate::recovery) const KIND: &str = "interrupted-measurement-materialized";

/// 与原 PendingApply、原意图检查和 measurement::require_target 使用同一组借用。
pub(in crate::recovery) struct Original<'a> {
    pub plan: &'a Value,
    pub target: &'a Document,
    pub request: &'a Document,
    pub measurement_review: &'a Document,
    pub manifest: &'a Document,
    pub running: &'a Document,
    pub failed: &'a Document,
    pub bindings: &'a Value,
    pub writes: &'a Value,
}

/// 仅接受按原备份、原初始化重新投影并通过 check_image 和对象元数据检查的后像。
pub(in crate::recovery) struct AfterImage<'a> {
    pub file: &'a Document,
    pub expected: &'a Value,
}

/// registration 来自 Plan::derive，inventory 来自同一目录的完整实扫，不能取自结果声明。
pub(in crate::recovery) struct Sealed<'a> {
    pub result: &'a Document,
    pub seal: &'a Document,
    pub approval: &'a Document,
    pub report: &'a Document,
    pub review: &'a Document,
    pub ledger: &'a Document,
    pub registration: &'a Value,
    pub inventory: &'a Value,
    pub after: AfterImage<'a>,
}

/// 调用方持原三锁并执行现场核验。此处仅重验已领用的原批准，不创建或续用写入权限。
#[cfg(windows)]
pub(in crate::recovery) fn project(
    original: &Original<'_>,
    sealed: &Sealed<'_>,
    product: &Document,
    approved: &fifth::approved::Approved,
    ordered: &Value,
) -> Result<Value> {
    approved.checkpoint()?;
    let projected = (|| {
        approved.fifth().verify_approval(
            Some(&fifth::approved::PINS),
            sealed.approval,
            sealed.report,
            sealed.review,
            sealed.registration,
            ordered,
        )?;
        project_verified(original, sealed, product)
    })();
    match (projected, approved.checkpoint()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(end)) => Err(format!("{error}；测量原件终检失败：{end}").into()),
    }
}

fn project_verified(
    original: &Original<'_>,
    sealed: &Sealed<'_>,
    product: &Document,
) -> Result<Value> {
    original.check()?;
    document::exact(
        &product.value,
        &["product_failure", "product_observed_at", "observations"],
        "产品首尾观察",
    )?;
    let [before, after] = document::array(&product.value["observations"], "测量首尾现场")?
    else {
        return Err("缺少测量首尾现场".into());
    };
    let root = product.path.parent().ok_or("产品证据目录缺失")?;
    for (phase, file) in [("first", before), ("last", after)] {
        if document::binding_shape(file, "测量现场")?
            .path
            .ancestors()
            .nth(2)
            != Some(root.join(phase).as_path())
        {
            return Err("首尾现场与产品证据目录不同".into());
        }
    }
    let failed = &product.value["product_failure"];
    let [first, last] = document::array(&product.value["product_observed_at"], "产品首尾时钟")?
    else {
        return Err("测量签收需要两次产品时钟".into());
    };
    for now in [first, last] {
        verify_timeout(&original.running.value, failed, now)?;
    }
    if domain::timestamp(first, "产品首次观察")? > domain::timestamp(last, "产品末次观察")?
    {
        return Err("测量签收产品时钟倒退".into());
    }
    sealed.check(original)?;
    Ok(json!({
        "format_version":2,"kind":KIND,"scope_id":original.plan["target"]["scope_id"],
        "failed":binding(original.failed),"running":binding(original.running),
        "continuation":binding(sealed.result),"seal":binding(sealed.seal),
        "after":binding(sealed.after.file),"product_observation":binding(product),
        "authority":binding(sealed.approval),"review":binding(sealed.review),"observation":binding(sealed.report),
        "marker_close":sealed.review.value["marker_close"],"current_state":sealed.review.value["current_state"],
        "current_generation_sha256":sealed.review.value["current_generation_sha256"],
        "preserved_objects":39,"conditional_creates":217,"verified_objects":256,
        "restore_qualified":false,"automatic_retry_permitted":false
    }))
}

impl Original<'_> {
    pub(in crate::recovery) fn check(&self) -> Result<()> {
        let plan = self.plan;
        let work = Path::new(document::text(&plan["work_dir"], "原工作目录")?);
        let scope = document::text(&plan["target"]["scope_id"], "原测量范围")?;
        domain::scope_identifier(scope)?;
        let request = &self.request.value;
        let mut review = binding(self.measurement_review);
        review["canonical_sha256"] = json!(document::hash(&self.measurement_review.value)?);
        if Kind::read(&self.measurement_review.value)? != Kind::B1RuntimeMeasurement
            || self.measurement_review.value["scopes"]["candidate"]["scope_id"] != scope
            || request["review"] != review
            || request.get("candidate_relationship").is_some()
            || request["side"] != "candidate"
            || request["target"]["scope_id"] != scope
            || plan["target_side"] != "candidate"
            || plan["source"]["scope_id"] == scope
            || self.manifest.value["scope_id"] != plan["source"]["scope_id"]
            || self.target.value["target_side"] != "candidate"
            || self.target.value["format_version"] != 2
        {
            return Err("接续签收只接受原独立测量范围".into());
        }
        check_scale(&self.manifest.value)?;
        let running = &self.running.value;
        let failed = &self.failed.value;
        document::exact(
            running,
            &[
                "plan",
                "plan_hash",
                "status",
                "started_at",
                "data_verified_at",
                "completed_at",
                "recovered_at",
                "failure",
            ],
            "原 Running",
        )?;
        let bindings = document::exact(
            self.bindings,
            &[
                "target_plan",
                "target_side",
                "record",
                "runtime_registration",
                "backup_receipt",
                "begin_receipt",
            ],
            "原恢复绑定",
        )?;
        document::exact(
            failed,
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
            "原失败复制",
        )?;
        document::exact(&failed["resource_images"], &["before"], "原失败前像")?;
        let started = domain::timestamp(&running["started_at"], "原产品开始时间")?;
        let recovered = domain::timestamp(&running["recovered_at"], "原产品恢复点")?;
        let copying = domain::timestamp(&failed["started_at"], "原复制开始时间")?;
        if !work.is_absolute()
            || self.failed.path != work.join("restore-candidate.json")
            || self.running.path.parent() != Some(work)
            || failed["command"] != "restore"
            || failed["status"] != "failed"
            || failed["failure"]["error_type"] != "ReferenceRestoreFailure"
            || failed["plan_sha256"] != document::hash(plan)?
            || failed["target_side"] != "candidate"
            || failed["target_plan"] != binding(self.target)
            || failed["record"] != binding(self.running)
            || failed["backup_receipt"] != self.target.value["backup_receipt"]
            || bindings.iter().any(|(name, bound)| failed[name] != *bound)
            || running["status"] != "running"
            || ["completed_at", "failure", "data_verified_at"]
                .iter()
                .any(|key| !running[*key].is_null())
            || running["plan"] != self.target.value["product_plan"]
            || running["plan"]["scope_id"] != scope
            || running["plan"]["backup_id"] != self.manifest.value["id"]
            || running["plan_hash"] != product_hash(&running["plan"])?
            || recovered != domain::timestamp(&self.manifest.value["captured_at"], "原备份时间")?
            || recovered > started
            || started > copying
            || copying > domain::timestamp(&failed["completed_at"], "原复制失败时间")?
        {
            return Err("原失败、开始登记、目标或产品计划不符".into());
        }
        if self.writes["databases"] != 4
            || self.writes["objects"] != 39
            || self.writes["created_unverified"] != 38
            || self.writes["needs_reconciliation"] != 1
            || self.writes["without_intent"] != 217
            || document::array(&self.writes["bindings"], "原配对")?.len() != 43
        {
            return Err("原写入边界必须为四库、38 个已返回和第 39 个未决对象".into());
        }
        Ok(())
    }
}

impl Sealed<'_> {
    fn check(&self, original: &Original<'_>) -> Result<()> {
        let result = &self.result.value;
        let approval = binding(self.approval);
        let report = binding(self.report);
        let review = binding(self.review);
        let scope = &original.plan["target"]["scope_id"];
        let copy = &result["copy"]["copy"];
        let data = &copy["observed"];
        if self.seal.path != self.result.path.with_added_extension("published.json")
            || self.result.raw != document::canonical_bytes(result)?
            || self.seal.raw != document::canonical_bytes(&self.seal.value)?
            || self.seal.value
                != json!({"format_version":1,"kind":"interrupted-copy-object-continuation-published",
                "result":binding(self.result),"authority":approval})
            || self.approval.value
                != json!({"format_version":1,"kind":"interrupted-copy-object-approval",
                "operation":"put-if-absent","scope_id":scope,"observation":report,"review":review})
            || *result
                != json!({"format_version":1,"kind":"interrupted-copy-object-continuation-result",
                "authority":approval,"observation":report,"review":review,"restore_qualified":false,
                "measurement_qualified":false,"automatic_retry_permitted":false,
                "copy":{"format_version":1,"kind":"interrupted-measurement-object-continuation",
                    "observation":report,"review":review,"copy":copy,"product_updated":false,
                    "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}})
        {
            return Err("续传结果、授权或同级封口不同".into());
        }
        let work = Path::new(document::text(&original.plan["work_dir"], "原工作目录")?);
        if [self.result, self.report, self.approval, self.review]
            .iter()
            .any(|file| file.path.parent() != work.parent())
            || self.review.value["format_version"] != 2
            || self.review.value["registration"] != *self.registration
            || self.review.value["source_scope"] != original.plan["source"]["scope_id"]
            || self.review.value["current"]["image"]["binding"]["report"] != report
            || self.review.value["successor_authorized"] != false
            || self.review.value["restore_qualified"] != false
            || self.review.value["measurement_qualified"] != false
            || self.review.value["kind"] != "p16-r2-object-reconciliation-review"
            || self.review.value["ready_for_execution"] != false
            || self.review.value["observation"] != report
            || self.review.value["scope"] != *scope
            || self.review.value["old_failed"] != binding(original.failed)
            || self.review.value["original_bindings"] != *original.bindings
            || self.review.value["manifest"] != binding(original.manifest)
            || self.report.value["kind"] != "interrupted-copy-observation"
            || self.report.value["observation"]["observed"]["state"]["object_39"]
                != "present_verified"
            || self.report.value["observation"]["observed"]["state"]["present"] != 39
            || self.report.value["observation"]["observed"]["state"]["missing"] != 217
        {
            return Err("原观察与续传授权来源不同".into());
        }
        for key in ["current_state", "marker_close"] {
            document::binding_shape(&self.review.value[key], key)?;
        }
        document::exact(
            copy,
            &[
                "failed", "writes", "bindings", "before", "manifest", "observed",
            ],
            "续传复制",
        )?;
        let prior = &self.report.value["observation"];
        if copy["failed"] != binding(original.failed)
            || copy["writes"] != *original.writes
            || copy["bindings"] != *original.bindings
            || copy["before"] != original.failed.value["resource_images"]["before"]
            || copy["manifest"] != binding(original.manifest)
            || ["failed", "writes", "bindings", "before", "manifest"]
                .iter()
                .any(|name| prior[*name] != copy[*name])
            || data["preserved_objects"] != 39
            || data["conditional_creates"] != 217
            || data["before"].get("absent") != Some(&Value::Null)
            || data["after"] != binding(self.after.file)
        {
            return Err("续传未保留原失败、写入意图或完整后像".into());
        }
        document::exact(
            data,
            &[
                "before",
                "after",
                "provisional",
                "ledger_sha256",
                "evidence_sha256",
                "preserved_objects",
                "conditional_creates",
            ],
            "续传观察",
        )?;
        document::binding_shape(&data["before"]["resource_image"], "续传前像")?;
        document::digest(&data["before"]["files_sha256"], "续传前像文件树")?;
        document::digest(&data["evidence_sha256"], "续传前后像文件树")?;
        self.check_ledger(original, work, data)?;
        self.after
            .check(self.result, original.target, &self.review.value)
    }

    fn check_ledger(&self, original: &Original<'_>, work: &Path, data: &Value) -> Result<()> {
        let provisional = &data["provisional"];
        let directory = work.with_added_extension("continuation");
        let registered = &self.ledger.value;
        document::digest(&registered["ordered_tasks_sha256"], "有序原任务")?;
        document::digest(&registered["remaining_sha256"], "剩余对象任务")?;
        if self.ledger.path != directory.join("registration.json")
            || registered != self.registration
            || registered["kind"] != "interrupted-copy-object-continuation"
            || registered["format_version"] != 1
            || registered["directory"] != json!(directory)
            || registered["scope_id"] != original.plan["target"]["scope_id"]
            || registered["bindings"] != *original.bindings
            || registered["failed"] != binding(original.failed)
            || registered["report"] != binding(self.report)
            || registered["manifest"] != binding(original.manifest)
            || registered["plan_sha256"] != document::hash(original.plan)?
            || registered["reconciled_object"] != 39
            || registered["first_object"] != 40
            || registered["last_object"] != 256
            || registered["operation"] != "put-if-absent"
            || registered["automatic_retry_permitted"] != false
            || data["ledger_sha256"] != document::hash(self.inventory)?
            || *provisional
                != json!({"format_version":1,"kind":"continuation-objects-provisional",
                "registration":binding(self.ledger),"objects":provisional["objects"],"copy_complete":false,
                "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false})
        {
            return Err("续传账本不属于原范围或出现非测量资格".into());
        }
        let entries = document::array(self.inventory, "续传原件")?;
        let objects = document::array(&provisional["objects"], "续传索引")?;
        if objects.len() != 217 || entries.len() != 1 + 4 * 217 {
            return Err("续传账本必须精确覆盖 217 组声明、意图、诊断和返回".into());
        }
        let mut members = std::collections::BTreeMap::new();
        for entry in entries {
            let name = document::text(&entry["path"], "账本成员")?;
            if entry["type"] != "file" || members.insert(name, entry).is_some() {
                return Err("续传账本含重复或非文件成员".into());
            }
        }
        let check = |name: &str, binding: &Value| -> Result<()> {
            let item = members.get(name).ok_or("缺少指定续传账本成员")?;
            let actual = document::binding_shape(binding, "已持有续传成员")?;
            if actual.path != directory.join(name)
                || item["bytes"] != actual.bytes
                || item["sha256"] != actual.sha256
            {
                return Err("续传索引原件路径、字节或摘要不同".into());
            }
            Ok(())
        };
        check("registration.json", &binding(self.ledger))?;
        for (index, item) in objects.iter().enumerate() {
            if !members.contains_key(format!("claim-{:03}.json", index + 40).as_str()) {
                return Err("缺少条件创建声明".into());
            }
            check(&format!("provisional-{:03}.json", index + 40), item)?;
        }
        Ok(())
    }
}

impl AfterImage<'_> {
    fn check(&self, result: &Document, target: &Document, review: &Value) -> Result<()> {
        let image = &self.file.value;
        if self.file.path
            != result
                .path
                .with_added_extension("continuation-evidence")
                .join("restore-candidate-after/image.json")
            || image["kind"] != "restore-reference-resource-image"
            || image["format_version"] != 1
            || image["phase"] != "after"
            || image["target_plan"] != binding(target)
            || image["matches_expected"] != true
            || image["image"] != *self.expected
            || image["expected_sha256"] != document::hash(self.expected)?
            || document::object(&self.expected["databases"], "完整四库")?.len() != 4
            || document::object(&self.expected["objects"], "完整五桶")?.len() != 5
            || document::array(&image["object_observations"], "对象实物和末次 HEAD")?.len() != 257
        {
            return Err("同一目标的完整续传后像无效".into());
        }
        let phase = self.file.path.parent().ok_or("后像阶段目录缺失")?;
        let inventory = document::binding_shape(&image["inventory"], "四库库存签收")?;
        if inventory.path != phase.join("inventory/inventory.json") {
            return Err("四库库存缺少同目录原件".into());
        }
        let observed = document::array(&image["object_observations"], "对象实物和末次 HEAD")?;
        for (index, descriptor) in observed.iter().enumerate() {
            let expected = if index == 256 {
                phase.join("object-heads/verified.json")
            } else {
                phase.join(format!("object-uploads-{index}/observation.json"))
            };
            if document::binding_shape(descriptor, "完整对象观察")?.path != expected {
                return Err("后像不是同次 256 项有序采集及最终 HEAD".into());
            }
        }
        self.check_fifth(review)
    }

    // 用批准时的实像和唯一剩余键集合独立交叉检查备份投影。
    fn check_fifth(&self, review: &Value) -> Result<()> {
        let image = &review["current"]["image"];
        let generation = &review["current_generation_sha256"];
        document::digest(generation, "第五代规范摘要")?;
        if image["generation_sha256"] != *generation
            || review["current_image_sha256"] != document::hash(image)?
            || image["inventory"]["observations"] != self.expected["databases"]
            || image["redis"].is_null()
            || image["redis"] != self.expected["redis"]
            || review["current"]["summary"]["redis_state"] != "registered_markers"
            || review["current_state"] != image["binding"]["state"]
            || image["binding"]["target_plan"] != self.file.value["target_plan"]
        {
            return Err("后像的第五代、原目标、四库或 Redis 标记与批准实像不同".into());
        }
        let scope = document::text(&review["scope"], "测量目标范围")?;
        let owner = format!("{scope}/.ryframe-owner");
        let mut objects = image["objects"].clone();
        let buckets = document::object(&objects, "已验五桶")?;
        if buckets.len() != domain::BUCKETS.len()
            || domain::BUCKETS.iter().any(|&bucket| {
                !objects[bucket]["owner"].is_object()
                    || (bucket != "uploads" && objects[bucket]["keys"] != json!([owner]))
            })
        {
            return Err("批准实像必须完整保留五桶所有者及四个空业务前缀".into());
        }
        let prefix = document::array(&objects["uploads"]["keys"], "第 39 项原前缀")?;
        let mut keys = prefix
            .iter()
            .map(|key| document::text(key, "原上传键").map(str::to_owned))
            .collect::<Result<std::collections::BTreeSet<_>>>()?;
        let pending = document::array(&review["pending"], "原批准对象范围")?;
        if prefix.len() != 40 || keys.len() != 40 || !keys.contains(&owner) || pending.len() != 217
        {
            return Err("测量后像必须保留原 39 项、所有者和 217 项精确批准".into());
        }
        for (index, row) in pending.iter().enumerate() {
            let key = document::text(&row["target_key"], "批准上传键")?;
            if row["ordinal"] != index + 40
                || row["bucket"] != "uploads"
                || !keys.insert(key.to_owned())
            {
                return Err("批准范围重叠、越界或顺序变化".into());
            }
        }
        objects["uploads"]["keys"] = json!(keys);
        if self.expected["objects"] != objects {
            return Err("后像五桶所有者或 256 项完整键集与原批准不符".into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/inputs/measurement/resumed.rs"]
mod tests;
