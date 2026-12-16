//! 仅受理已封口且确认为空的第五阶段独立副本观察。服务目录固定唯一意图，不按输出路径重试。
use super::super::{combine, marker, protected_file};
use super::{
    Document, Evidence, Path, Result, Value, binding, check_marker_layout, common, document,
    empty_image, hash, input::Source, json, live, session, text,
};
use crate::recovery::clone::native::{
    json as journal,
    lifecycle::lock::{ProcessGuard, RunLock},
    target_verify::{
        guard::Inputs,
        storage::{StorageInputs, StorageObserver, SystemObserver},
        tree,
    },
};
use std::path::PathBuf;

mod evidence;
mod ledger;
use evidence::{Approved, Image};
use ledger::Ledger;

// 仅限这份正式目标、原中断观察和唯一已批准的双服务重启。后继登记不能覆盖本轮授权。
pub(in crate::recovery) const PLAN: &str =
    "3e0dc17b9fabb98f3779363bf1c3093ff39bb6d660cb452732e9ad9918cb951b";
pub(in crate::recovery) const REPORT: &str =
    "79b8369fef1642b7024368d327e876365570ec8103ffe9b9fb8e632d5eb2b772";
pub(in crate::recovery) const STATE: &str =
    "d02bbbe82c515da90e89f7b42d8e8ac0e3e3471b61a1ac1d6a76d03a853f9222";

pub(in crate::recovery) fn signed_observation(report: &Path, path: &Path) -> Result<Value> {
    let original = report.with_file_name("r2-postrestart-observation-r1.json");
    if path != original || report == original {
        return Err("仅允许原报告同级已登记的测量副本空像签收".into());
    }
    Ok(json!({"path":original,"bytes":77_870u64,
        "sha256":"93ed32b4daf1af819e348b160bcecbe52ed23d73f0a6e8ff85d3fa4e3dba229e"}))
}

pub(in crate::recovery) fn receipt(
    original: &Value,
    observed: &Value,
    summary: &Value,
    image: &Value,
) -> Result<Value> {
    if observed["target_plan"] != original["target_plan"]
        || observed["target_plan"]["sha256"] != PLAN
        || observed["report"]["sha256"] != REPORT
        || observed["state"]["sha256"] != STATE
        || image["inventory"]["report"] != observed["report"]
        || image["inventory"]["target_plan"] != observed["target_plan"]
        || image["binding"] != *observed
        || summary["binding_sha256"] != hash(observed)?
        || summary["image_sha256"] != hash(image)?
        || summary["inventory_sha256"] != hash(&image["inventory"])?
        || summary["files_sha256"] != image["files_sha256"]
        || summary["inventory_files_sha256"] != image["inventory"]["files_sha256"]
        || summary["redis_sha256"] != hash(&image["redis"])?
        || !matches!(
            summary["redis_state"].as_str(),
            Some("empty" | "registered_markers")
        )
        || summary["marker_write_authorized"] != false
        || summary["databases"] != 4
        || summary["buckets"] != 5
        || summary["present"] != 39
        || summary["absent"] != 217
        || image["remote_writes"] != 0
        || image["inventory"]["remote_writes"] != 0
        || summary["remote_writes"] != 0
        || summary["restore_qualified"] != false
        || summary["measurement_qualified"] != false
    {
        return Err("测量接续观察范围、原始绑定或完整现场像摘要不一致".into());
    }
    Ok(json!({
        "format_version":1,"kind":"measurement-restart-observation","status":"observed",
        "runtime_registration":original["registration"],"binding":observed,
        "summary":summary,"image":image,"remote_writes":0,"copy_complete":false,
        "successor_authorized":false,"marker_write_authorized":false,"automatic_retry_permitted":false,
        "restore_qualified":false,"measurement_qualified":false,
    }))
}

type Guard<'a> = dyn Fn() -> Result<()> + Sync + 'a;

// 外层必须用正式登记的固定摘要构造 signed，且整个调用处于原运行登记的 with_observation_owner 内。
// authority 复核该所有者、目标、运行登记与三个业务角色仍未启动的现场。
pub(in crate::recovery) fn execute(
    source: &Source<'_>,
    signed: &Value,
    directory: &Path,
    authority: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    with_scope(
        source,
        signed,
        directory,
        authority,
        |scope, controller, before, after, full| scope.run(controller, before, after, full),
    )
}

