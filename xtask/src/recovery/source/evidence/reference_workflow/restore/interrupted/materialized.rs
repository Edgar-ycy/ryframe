//! 已完成续传的测量复验。归档、原始工作、运行和存储的持有期由外层控制器提供。
//! 此处仅采集新的本地证据，不领取写入授权或推进产品状态。
use super::{
    super::images,
    Document, Observation, ObservationState, ReferenceTarget, Result, Scope, combine, common,
    continuation_plan::{Evidence, Plan},
    continuation_review::sql_evidence,
    continuation_run::{
        check_object_metadata, check_receipt_metadata, reviewed_range, validate_review,
    },
    document, expected_images, native, observations, path,
};
use crate::recovery::{
    clone::native::target_verify::input::request_review::Kind,
    fixture_control::successor::observe_failed,
    inputs::{
        domain,
        measurement::resumed::{
            self,
            archive::Archive,
            fifth::approved::{Approved as Generation, PINS},
        },
        target::read_review,
    },
};
use serde_json::{Value, json};
use std::{cell::Cell, path::Path, sync::Mutex};

pub(super) struct Measurement<'a> {
    pub(super) archive: &'a Archive,
    pub(super) generation: &'a Generation,
    pub(super) review_expired: bool,
}

/// 所有借用均来自独立核验的原计划和原件，不能由测量来源自行提供。
pub(super) struct Source<'a> {
    pub(super) backend: &'a Path,
    pub(super) backup_root: &'a Path,
    pub(super) initialized: &'a Value,
    pub(super) initialized_directory: &'a Path,
    pub(super) original: resumed::Original<'a>,
}

pub(super) struct Projection {
    registration: Value,
    expected: Value,
}

