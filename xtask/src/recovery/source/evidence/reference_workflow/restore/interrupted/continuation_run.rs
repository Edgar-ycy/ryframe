//! 仅限已审阅的独立测量副本。授权、退出证据及最终发布由外层控制器负责。
#[cfg(windows)]
use super::Document;
use super::Result;
#[cfg(windows)]
use crate::recovery::inputs::measurement::resumed::fifth::approved::{
    Approved as Generation, PINS,
};
use serde_json::Value;
#[cfg(windows)]
use std::path::Path;

#[cfg(any(windows, test))]
use super::document;
#[cfg(windows)]
use super::{
    Observation, ObservationState, ReferenceTarget, Scope, Storage, combine, common,
    continuation_objects,
    continuation_plan::{Evidence, Plan},
    expected_images, observations, path,
};
#[cfg(windows)]
use crate::recovery::{
    clone::native::{
        export::{
            candidate_direct::RestoreHistory,
            frozen::{self, HeldPayloads},
        },
        target_verify::{guard::Inputs, tree},
    },
    fixture_control::successor::arm_target::projection::Projection,
    inputs::{RestoreChecks, inventory::HeldArtifacts, publish::publish_verified},
    source::evidence::comparison::HeldCandidate,
};
#[cfg(any(windows, test))]
use serde_json::json;
#[cfg(windows)]
use std::{cell::Cell, sync::Mutex};

#[cfg(windows)]
pub(in crate::recovery) fn continue_interrupted(
    backend: &Path,
    input: &Document,
    observed: (&Document, &str),
    review: &Document,
    authority: (&Document, Option<&Generation>),
    evidence_dir: &Path,
    check: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    {
        check()?;
        let (report, report_sha256) = observed;
        let approved = Approved {
            report,
            report_sha256,
            review,
            authority: authority.0,
            generation: authority.1,
        };
        if report.sha256() != report_sha256
            || report.value["request"] != document::binding(input)
            || review.value["observation_request"] != document::binding(input)
            || review.value["observation"] != document::binding(report)
            || review.value["old_failed"] != input.value["failed"]
            || review.value["original_bindings"]["runtime_registration"]
                != input.value["runtime_registration"]
        {
            return Err("续传审阅、原请求和观察没有绑定同一次中断".into());
        }
        let held = Inputs::open([input.path.clone(), report.path.clone(), review.path.clone()])?;
        let verify = || {
            held.check()?;
            for file in [input, report, review] {
                file.assert_unchanged()?;
            }
            check()
        };
        verify()?;
        let checkpoint = || {
            held.check_identities()?;
            check()
        };
        let result = super::session(
            backend,
            input,
            evidence_dir,
            &checkpoint,
            super::Operation::Resume(&approved),
        );
        let (copy, original) = combine(result, verify())?;
        original.check(false)?;
        Ok(
            json!({"kind":"interrupted-measurement-object-continuation","format_version":1,
            "observation":document::binding(report),"review":document::binding(review),
            "copy":copy,"product_updated":false,"restore_qualified":false,
            "measurement_qualified":false,"automatic_retry_permitted":false}),
        )
    }
}

#[cfg(windows)]
pub(super) struct Approved<'a> {
    report: &'a Document,
    report_sha256: &'a str,
    review: &'a Document,
    authority: &'a Document,
    pub(super) generation: Option<&'a Generation>,
}

// 仅包围原三锁内的这一次续传。Scope 在首尾按原规则重建库存，运行登记的
// Window::direct 仍独立读取，不借用这里的源码。与它重叠的调用由 Scope 拒绝。
#[cfg(windows)]
pub(super) fn hold_scope(
    scope: &mut Scope,
    execution: &Path,
    boundary: impl Fn() -> Result<()>,
) -> Result<()> {
    boundary()?;
    scope.hold_windows_sources(&[execution])?;
    boundary()
}