pub(in crate::recovery) fn review(
    source: &Source<'_>,
    signed: &Value,
    directory: &Path,
    authority: &dyn Fn() -> Result<()>,
    close: &Value,
) -> Result<Value> {
    with_scope(
        source,
        signed,
        directory,
        authority,
        |scope, _, dirs, _, full| {
            let ledger = Ledger::open(scope)?.ok_or("审阅要求已封口的两标记账本")?;
            let guard = || {
                (scope.dynamic)()?;
                ledger.check(scope)
            };
            full()?;
            guard()?;
            let mut observed =
                session::capture(scope.backend, dirs.0, dirs.1, scope.evidence, &guard)?;
            guard()?;
            scope.approved.compare(&observed.image)?;
            let current = Image::open(scope.backend, dirs.0, observed.image.clone())?;
            let verified = ledger.reconcile(scope, &current)?;
            if !verified_close(&verified, close) || current.redis() != scope.approved.expected() {
                return Err("本次测量实像与唯一两标记确认结果不一致".into());
            }
            let binding = &observed.image["binding"];
            observed.summary["binding_sha256"] = json!(hash(binding)?);
            observed.summary["redis_state"] = json!("registered_markers");
            observed.summary["marker_write_authorized"] = json!(false);
            let original = json!({"registration":close["runtime_registration"],"target_plan":close["target_plan"]});
            let value = receipt(&original, binding, &observed.summary, &observed.image)?;
            full()?;
            current.finish(scope.backend)?;
            guard()?;
            Ok(value)
        },
    )
}

fn verified_close(verified: &Value, close: &Value) -> bool {
    let operation = &close["operation"];
    close["status"] == "confirmed"
        && operation["status"] == "confirmed"
        && operation["remote_writes"] == 1
        && verified["remote_writes"] == 0
        && verified["status"] == "observed_only"
        && verified["original_status"] == "confirmed"
        && verified["redis_state"] == "registered_markers"
        && ["intent", "result"]
            .into_iter()
            .all(|name| verified[name].is_object() && verified[name] == operation[name])
}

fn with_scope(
    source: &Source<'_>,
    signed: &Value,
    directory: &Path,
    authority: &dyn Fn() -> Result<()>,
    operation: impl FnOnce(
        &Scope<'_>,
        &Value,
        (&Path, &Path),
        (&Path, &Path),
        &dyn Fn() -> Result<()>,
    ) -> Result<Value>,
) -> Result<Value> {
    authority()?;
    let Source { backend, run, .. } = *source;
    if source.plan["sha256"] != PLAN
        || source.report["sha256"] != REPORT
        || source.state["sha256"] != STATE
    {
        return Err("两标记接续未绑定批准的原计划、中断观察与唯一第五阶段".into());
    }
    let report = document::binding_shape(source.report, "中断观察")?;
    let observation = document::binding_shape(signed, "原测量副本空像签收")?;
    if signed_observation(&report.path, &observation.path)? != *signed {
        return Err("测量空像签收路径、长度或摘要不属于本次授权".into());
    }
    common::local_directory(backend, run, "原测量服务运行目录")?;
    let control = ProcessGuard::acquire_existing(run)?;
    let manifest = session::select(source)?;
    let mysql = session::outputs(backend, directory, source.report)?;
    let after = directory.with_added_extension("after");
    let after_mysql = session::outputs(backend, &after, source.report)?;
    let lock = RunLock::claim(run)?;
    let guard = || {
        control.check_named(run, "run-control.guard")?;
        lock.verify()?;
        if lock.owner["manifest_sha256"] != manifest["sha256"] {
            return Err("两标记接续锁与服务清单不一致".into());
        }
        Ok(())
    };
    let result = (|| {
        let loaded = source.load(&guard)?;
        loaded.with_verified(|evidence, model| {
            let approved = Approved::open(backend, evidence, model.binding(), signed)?;
            session::with_work(backend, evidence, |reference, owner| {
                let work = Path::new(text(&reference["work_dir"], "原恢复目录")?);
                let services = session::registered(backend, run, evidence, reference)?;
                let dynamic = || {
                    loaded.checkpoint()?;
                    owner.check(work, reference)?;
                    approved.check()?;
                    session::current(backend, &services)?;
                    loaded.checkpoint()?;
                    owner.check(work, reference)
                };
                let full = || {
                    authority()?;
                    dynamic()?;
                    let status =
                        crate::recovery::fixture_control::services::lifecycle::query::dispatch(
                            backend,
                            "service-observe",
                            &json!({"services":services}),
                        );
                    session::running(&combine(status, dynamic())?)?;
                    approved.finish(backend)?;
                    authority()
                };
                let scope = Scope {
                    backend,
                    run,
                    work,
                    evidence,
                    approved: &approved,
                    dynamic: &dynamic,
                };
                let result = operation(
                    &scope,
                    &lock.owner,
                    (directory, &mysql),
                    (&after, &after_mysql),
                    &full,
                );
                combine(result, full())
            })
        })
    })();
    let result = combine(combine(result, guard()), authority());
    combine(combine(result, lock.release()), control.check())
}