impl Measurement<'_> {
    pub(super) fn observe(
        &self,
        state: &ObservationState<'_>,
        target: &ReferenceTarget<'_>,
        scope: &Scope,
        stage: &Cell<&'static str>,
        runtime: &dyn Fn() -> Result<()>,
        check: &(dyn Fn() -> Result<()> + Sync),
    ) -> Result<Value> {
        let snapshot = state.snapshot;
        let backend = state.backend;
        let request = &snapshot.target_request().document;
        let boundary = || {
            check()?;
            state.original.check(true)?;
            runtime()?;
            target.check()?;
            check()
        };
        stage.set("原失败意图、前像和续传后像复验");
        boundary()?;
        let result: Result<Value> = (|| {
            let review = read_review(
                backend,
                &request.value["review"],
                Kind::B1RuntimeMeasurement,
            )?;
            let bindings = snapshot.bindings();
            // Original::read 在取得工作锁前重建全部意图，持锁时仅接受同一组受保护的成员。
            let source = Source {
                backend,
                backup_root: snapshot.root(),
                initialized: target.initialized(),
                initialized_directory: target.initialized_directory(),
                original: resumed::Original {
                    plan: snapshot.plan(),
                    target: snapshot.target(),
                    request,
                    measurement_review: &review,
                    manifest: snapshot.manifest(),
                    running: snapshot.record(),
                    failed: &state.original.failed,
                    bindings: &bindings,
                    writes: &state.original.writes,
                },
            };
            let verified = self.inspect(&source)?;
            if self.review_expired {
                stage.set("只读复核原登记行和超时边界");
                let observe = || {
                    crate::recovery::fixture_control::successor::review_timeout(
                        backend,
                        snapshot.plan(),
                        &snapshot.record().value,
                        check,
                    )
                };
                let start = observe()?;
                boundary()?;
                review.assert_unchanged()?;
                let end = observe()?;
                return registration_review(start, end, self.archive, &source.original);
            }
            let observation = Observation {
                backend,
                target,
                scope,
                reference: snapshot.plan(),
                manifest: snapshot.manifest(),
                plan: snapshot.target(),
            };
            let mutex = Mutex::new(());
            let serial = || {
                let _guard = mutex.lock().map_err(|_| "测量复验检查点中断")?;
                check()
            };
            let product =
                || observe_failed(backend, snapshot.plan(), &snapshot.record().value, check);
            stage.set("首次只读核对原产品超时失败");
            let start = product()?;
            let capture = |name: &str, label: &'static str| {
                let work = state.directory.join(name);
                stage.set("测量采集前运行登记与存储核验");
                boundary()?;
                stage.set(label);
                common::ensure_new_directory(backend, &work, "独立测量实像")?;
                observation.measurement(
                    &work.join("restore-candidate-after"),
                    &verified.expected,
                    &serial,
                )
            };
            let first = capture("first", "首次完整测量实像")?;
            let last = capture("last", "末次完整测量实像")?;
            stage.set("末次只读核对原产品超时失败");
            let end = product()?;
            stage.set("测量副本首尾与原件签收核验");
            let value = product_proof(start, end, first, last)?;
            let file = state.directory.join("product.json");
            check()?;
            native::json::write_new(&file, &value)?;
            let product = document::read(&file, backend, "测量产品观察")?;
            if product.raw != document::canonical_bytes(&value)? {
                return Err("本轮测量产品观察发布后变化".into());
            }
            let projection = self.project(&source, &verified, &product)?;
            review.assert_unchanged()?;
            Ok(projection)
        })();
        combine(result, boundary())
    }

    /// 在独立备份、原意图与原初始化均完整绑定后，重建与运行时相同的静态证据。
    pub(super) fn inspect(&self, source: &Source<'_>) -> Result<Projection> {
        let archive = self.archive;
        let original = &source.original;
        original.check()?;
        let (before, expected) = expected_images::expected_images(
            original.plan,
            &original.manifest.value,
            source.initialized,
        )?;
        let work = path(&original.plan["work_dir"])?;
        let file = observations::read_image(
            source.backend,
            work,
            "before",
            &original.failed.value["resource_images"]["before"],
            original.target,
        )?;
        observations::check_image(
            source.backend,
            &file,
            &before,
            source.initialized_directory,
            &original.request.value,
            None,
        )?;
        let tasks = object_tasks(&archive.ordered)?;
        let summary = source.check_prefix(&archive.before, &expected, tasks)?;
        let evidence = Evidence {
            plan: original.plan,
            manifest: original.manifest,
            bindings: original.bindings,
            failed: original.failed,
            writes: original.writes,
            report: &archive.report,
            report_sha256: PINS.report_sha256,
            current_summary: &summary,
            current_image: &archive.before.value["image"],
        };
        let plan = Plan::derive(&evidence, &archive.ordered)?;
        let remaining = plan.remaining(
            archive.ledger.path.parent().ok_or("缺少原续传账本目录")?,
            &archive.ledger.value,
        )?;
        let review = &archive.review.value;
        let (_, index) =
            document::bound_file(source.backend, &review["upload_index"], "原上传索引")?;
        if index.path != source.backup_root.join("objects/uploads/index.json")
            || sql_evidence(source.backend, work, original.writes)? != review["four_sql_evidence"]
        {
            return Err("原上传索引或四库 SQL 诊断与独立审阅不同".into());
        }
        validate_review(
            &reviewed_range(review)?,
            plan.registration(),
            &summary,
            &original.plan["source"]["scope_id"],
            &index.value,
            remaining,
        )?;
        source.check_full(
            &archive
                .result
                .path
                .with_added_extension("continuation-evidence"),
            &document::binding(&archive.after),
            &expected,
            tasks,
        )?;
        index.assert_unchanged()?;
        file.assert_unchanged()?;
        Ok(Projection {
            registration: plan.registration().clone(),
            expected,
        })
    }

    /// 首尾观察由原文件逐一复核。角色启动后的复验只读取归档，不再采集现场。
    pub(super) fn project(
        &self,
        source: &Source<'_>,
        verified: &Projection,
        product: &Document,
    ) -> Result<Value> {
        let directory = product.path.parent().ok_or("测量产品观察缺少目录")?;
        if product.path != directory.join("product.json")
            || product.raw != document::canonical_bytes(&product.value)?
        {
            return Err("测量产品观察不是原规范文件".into());
        }
        let [first, last] = document::array(&product.value["observations"], "测量实像")? else {
            return Err("缺少两份独立测量实像".into());
        };
        let tasks = object_tasks(&self.archive.ordered)?;
        for (name, descriptor) in [("first", first), ("last", last)] {
            source.check_full(&directory.join(name), descriptor, &verified.expected, tasks)?;
        }
        let sealed = self
            .archive
            .sealed(&verified.registration, &verified.expected);
        let mut value = resumed::project(
            &source.original,
            &sealed,
            product,
            self.generation,
            &self.archive.ordered,
        )?;
        let files = native::target_verify::tree::snapshot(source.backend, directory, false)?;
        require_observation_members(&files)?;
        value["observations_sha256"] = json!(document::hash(&files)?);
        product.assert_unchanged()?;
        Ok(value)
    }
}

impl Source<'_> {
    fn check_prefix(&self, file: &Document, expected: &Value, tasks: &[Value]) -> Result<Value> {
        let original = &self.original;
        let actual = &file.value["image"];
        let summary = prefix_summary(
            actual,
            expected,
            tasks,
            document::text(&original.plan["target"]["scope_id"], "原测量范围")?,
            &self.initialized["generation"],
        )?;
        let subset = images::prefix_manifest(&original.manifest.value, 39)?;
        observations::check_contents(
            self.backend,
            file,
            actual,
            self.initialized_directory,
            &original.request.value,
            Some(observations::ObjectPlan {
                manifest: &subset,
                reference: original.plan,
                generation: &self.initialized["generation"],
            }),
        )?;
        check_receipt_metadata(self.backend, prefix_receipts(&file.value)?, &tasks[..39])?;
        file.assert_unchanged()?;
        Ok(summary)
    }

    fn check_full(
        &self,
        work: &Path,
        descriptor: &Value,
        expected: &Value,
        tasks: &[Value],
    ) -> Result<()> {
        let original = &self.original;
        let image =
            observations::read_image(self.backend, work, "after", descriptor, original.target)?;
        observations::check_image(
            self.backend,
            &image,
            expected,
            self.initialized_directory,
            &original.request.value,
            Some(observations::ObjectPlan {
                manifest: &original.manifest.value,
                reference: original.plan,
                generation: &self.initialized["generation"],
            }),
        )?;
        check_object_metadata(self.backend, &image, tasks)?;
        image.assert_unchanged()
    }
}