#[cfg(windows)]
pub(super) fn finish_scope<T>(result: Result<T>, scope: &Scope) -> Result<T> {
    use crate::recovery::runtime::restore_guard::TerminalFailure;
    match scope.assert_unchanged_full() {
        Ok(()) => result,
        Err(cause) => Err(TerminalFailure {
            first: result.err(),
            label: "续传维护源码完整终检失败",
            cause,
        }
        .into()),
    }
}

#[cfg(windows)]
pub(super) struct Runtime<'a> {
    pub(super) approved: &'a Approved<'a>,
    pub(super) checkpoint: &'a dyn Fn(RestoreChecks<'_>) -> Result<Value>,
    pub(super) export: Option<&'a HeldPayloads>,
    pub(super) check: &'a dyn Fn() -> Result<()>,
}

#[cfg(windows)]
impl Runtime<'_> {
    pub(super) fn run(
        &self,
        state: &ObservationState<'_>,
        stage: &Cell<&'static str>,
        locks: (&Storage, &Storage),
        target: &ReferenceTarget<'_>,
        scope: &Scope,
        check: &(dyn Fn() -> Result<()> + Sync),
    ) -> Result<Value> {
        let snapshot = state.snapshot;
        let observation = Observation {
            backend: state.backend,
            target,
            scope,
            reference: snapshot.plan(),
            manifest: snapshot.manifest(),
            plan: snapshot.target(),
        };
        super::continuation_review::absent(path(&snapshot.plan()["work_dir"])?)?;
        let full = || {
            (self.check)()?;
            check()?;
            snapshot.check_runtime(&(self.checkpoint)(RestoreChecks::default())?)?;
            target.check()?;
            check()
        };
        stage.set("续传原始前像与备份任务");
        full()?;
        let (before, after) = expected_images::expected_images(
            snapshot.plan(),
            &snapshot.manifest().value,
            target.initialized(),
        )?;
        let work = path(&snapshot.plan()["work_dir"])?;
        let file = observations::read_image(
            state.backend,
            work,
            "before",
            &state.original.failed.value["resource_images"]["before"],
            snapshot.target(),
        )?;
        let original = || {
            observations::check_image(
                state.backend,
                &file,
                &before,
                target.initialized_directory(),
                target.inputs().request,
                None,
            )
        };
        original()?;
        let ordered = super::super::model::resources(&json!({
            "plan":snapshot.plan(),"root":snapshot.root(),"manifest":snapshot.manifest().value}))?;
        let tasks = document::array(&ordered, "原恢复任务")?;
        if tasks.len() != 260 {
            return Err("续传缺少四库或完整对象".into());
        }
        let mutex = Mutex::new(());
        let serial = || {
            let _lock = mutex.lock().map_err(|_| "续传采集检查点中断")?;
            check()
        };
        stage.set("续传同锁完整前像");
        let image = observation.interrupted(
            &state.directory.join("before"),
            &after,
            &tasks[4..],
            &serial,
        )?;
        let (_, captured) =
            document::bound_file(state.backend, &image.proof["resource_image"], "续传前像")?;
        full()?;
        stage.set("续传原观察、授权审阅和任务范围");
        let bindings = snapshot.bindings();
        let evidence = Evidence {
            plan: snapshot.plan(),
            manifest: snapshot.manifest(),
            bindings: &bindings,
            failed: &state.original.failed,
            writes: &state.original.writes,
            report: self.approved.report,
            report_sha256: self.approved.report_sha256,
            current_summary: &image.summary,
            current_image: &captured.value["image"],
        };
        let plan = Plan::derive(&evidence, &ordered)?;
        let ledger = path(&plan.registration()["directory"])?;
        let remaining = plan.remaining(ledger, plan.registration())?;
        let proof = review_files(state, &self.approved.review.value)?;
        let review = &self.approved.review.value;
        let scoped;
        let scope_review = if let Some(generation) = self.approved.generation {
            generation.fifth().verify_approval(
                Some(&PINS),
                self.approved.authority,
                self.approved.report,
                self.approved.review,
                plan.registration(),
                &ordered,
            )?;
            scoped = reviewed_range(review)?;
            &scoped
        } else {
            review
        };
        validate_review(
            scope_review,
            plan.registration(),
            &image.summary,
            &snapshot.plan()["source"]["scope_id"],
            &proof.index.value,
            remaining,
        )?;
        image.check()?;
        captured.assert_unchanged()?;
        let ready = || {
            (self.check)()?;
            check()?;
            proof.held.check_identities()?;
            captured.assert_unchanged()
        };
        stage.set("续传持有原件与源目标服务");
        let provisional = self.protected(state, locks, &ready, target, |guard| {
            guard()?;
            stage.set("续传唯一账本登记");
            common::ensure_new_directory(state.backend, ledger, "续传唯一账本")?;
            let root = Inputs::directory(ledger)?;
            let file = ledger.join("registration.json");
            publish_verified(&file, plan.registration(), || {
                root.check()?;
                ready()?;
                Ok(true)
            })?;
            let registration = document::read(&file, state.backend, "续传登记")?;
            root.check()?;
            stage.set("续传对象条件创建");
            let outcome = continuation_objects::run(&plan, &registration, target, snapshot, guard);
            combine(outcome, root.check())
        })?;
        stage.set("续传对象账本和完整后像");
        let inventory = tree::snapshot(state.backend, ledger, false)?;
        let held = Inputs::open(tree::files(ledger, &inventory)?)?;
        full()?;
        let descriptor = observation.measurement(
            &state.directory.join("restore-candidate-after"),
            &after,
            &serial,
        )?;
        let result = observations::read_image(
            state.backend,
            state.directory,
            "after",
            &descriptor,
            snapshot.target(),
        )?;
        observations::check_image(
            state.backend,
            &result,
            &after,
            target.initialized_directory(),
            target.inputs().request,
            Some(observations::ObjectPlan {
                manifest: &snapshot.manifest().value,
                reference: snapshot.plan(),
                generation: &target.initialized()["generation"],
            }),
        )?;
        check_object_metadata(state.backend, &result, &tasks[4..])?;
        full()?;
        proof.held.check()?;
        held.check()?;
        if tree::snapshot(state.backend, ledger, false)? != inventory {
            return Err("续传账本在后像核验中变化".into());
        }
        original()?;
        image.check()?;
        result.assert_unchanged()?;
        ready()?;
        let mut completed = json!({"before":image.proof,"after":descriptor,"provisional":provisional,
            "ledger_sha256":document::hash(&inventory)?,"preserved_objects":39,"conditional_creates":217});
        if self.approved.generation.is_some() {
            let files = tree::snapshot(state.backend, state.directory, false)?;
            completed["evidence_sha256"] = json!(document::hash(&files)?);
            ready()?;
        }
        Ok(completed)
    }

    fn protected(
        &self,
        state: &ObservationState<'_>,
        locks: (&Storage, &Storage),
        live: &dyn Fn() -> Result<()>,
        target: &ReferenceTarget<'_>,
        write: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<Value>,
    ) -> Result<Value> {
        let backend = state.backend;
        let snapshot = state.snapshot;
        let (source_storage, storage) = locks;
        let export = self.export.ok_or("缺少已持有的直接来源导出")?;
        let history = RestoreHistory::open(
            backend,
            path(&snapshot.plan()["work_dir"])?,
            storage,
            Some(source_storage),
            snapshot.candidate(),
        )?
        .ok_or("缺少独立源服务保护")?;
        let result = (|| {
            frozen::verify_with_payloads(backend, snapshot.source_export(), Some(export))?;
            let backup = HeldArtifacts::open(snapshot.root(), &snapshot.manifest().value)?;
            let result = super::super::with_source(backend, snapshot.target_request(), |source| {
                let source = source.ok_or("缺少测量目标执行来源")?;
                let candidate = HeldCandidate::open(snapshot.candidate().ok_or("缺少候选来源")?)?;
                let result = (|| {
                    let projection = Projection::open(
                        backend,
                        snapshot.target_request(),
                        snapshot.build_bridges(),
                    )?
                    .hold_prepare(
                        &snapshot.binding().initialized,
                        &snapshot.target_request().document.value,
                        storage,
                    )?;
                    let checks = RestoreChecks {
                        projection: Some(&projection),
                        source: Some(source),
                        backup: Some(&backup),
                        candidate: Some(&candidate),
                        export: Some(export),
                    };
                    let timings = super::super::independent::checkpoints::Checkpoints::new(
                        "measurement-continuation",
                    );
                    let execute = |check_target: &dyn Fn() -> Result<()>| {
                        let guard = || {
                            live()?;
                            let runtime = timings.check(
                                || (self.checkpoint)(RestoreChecks::default()),
                                || {
                                    history.checkpoint(|| {
                                        source.with_restore_checkpoint(|| (self.checkpoint)(checks))
                                    })
                                },
                            )?;
                            super::super::inputs::check_runtime(
                                snapshot.registration(),
                                snapshot.target(),
                                &runtime,
                            )?;
                            check_target()?;
                            live()
                        };
                        write(&guard)
                    };
                    let outcome = match self.approved.generation {
                        Some(generation) => target.with_fifth_history(
                            storage,
                            &projection,
                            generation,
                            live,
                            execute,
                        ),
                        None => execute(&|| target.check()),
                    };
                    combine(outcome, projection.check_end())
                })();
                combine(result, candidate.check_end())
            });
            combine(result, backup.check_end())
        })();
        combine(combine(result, export.check_end()), history.finish())
    }
}