struct Scope<'a> {
    backend: &'a Path,
    run: &'a Path,
    work: &'a Path,
    evidence: &'a Evidence<'a>,
    approved: &'a Approved,
    dynamic: &'a Guard<'a>,
}

impl Scope<'_> {
    fn run(
        &self,
        controller: &Value,
        before: (&Path, &Path),
        after: (&Path, &Path),
        full: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let existing = Ledger::open(self)?;
        let guard = || {
            (self.dynamic)()?;
            match &existing {
                Some(ledger) => ledger.check(self),
                None => check_marker_layout(self.run, self.work, None),
            }
        };
        full()?;
        guard()?;
        let observed = Image::capture(self, before, &guard)?;
        full()?;
        guard()?;
        if let Some(ledger) = &existing {
            return ledger.reconcile(self, &observed);
        }
        if observed.redis() != &empty_image() {
            return Err("原空像已变化且未核实意图，禁止补写或采用".into());
        }
        let ledger = Ledger::create(self, controller, &observed)?;
        let guard = || {
            ledger.check(self)?;
            observed.check()?;
            (self.dynamic)()
        };
        let mut started = false;
        let dispatched = self.apply(before.0, &guard, &mut started, full);
        // 失响也继续独立完整核验，绝不能据此将未确认响应改判为正常写入。
        let captured = (|| {
            guard()?;
            Image::capture(self, after, &guard)
        })();
        let finish = (|| {
            full()?;
            observed.finish(self.backend)?;
            guard()
        })();
        let checked = combine(captured, finish);
        let post = checked.as_ref().ok();
        let status = outcome(
            started,
            &dispatched,
            post.map(Image::redis),
            self.approved.expected(),
        );
        let recorded = (|| {
            guard()?;
            ledger.record(self, status, post)
        })();
        let result = combine(dispatched, checked.map(|_| ()));
        match result {
            Err(error) => combine(Err(error), recorded.map(|_| ())),
            Ok(()) if status != "confirmed" => combine(
                Err("后像未确认原两标记，保留未知写入，禁止重发".into()),
                recorded.map(|_| ()),
            ),
            Ok(()) => recorded,
        }
    }

    fn apply(
        &self,
        directory: &Path,
        guard: &Guard<'_>,
        started: &mut bool,
        full: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let evidence = self.evidence;
        let environment =
            common::environment(self.backend, &evidence.registration.value["environment"])?;
        if environment.get("APP_ENV").map(String::as_str) != Some("test") {
            return Err("两标记接续要求原 test 环境".into());
        }
        let inputs = StorageInputs {
            backend: self.backend,
            request: &evidence.request.value,
            environment: &environment,
            observation_dir: directory,
        };
        let selected = &evidence.generation.value["redis"]["runtime"]["redis"];
        let expected = self.approved.expected();
        let before_send = || {
            guard()?;
            full()?;
            guard()
        };
        let read = |command: &mut dyn FnMut(&[&str]) -> Result<Value>| {
            live::read_markers(&inputs, selected, expected, guard, command)
        };
        before_send()?;
        let sent = SystemObserver.redis_window(&inputs, selected, |command| {
            dispatch(
                &evidence.request.value,
                expected,
                started,
                &before_send,
                &read,
                command,
            )
        });
        combine(sent, guard())?;
        let current = SystemObserver.redis_window(&inputs, selected, read);
        if combine(current, guard())? != *expected {
            return Err("重新认证后的完整标记像不同，保留未知写入".into());
        }
        Ok(())
    }
}