fn require_observation_members(files: &Value) -> Result<()> {
    for entry in document::array(files, "测量完整目录")? {
        let path = document::text(&entry["path"], "测量文件名")?;
        if path == "product.json" && entry["type"] == "file" {
            continue;
        }
        if matches!(
            path,
            "first" | "last" | "first/restore-candidate-after" | "last/restore-candidate-after"
        ) && entry["type"] == "directory"
        {
            continue;
        }
        if !(path.starts_with("first/restore-candidate-after/")
            || path.starts_with("last/restore-candidate-after/"))
            || path.ends_with(".pending")
            || path.ends_with("/failure.json")
            || path.ends_with("/initialize.lock")
        {
            return Err("测量签收包含未知阶段、未封口文件或失败标记".into());
        }
    }
    Ok(())
}

fn object_tasks(ordered: &Value) -> Result<&[Value]> {
    let tasks = document::array(ordered, "原有序备份任务")?;
    if tasks.len() != 260
        || tasks[..4].iter().any(|task| task["kind"] != "database")
        || tasks[4..].iter().any(|task| task["kind"] != "object")
    {
        return Err("测量必须使用原四库及有序 256 项对象任务".into());
    }
    Ok(&tasks[4..])
}

// check_contents 和 check_image 已核验末次 HEAD 全部内容，元数据校验只遍历对象。
fn prefix_receipts(image: &Value) -> Result<&[Value]> {
    let receipts = document::array(&image["object_observations"], "实物与末次 HEAD")?;
    if receipts.len() != 40 {
        return Err("测量对象实物或末次 HEAD 证明数量不同".into());
    }
    Ok(&receipts[..39])
}

fn prefix_summary(
    actual: &Value,
    expected: &Value,
    tasks: &[Value],
    scope: &str,
    generation: &Value,
) -> Result<Value> {
    let count = images::prefix_count(actual, expected, tasks, scope)?;
    if count != 39 {
        return Err("本次测量签收必须保留已和解的第 39 项".into());
    }
    Ok(
        json!({"present":count,"missing":tasks.len()-count,"without_intent":217,
        "original_unresolved":1,"object_39":"present_verified",
        "object_39_diagnostic":images::unresolved_observation(count,false)?,
        "image_sha256":document::hash(actual)?,"generation_sha256":document::hash(generation)?}),
    )
}

// 审阅允许仍在运行的原记录，测量签发还须在调用处限定为超时失败。
fn stable_registration(
    start: (Value, Value),
    end: (Value, Value),
) -> Result<(Value, Value, Value)> {
    let (record, begin) = start;
    let (after, finish) = end;
    if record != after {
        return Err("登记审阅期间产品行变化".into());
    }
    if domain::timestamp(&begin, "登记首钟")? > domain::timestamp(&finish, "登记末钟")? {
        return Err("登记审阅期间产品时钟倒退".into());
    }
    Ok((record, begin, finish))
}

fn registration_review(
    start: (Value, Value),
    end: (Value, Value),
    archive: &Archive,
    original: &resumed::Original<'_>,
) -> Result<Value> {
    let (record, begin, finish) = stable_registration(start, end)?;
    let bindings = original.bindings;
    Ok(json!({
        "format_version":1, "kind":"measurement-registration-review",
        "continuation":document::binding(&archive.result),
        "completion":document::binding(&archive.seal),
        "generation_sha256":PINS.current_generation_sha256,
        "runtime_registration":bindings["runtime_registration"],
        "backup_receipt":bindings["backup_receipt"],
        "target_plan":document::binding(original.target),
        "running":document::binding(original.running),
        "product_observed_at":[begin, finish],
        "restore_id":record["plan"]["id"],"scope_id":record["plan"]["scope_id"],
        "backup_id":record["plan"]["backup_id"],"plan_hash":record["plan_hash"],
        "status":record["status"],"product_record_sha256":document::hash(&record)?,
        "remote_writes":0,"write_authorized":false,"restore_qualified":false,
        "measurement_issued":false
    }))
}

fn product_proof(
    start: (Value, Value),
    end: (Value, Value),
    first: Value,
    last: Value,
) -> Result<Value> {
    let (record, begin, finish) = stable_registration(start, end)?;
    if record["status"] != "failed" {
        return Err("测量签发缺少已核对的超时失败".into());
    }
    if first == last {
        return Err("测量首尾复用同一现场".into());
    }
    Ok(
        json!({"product_failure":record,"product_observed_at":[begin,finish],"observations":[first,last]}),
    )
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/materialized.rs"]
mod tests;
