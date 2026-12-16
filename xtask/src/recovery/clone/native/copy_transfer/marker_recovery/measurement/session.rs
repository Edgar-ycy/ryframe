//! 测量副本只读会话。复用原服务控制锁和参考目录所有者，禁止签发写入权限。
use super::super::{absent, combine};
use super::{
    Evidence, Path, Result, Value, binding, common, document, hash, input::Source, json, live,
    state, text,
};
use crate::local_test_path::{LocalTestPathKind, validate_local_test_path};
use crate::recovery::{
    clone::native::{
        lifecycle::lock::{ProcessGuard, RunLock},
        target_verify::{guard::Inputs, input::request_review::Kind, tree},
    },
    fixture_control::services::lifecycle::{no_close_receipts, query, readonly::process},
    source::evidence::reference_workflow::{OwnedWork, verify_measurement_inventory},
};
use std::{collections::BTreeSet, net::Ipv4Addr, path::PathBuf};

/// 仅 summary 可对外展示，完整像和绑定留给本机控制器单独封口。
pub(in crate::recovery) struct Observation {
    pub(in crate::recovery) summary: Value,
    pub(in crate::recovery) image: Value,
    pub(in crate::recovery) binding: Value,
}

pub(in crate::recovery) fn observe(
    backend: &Path,
    run: &Path,
    plan: &Value,
    report: &Value,
    state: &Value,
    directory: &Path,
) -> Result<Observation> {
    let source = Source {
        backend,
        run,
        plan,
        report,
        state,
    };
    common::local_directory(backend, run, "测量服务运行目录")?;
    let control = ProcessGuard::acquire_existing(run)?;
    let manifest = select(&source)?;
    let mysql = outputs(backend, directory, report)?;
    control.check()?;
    let lock = RunLock::claim(run)?;
    let guard = || {
        control.check_named(run, "run-control.guard")?;
        lock.verify()?;
        if lock.owner["manifest_sha256"] != manifest["sha256"] {
            return Err("测量独占锁与原服务清单不同".into());
        }
        Ok(())
    };
    let result = (|| {
        let loaded = source.load(&guard)?;
        loaded.with_verified(|evidence, model| {
            with_work(backend, evidence, |reference, owner| {
                let work = Path::new(text(&reference["work_dir"], "原工作目录")?);
                let check = || {
                    loaded.checkpoint()?;
                    super::check_marker_intents(run, work)?;
                    owner.check(work, reference)
                };
                check()?;
                let services = registered(backend, run, evidence, reference)?;
                let dynamic = || {
                    check()?;
                    current(backend, &services)?;
                    check()
                };
                let full = || {
                    dynamic()?;
                    let status =
                        query::dispatch(backend, "service-observe", &json!({"services":services}));
                    running(&combine(status, dynamic())?)
                };
                let observation = checked(&full, || {
                    capture(backend, directory, &mysql, evidence, &dynamic)
                })?;
                let binding = model.binding().clone();
                let mut summary = observation.summary;
                summary["binding_sha256"] = json!(hash(&binding)?);
                summary["redis_state"] =
                    json!(model.classify(&observation.image["redis"], run, work)?);
                summary["marker_write_authorized"] = json!(false);
                Ok(Observation {
                    summary,
                    image: observation.image,
                    binding,
                })
            })
        })
    })();
    let result = combine(result, guard());
    combine(combine(result, lock.release()), control.check())
}

pub(super) fn outputs(backend: &Path, directory: &Path, report: &Value) -> Result<PathBuf> {
    let parent = document::binding_shape(report, "原观察绑定")?.path;
    if directory.parent() != parent.parent() {
        return Err("测量副本须在原观察同级创建两份独立的新观察目录".into());
    }
    let mut sibling = directory.as_os_str().to_owned();
    sibling.push(".mysql");
    let mysql = PathBuf::from(sibling);
    for path in [directory, mysql.as_path()] {
        validate_local_test_path(path, backend, LocalTestPathKind::NewDirectory)?;
    }
    Ok(mysql)
}