type Command<'a> = dyn FnMut(&[&str]) -> Result<Value> + 'a;
fn dispatch(
    request: &Value,
    expected: &Value,
    started: &mut bool,
    check: &dyn Fn() -> Result<()>,
    read: &dyn for<'a> Fn(&'a mut Command<'a>) -> Result<Value>,
    command: &mut Command<'_>,
) -> Result<()> {
    if *started || read(command)? != empty_image() {
        return Err("已有发送记录或同连接空前像不符，禁止发送".into());
    }
    check()?;
    *started = true;
    if marker::rebind(request, command)?.as_str() != Some("2") {
        return Err("原子命令未返回两项确认，结果未知，禁止重发".into());
    }
    if read(command)? != *expected {
        return Err("同连接标记读回未确认，结果未知，禁止重发".into());
    }
    check()
}

fn outcome(
    started: bool,
    sent: &Result<()>,
    observed: Option<&Value>,
    expected: &Value,
) -> &'static str {
    if !started {
        "blocked_before_write"
    } else if sent.is_ok() && observed == Some(expected) {
        "confirmed"
    } else {
        "unknown"
    }
}

// 三锁释放后只重读本地签收与实像。任何终检或发布失败均不可据内层结果签发下一步。
pub(in crate::recovery) fn verify_publication(
    backend: &Path,
    run: &Path,
    signed: &Value,
    directory: &Path,
    operation: &Value,
) -> Result<()> {
    let (_, original) = document::bound_file(backend, signed, "受管测量观察签收")?;
    let root = run.join("target-cache-markers");
    common::local_directory(backend, &root, "两标记签收目录")?;
    let directory_guard = Inputs::directory(&root)?;
    let has_result = !operation["result"].is_null();
    let members = || -> Result<()> {
        directory_guard.check_identities()?;
        if ledger::layout(&ledger::names(&root)?)? != has_result {
            return Err("标记签收成员漂移，禁止采用".into());
        }
        Ok(())
    };
    members()?;
    let read = |key: &str| -> Result<Document> {
        let binding = document::binding_shape(&operation[key], "两标记操作签收")?;
        if binding.path != root.join(format!("{key}.json")) {
            return Err("两标记操作不属于固定目录".into());
        }
        protected_file(backend, &binding.path)?;
        Ok(document::bound_file(backend, &operation[key], "两标记操作签收")?.1)
    };
    let intent = read("intent")?;
    let result = has_result.then(|| read("result")).transpose()?;
    let confirm = operation["status"] == "confirmed";
    let current = &operation["current"];
    if intent.value["observation"] != *signed
        || intent.value["binding"] != original.value["binding"]
        || intent.value["before"]["image"]["redis"] != empty_image()
        || result
            .as_ref()
            .is_some_and(|doc| doc.value["intent"] != operation["intent"])
        || (confirm
            && (operation["remote_writes"] != 1
                || result.as_ref().is_none_or(|doc| {
                    doc.value["status"] != "confirmed" || doc.value["after"] != *current
                })
                || intent.value["before"]["directory"] != json!(directory)
                || current["directory"] != json!(directory.with_added_extension("after"))
                || current["image"]["redis"] != intent.value["expected"]))
        || (!confirm
            && (operation["status"] != "observed_only"
                || operation["remote_writes"] != 0
                || current["directory"] != json!(directory)))
    {
        return Err("两标记意图、结果、空前像或实时后像绑定不同，禁止签收".into());
    }
    let verify = |desc: &Value| -> Result<()> {
        let path = Path::new(text(&desc["directory"], "两标记现场像目录")?);
        if path.parent() != original.path.parent() || desc["image_sha256"] != hash(&desc["image"])?
        {
            return Err("两标记现场像目录或摘要不符".into());
        }
        evidence::equivalent(&original.value["image"], &desc["image"])?;
        Image::open(backend, path, desc["image"].clone())?;
        Ok(())
    };
    Image::open(
        backend,
        &original.path.with_added_extension("observations"),
        original.value["image"].clone(),
    )?;
    verify(&intent.value["before"])?;
    if let Some(saved) = &result {
        let post = &saved.value["after"];
        if !post.is_null() && post != current {
            verify(post)?;
        }
        saved.assert_unchanged()?;
    }
    verify(current)?;
    original.assert_unchanged()?;
    intent.assert_unchanged()?;
    members()
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/clone/native/copy_transfer/marker_recovery/measurement/rebind.rs"]
mod tests;