#[cfg(windows)]
pub(super) fn check_object_metadata(
    backend: &Path,
    after: &Document,
    tasks: &[Value],
) -> Result<()> {
    let receipts = document::array(&after.value["object_observations"], "完整后像对象观察")?;
    if tasks.len() != 256 || receipts.len() != tasks.len() + 1 {
        return Err("完整后像缺少全部对象或最终 HEAD".into());
    }
    check_receipt_metadata(backend, &receipts[..tasks.len()], tasks)
}

#[cfg(windows)]
pub(super) fn check_receipt_metadata(
    backend: &Path,
    receipts: &[Value],
    tasks: &[Value],
) -> Result<()> {
    if tasks.len() != receipts.len() {
        return Err("对象元数据收据数量不匹配".into());
    }
    for (binding, task) in receipts.iter().zip(tasks) {
        let (_, receipt) = document::bound_file(backend, binding, "对象后像")?;
        let (_, capture) =
            document::bound_file(backend, &receipt.value["capture"], "对象后像元数据")?;
        if receipt.value["resource"]["bucket"] != task["bucket"]
            || receipt.value["resource"]["key"] != task["key"]
            || capture.value["metadata"] != super::native::metadata::copy(&task["metadata"])?
        {
            return Err("后像对象顺序、键或元数据与原索引不符".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
struct ReviewFiles {
    held: Inputs,
    index: Document,
}

#[cfg(windows)]
fn review_files(state: &ObservationState<'_>, review: &Value) -> Result<ReviewFiles> {
    let snapshot = state.snapshot;
    let work = path(&snapshot.plan()["work_dir"])?;
    let (_, index) = document::bound_file(state.backend, &review["upload_index"], "审阅索引")?;
    if index.path != snapshot.root().join("objects/uploads/index.json") {
        return Err("审阅索引不属于原备份".into());
    }
    let mut paths = vec![index.path.clone()];
    let sql = document::array(&review["four_sql_evidence"], "审阅四库")?;
    if sql.len() != 4 {
        return Err("审阅四库证据不全".into());
    }
    for (slot, descriptor) in sql.iter().enumerate() {
        let (binding, file) = document::bound_file(state.backend, descriptor, "审阅 SQL 结果")?;
        if file.path.parent() != Some(work)
            || binding.sha256 != state.original.writes["bindings"][slot]["diagnostic_sha256"]
            || file.value["status"] != "exited_zero"
            || file.value["returncode"] != 0
        {
            return Err("审阅 SQL 结果与原始四库写入不符".into());
        }
        paths.push(file.path);
    }
    let held = Inputs::open(paths)?;
    index.assert_unchanged()?;
    Ok(ReviewFiles { held, index })
}

// 原始 v2 字节和独立批准已单独验证，提取共有字段复用旧版的 SQL 和逐对象核对。
#[cfg(any(windows, test))]
pub(super) fn reviewed_range(review: &Value) -> Result<Value> {
    let mut range = review.clone();
    if range["format_version"] != 2
        || [
            "automatic_retry_permitted",
            "measurement_qualified",
            "restore_qualified",
            "successor_authorized",
        ]
        .iter()
        .any(|&name| range[name] != false)
    {
        return Err("第五代审阅版本或权限不符".into());
    }
    let fields = range.as_object_mut().ok_or("缺少第五代审阅")?;
    for key in [
        "automatic_retry_permitted",
        "current",
        "current_generation_sha256",
        "current_image_sha256",
        "current_state",
        "directory",
        "marker_close",
        "measurement_qualified",
        "pending_count",
        "pending_sha256",
        "reference_plan",
        "registration",
        "restore_qualified",
        "source_export_sha256",
        "source_scope",
        "successor_authorized",
    ] {
        fields
            .remove(key)
            .filter(|v| !v.is_null())
            .ok_or("第五代审阅缺少必需绑定")?;
    }
    range["format_version"] = json!(1);
    Ok(range)
}

#[cfg(any(windows, test))]
pub(super) fn validate_review(
    review: &Value,
    registration: &Value,
    summary: &Value,
    source: &Value,
    index: &Value,
    tasks: &[Value],
) -> Result<()> {
    document::exact(
        review,
        &[
            "kind",
            "format_version",
            "ready_for_execution",
            "remote_writes",
            "scope",
            "operation",
            "if_none_match",
            "preserved_objects",
            "old_failed",
            "observation_request",
            "observation",
            "manifest",
            "upload_index",
            "original_bindings",
            "generation_sha256",
            "image_sha256",
            "four_sql_evidence",
            "pending",
        ],
        "续传审阅",
    )?;
    let entries = document::array(&index["entries"], "原上传索引")?;
    let pending = document::array(&review["pending"], "审阅缺项")?;
    if review["format_version"] != 1
        || review["kind"] != "p16-r2-object-reconciliation-review"
        || review["ready_for_execution"] != false
        || review["remote_writes"] != 0
        || review["operation"] != "conditional_create_missing_objects_only"
        || review["if_none_match"] != "*"
        || review["preserved_objects"] != 39
        || review["scope"] != registration["scope_id"]
        || review["original_bindings"] != registration["bindings"]
        || review["observation"] != registration["report"]
        || review["old_failed"] != registration["failed"]
        || review["manifest"] != registration["manifest"]
        || review["generation_sha256"] != summary["generation_sha256"]
        || review["image_sha256"] != summary["image_sha256"]
        || tasks.len() != 217
        || pending.len() != 217
        || entries.len() != 256
    {
        return Err("审阅与中断来源、代次、范围或操作不符".into());
    }
    let prefix = format!("{}/", document::text(source, "原范围")?);
    let scope = document::text(&review["scope"], "目标范围")?;
    for (index, task) in tasks.iter().enumerate() {
        let source = &entries[index + 39];
        let key = document::text(&source["key"], "上传来源键")?
            .strip_prefix(&prefix)
            .ok_or("上传索引越界")?;
        if task["bucket"] != "uploads"
            || task["key"] != format!("{scope}/{key}")
            || task["relative"] != source["file"]
            || task["metadata"]["ContentType"] != source["content_type"]
            || pending[index]
                != json!({"ordinal":index+40,"bucket":task["bucket"],"target_key":task["key"],
                "source_key":source["key"],"backup_file":source["file"],"bytes":source["bytes"],
                "sha256":source["sha256"],"content_type":source["content_type"]})
        {
            return Err("审阅剩余对象与原索引或有序任务不符".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_run.rs"]
mod tests;