pub(super) fn capture(
    backend: &Path,
    directory: &Path,
    mysql: &Path,
    evidence: &Evidence<'_>,
    guard: &(dyn Fn() -> Result<()> + Sync),
) -> Result<live::Observation> {
    let inventory = checked(guard, || {
        verify_measurement_inventory(backend, evidence.report, mysql, guard)
    })?;
    let held = Inputs::directory(mysql)?;
    let receipt = mysql.join("inventory/inventory.json");
    let file = Inputs::hold_file(&receipt)?;
    if inventory["report"] != binding(evidence.report)
        || inventory["target_plan"] != binding(evidence.plan)
        || inventory["remote_writes"] != 0
        || inventory["observations"]
            .as_object()
            .is_none_or(|rows| rows.len() != 4)
        || common::bound_file(backend, &inventory["receipt"], "测量四库现场签收")? != receipt
    {
        return Err("测量四库完整像、原观察、目标计划或本次签收不一致".into());
    }
    document::digest(&inventory["files_sha256"], "测量四库证据树")?;
    let checkpoint = || {
        held.check_identities()?;
        file.check_identities()?;
        guard()
    };
    let captured = live::observe(backend, directory, evidence, &checkpoint);
    let finish = (|| {
        checkpoint()?;
        file.check()?;
        if inventory["files_sha256"] != hash(&tree::snapshot(backend, mysql, false)?)? {
            return Err("测量四库观察目录成员或内容发生变化".into());
        }
        checkpoint()
    })();
    let mut observed = combine(captured, finish)?;
    observed.summary["databases"] = json!(4);
    observed.summary["inventory_sha256"] = json!(hash(&inventory)?);
    observed.summary["inventory_files_sha256"] = inventory["files_sha256"].clone();
    observed.image["inventory"] = inventory;
    observed.summary["image_sha256"] = json!(hash(&observed.image)?);
    Ok(observed)
}

// 在申请 run.lock 前先用外层独立登记的原计划和当前账本排除错选目录。
pub(super) fn select(source: &Source<'_>) -> Result<Value> {
    let backend = source.backend;
    let run = source.run;
    let (_, plan) = document::bound_file(backend, source.plan, "测量目标计划")?;
    let (_, registration) = document::bound_file(
        backend,
        &plan.value["fresh_target"]["registration"],
        "原目标登记",
    )?;
    let storage = &registration.value["storage_run"];
    let (_, manifest) = document::bound_file(backend, &storage["manifest"], "原服务清单")?;
    let (_, state) = document::bound_file(backend, source.state, "当前服务账本")?;
    let (_, review) = document::bound_file(backend, &manifest.value["review"], "原测量审阅")?;
    if plan.value["kind"] != "restore-reference-target-plan"
        || plan.value["target_side"] != "candidate"
        || registration.value["kind"] != "devex-clone-fresh-target-registration"
        || storage["path"] != json!(run)
        || manifest.path != run.join("manifest.json")
        || state.path != run.join("state.json")
        || state.value["manifest"] != binding(&manifest)
        || manifest.value["kind"] != "reference-fixture-service-run"
        || Kind::read(&review.value)? != Kind::B1RuntimeMeasurement
        || query::dispatch(backend, "service-run", &json!({"review":review.value}))? != json!(run)
    {
        return Err("测量目标计划、原夹具清单、审阅或当前账本不属于同一服务目录".into());
    }
    Ok(binding(&manifest))
}

// 历史写入清单只接受原目录成员。两次完整盘点之间由原参考锁保护全部实时访问。
pub(super) fn with_work<T>(
    backend: &Path,
    evidence: &Evidence<'_>,
    body: impl FnOnce(&Value, &OwnedWork) -> Result<T>,
) -> Result<T> {
    let report = &evidence.report.value;
    let (_, request) = document::bound_file(backend, &report["request"], "原中断观察请求")?;
    let (_, reference) =
        document::bound_file(backend, &request.value["reference_plan"], "原参考计划")?;
    let (_, begin) = document::bound_file(
        backend,
        &report["observation"]["bindings"]["begin_receipt"],
        "原开始签收",
    )?;
    let plan = &reference.value["reference_plan"];
    let work = Path::new(text(&plan["work_dir"], "原参考工作目录")?);
    if plan["target_side"] != "candidate"
        || evidence.plan.value["reference_plan_sha256"] != hash(&reference.value)?
        || begin.path != work.join("restore-begin-candidate/result.json")
    {
        return Err("原参考计划或原开始签收路径已改变".into());
    }
    let owner = OwnedWork::reenter(backend, plan, &begin.value["reference_work"])?;
    let result = checked(&|| owner.check(work, plan), || body(plan, &owner));
    drop(owner);
    combine(result, absent(&work.join(".reference-lock")))
}

fn checked<T>(check: &dyn Fn() -> Result<()>, body: impl FnOnce() -> Result<T>) -> Result<T> {
    check()?;
    combine(body(), check())
}

pub(super) fn registered(
    backend: &Path,
    run: &Path,
    evidence: &Evidence<'_>,
    plan: &Value,
) -> Result<Value> {
    let sources = &state::attempts(&evidence.state.value)?
        .last()
        .ok_or("缺少测量服务后继")?["sources"];
    let context = query::dispatch(
        backend,
        "service-context",
        &json!({
            "review":sources["review"]["path"],"environment":sources["bootstrap"]["path"]
        }),
    )?;
    if context["run"] != json!(run)
        || context["manifest"] != evidence.manifest.value
        || context["state"] != evidence.state.value
        || context["history"]["active_generation"] != binding(evidence.restart)
        || context["sources"]["review"] != sources["review"]
        || context["sources"]["bootstrap"] != sources["bootstrap"]
    {
        return Err("当前生命周期投影与已验服务后继不同".into());
    }
    let services = query::dispatch(
        backend,
        "service-registered",
        &json!({"value":context,"settled":true}),
    )?;
    let generation = &evidence.generation.value;
    let storage = &generation["rustfs"]["storage"];
    let request = &services["requests"]["rustfs"];
    let (_, original) = document::bound_file(
        backend,
        &generation["rustfs"]["request"],
        "后继对象服务请求",
    )?;
    if *request != original.value
        || request["api_url"] != plan["target"]["s3"]["endpoint"]
        || services["evidence"]["rustfs_tree"] != storage["tree"]
        || services["storage"] != *storage
        || services["tree"]["process"] != storage["identity"]
        || services["runtime"] != generation["redis"]["runtime"]
        || services["requests"]["redis"] != evidence.successor_request.value
        || services.get("cache_effective") != Some(&Value::Null)
    {
        return Err("重启的服务代次、实际端点或私有配置绑定变化".into());
    }
    Ok(services)
}

/// 只读复验已登记的双服务，调用方持有原控制、运行和参考目录锁。
pub(in crate::recovery) fn observe_running_services(
    backend: &Path,
    services: &Value,
) -> Result<()> {
    checked(&|| current(backend, services), || {
        let status = query::dispatch(backend, "service-observe", &json!({"services":services}))?;
        running(&status)
    })
}

pub(super) fn running(status: &Value) -> Result<()> {
    if *status != json!({"rustfs":"running","redis":"running","termination":null}) {
        return Err("测量现场双服务未同时存活或含终止证据".into());
    }
    Ok(())
}

pub(super) fn current(backend: &Path, services: &Value) -> Result<()> {
    let tree = &services["tree"];
    let runtime = &services["runtime"];
    let redis = Path::new(text(&runtime["output"], "后继缓存运行目录")?);
    let terminal = || {
        no_close_receipts(tree)?;
        for name in ["cancel.json", "failed.json", "exited.json"] {
            absent(&redis.join(name))?;
        }
        Ok(())
    };
    checked(&terminal, || {
        common::directory_identity(backend, &services["requests"]["rustfs"]["data_directory"])?;
        common::bound_file(
            backend,
            &runtime["redis"]["configuration"],
            "Redis 后继配置",
        )?;
        check_members(services, process::require, |identity, port| {
            process::start_listener_at(identity, Ipv4Addr::LOCALHOST.into(), port)
        })
    })
}

fn check_members(
    services: &Value,
    require: impl Fn(&Value) -> Result<()>,
    listener: impl Fn(&Value, u16) -> Result<bool>,
) -> Result<()> {
    let tree = &services["tree"];
    let runtime = &services["runtime"];
    let request = &services["requests"]["rustfs"];
    let mut pids = BTreeSet::new();
    for identity in [
        &tree["supervisor"],
        &tree["monitor"],
        &tree["process"],
        &runtime["supervisor"],
        &runtime["process"],
    ] {
        let pid = identity["pid"].as_u64().ok_or("当前服务缺少 PID")?;
        if !pids.insert(pid) {
            return Err("测量服务后继的进程身份重叠".into());
        }
        require(identity)?;
    }
    let (api, _) = common::endpoint(text(&request["api_url"], "对象端点")?)?;
    let (console, _) = common::endpoint(text(&request["console_url"], "对象控制端点")?)?;
    let redis = u16::try_from(runtime["redis"]["port"].as_u64().ok_or("缓存端口无效")?)?;
    let mut ports = BTreeSet::new();
    for (owner, port) in [
        (&tree["process"], api),
        (&tree["process"], console),
        (&runtime["process"], redis),
    ] {
        if port == 0 || !ports.insert(port) || !listener(owner, port)? {
            return Err("测量服务端口缺失、重复或监听归属不同".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/clone/native/copy_transfer/marker_recovery/measurement/session.rs"]
mod tests;
