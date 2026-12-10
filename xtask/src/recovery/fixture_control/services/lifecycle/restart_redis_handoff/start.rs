//! 原夹具账本内的 Redis 单独后继。RustFS 继续由原复制账本持有。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    super::{
        self as lifecycle, Context, ProcessGuard, Runtime, binding, check, history, json_io, model,
        state,
    },
    authority,
};
use crate::{
    Result,
    recovery::clone::native::{
        digest, lifecycle::lock, resources::common, seed::source_registration,
    },
};

pub(super) const OPERATION: &str = "restart-redis-after-handoff";

pub(super) fn run(
    runtime: &mut dyn Runtime,
    context: &Context,
    owner_file: &Path,
) -> Result<Value> {
    let history = context.history(true)?;
    context.require_current_owner(owner_file)?;
    let attempts = state::attempts(&context.value["state"])?;
    let retained = &history["retained_redis_successor"];
    let (next, previous) = match (attempts.len(), retained.is_null()) {
        (29, true) => (30, &history["active_generation"]),
        (30, false) => (31, retained),
        (31, false) => (32, retained),
        _ => return Err(model::error("原 h Redis 接续缺少唯一相邻前驱")),
    };
    check(
        history["closed"] == false && history["external_recovery"].is_null(),
        "仅允许在 h 原移交后的已知运行边界接续 Redis",
    )?;
    let handoff = &history["rustfs_handoff"];
    let handoff_record = history::evidence::bound(&context.run, handoff)?;
    let copy = Path::new(model::text(&handoff_record["copy_state"], "path")?)
        .parent()
        .ok_or("缺少原 RustFS 接收账本")?;
    let recipient = lifecycle::handoff::lock_recipient(context, &history)?
        .ok_or("Redis 接续缺少原 RustFS 移交")?;
    let _guard = ProcessGuard::acquire_existing(&context.run)?;
    check(
        lifecycle::controller(runtime, context)?.is_null(),
        "原夹具仍有控制器",
    )?;
    context.no_unknown()?;
    let authority = match next {
        31 => authority::read_successor(context, previous)?,
        32 => authority::read_boot_successor(context, previous)?,
        _ => authority::read(context)?,
    };
    let mut sources = context.sources();
    sources["handoff"] = handoff.clone();
    sources["predecessor"] = previous.clone();
    let plan = Plan::load(context, copy, &handoff_record, previous, next)?;
    let before = authority.admit(runtime, context)?;
    lifecycle::owned(context, |owner| {
        context.guard(None)?;
        lifecycle::stage(
            context,
            OPERATION,
            &sources,
            owner,
            |number, controller, running, output| {
                check(number == next, "原 h Redis 后继序号与准入记录不同")?;
                let attempt = Attempt {
                    context,
                    copy,
                    recipient: &recipient,
                    authority: &authority,
                    admission: &before,
                    plan: &plan,
                    sources: &sources,
                    controller,
                    running,
                    output,
                    number,
                };
                attempt.execute(runtime)
            },
        )
    })
}

struct Plan {
    request: Value,
    markers: Value,
    contract_sha: String,
}

impl Plan {
    fn load(
        context: &Context,
        copy: &Path,
        handoff: &Value,
        previous: &Value,
        next: u64,
    ) -> Result<Self> {
        let (request, runtime) = if next >= 31 {
            let runtime = history::retained_redis::runtime(&context.run, previous)?;
            let outer = history::evidence::bound(&context.run, previous)?;
            let generation = history::evidence::bound(&context.run, &outer["successor"])?;
            let request = history::evidence::bound(&context.run, &generation["redis"]["request"])?;
            (request, runtime)
        } else {
            let generation = history::evidence::restart_generation(&context.run, previous)?;
            let request = history::evidence::bound(&context.run, &generation["redis"]["request"])?;
            (request, generation["redis"]["runtime"].clone())
        };
        let request = lifecycle::restart::redis_request(&json!({
            "requests":{"redis":request},"runtime":runtime,
            "cache_effective":null,
        }))?;
        let markers = source_registration::close::retained_marker_contract(&context.backend, copy)?;
        let contract_sha = digest::plan_hash(&markers)?;
        let proof = history::evidence::bound(&context.run, &handoff["evidence"]["rustfs"])?;
        check(
            proof["redis"]["markers_sha256"] == contract_sha,
            "Redis 接续标记合同或隔离范围不同于登记移交",
        )?;
        Ok(Self {
            request,
            markers,
            contract_sha,
        })
    }
}

struct Attempt<'a> {
    context: &'a Context,
    copy: &'a Path,
    recipient: &'a ProcessGuard,
    authority: &'a authority::Authority,
    admission: &'a Value,
    plan: &'a Plan,
    sources: &'a Value,
    controller: &'a Value,
    running: &'a Value,
    output: &'a Path,
    number: u64,
}

impl Attempt<'_> {
    fn execute(&self, runtime: &mut dyn Runtime) -> Result<Value> {
        self.check(runtime)?;
        lifecycle::new_output(self.context, self.output)?;
        let cache = self.output.join("redis");
        lifecycle::new_output(self.context, &cache)?;
        let request_path = cache.join("request.json");
        json_io::publish_new(&request_path, &self.plan.request, "原 Redis 后继请求")?;
        let request = binding(&request_path)?;
        let authority_path = self.output.join("retained-redis-authority.json");
        let authority = self.record_authority(runtime, &authority_path)?;
        held_authority(self.context, &authority_path, &authority)?;
        check(
            history::evidence::bound(&self.context.run, &request)? == self.plan.request,
            "Redis 接续已发布请求变化",
        )?;
        self.check(runtime)?;
        let started = runtime.call(
            "cache-start",
            json!({
                "request":self.plan.request,"private":self.context.value["private"],
                "output":cache,"context":self.context.value,"running":self.running,
            }),
        )?;
        let runtime_file = binding(&cache.join("runtime.json"))?;
        lifecycle::restart_redis::check_started(
            self.context,
            &cache,
            &self.plan.request,
            &started,
            &runtime_file,
        )?;
        self.check(runtime)?;
        let (marker_path, marker_writes) = self.confirm_markers(runtime, &started, &authority)?;
        let successor_path = self.output.join("retained-redis.json");
        let generation = json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-successor",
            "attempt":self.number,"predecessor":self.sources["predecessor"],"handoff":self.sources["handoff"],
            "authority":authority,"redis":{"request":request,"runtime":started},
            "markers_after":binding(&marker_path)?,
        });
        json_io::publish_new(&successor_path, &generation, "Redis 独立后继")?;
        check(
            history::evidence::bound(&self.context.run, &runtime_file)? == started,
            "Redis 后继原生运行收据变化",
        )?;
        held_authority(self.context, &authority_path, &authority)?;
        self.check(runtime)?;
        lifecycle::result(
            self.context,
            OPERATION,
            "retained_redis_restarted",
            json!({
                "owner":self.context.value["sources"]["state_before"],"controller":self.controller,
                "services":{"redis":"running","rustfs":"handed-off"},
                "handoff":self.sources["handoff"],"predecessor":self.sources["predecessor"],
                "successor":binding(&successor_path)?,"remote_writes":marker_writes,
            }),
        )
    }

    fn check(&self, runtime: &mut dyn Runtime) -> Result<()> {
        self.recipient.check()?;
        check(
            lock::owner_observation(self.copy)?.is_none(),
            "原复制账本已有运行控制器，不能独立操作 Redis",
        )?;
        self.context.guard(Some(self.running))?;
        self.authority.check_storage(runtime, self.context)
    }

    fn record_authority(&self, runtime: &mut dyn Runtime, path: &Path) -> Result<Value> {
        let latest = self.authority.admit(runtime, self.context)?;
        let boot = crate::recovery::source::evidence::verify_host_boot_proof;
        check(
            boot(&latest["boot_before"])?.abs_diff(boot(&self.admission["boot_after"])?)
                <= 60 * 10_000_000,
            "原 Redis 准入观察期间主机已经重启",
        )?;
        let evidence = json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-authority",
            "inputs":self.authority.evidence(),"admission":latest,"markers":self.plan.markers,
        });
        json_io::publish_new(path, &evidence, "原 Redis 接续权威")?;
        let descriptor = binding(path)?;
        authority::verify_saved(self.context, &evidence["inputs"])?;
        Ok(descriptor)
    }

    fn confirm_markers(
        &self,
        runtime: &mut dyn Runtime,
        started: &Value,
        authority: &Value,
    ) -> Result<(std::path::PathBuf, u64)> {
        let request =
            || json!({"request":self.plan.request,"runtime":started,"markers":self.plan.markers});
        let before = runtime.call("cache-retained-markers-observe", request())?;
        let classification = before["classification"]
            .as_str()
            .ok_or("Redis 标记前像分类无效")?;
        let (name, intent, writes) = match classification {
            "empty" => {
                let path = self.output.join("marker-intent.json");
                json_io::publish_new(
                    &path,
                    &json!({
                        "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
                        "authority":authority,"process":started["process"],"run_id":started["redis"]["run_id"],
                        "contract_sha256":self.plan.contract_sha,"before":"empty",
                    }),
                    "原 Redis 标记恢复意图",
                )?;
                self.check(runtime)?;
                let intent = binding(&path)?;
                held_authority(
                    self.context,
                    &self.output.join("retained-redis-authority.json"),
                    authority,
                )?;
                let mut args = request();
                args["before"] = before;
                let restored = runtime.call("cache-retained-markers-restore", args)?;
                check(
                    restored["atomic_result"] == 2
                        && restored["after"]["classification"] == "preserved"
                        && restored["after"]
                            == runtime.call("cache-retained-markers-observe", request())?,
                    "原 Redis 标记恢复结果未确认，保留意图，禁止重放",
                )?;
                ("empty", intent, 2)
            }
            "preserved" => ("retained", Value::Null, 0),
            _ => {
                return Err(model::error(
                    "原 Redis 标记或命名空间既非空前像也非已登记完整现状",
                ));
            }
        };
        self.check(runtime)?;
        let path = self.output.join("markers-after.json");
        json_io::publish_new(
            &path,
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
                "intent":intent,"process":started["process"],"run_id":started["redis"]["run_id"],
                "contract_sha256":self.plan.contract_sha,"before":name,"after":"exact",
            }),
            "原 Redis 标记后像",
        )?;
        Ok((path, writes))
    }
}

fn held_authority(context: &Context, path: &Path, descriptor: &Value) -> Result<()> {
    if common::bound_file(&context.backend, descriptor, "原 Redis 接续权威")? != path {
        return Err(model::error("原 Redis 接续权威文件位置发生变化"));
    }
    Ok(())
}

pub(super) fn observe_failed(
    runtime: &mut dyn Runtime,
    context: &Context,
    authority: &authority::Authority,
) -> Result<Value> {
    let attempts = state::attempts(&context.value["state"])?;
    let last = attempts.last().ok_or("原 Redis 接续缺少阶段记录")?;
    let number = last["number"].as_u64().ok_or("Redis 失败阶段缺少序号")?;
    check(
        matches!(number, 30..=32)
            && attempts.len() as u64 == number
            && last["stage"] == "fixture-services"
            && last["mode"] == OPERATION
            && last["status"] == "failed",
        "只读核对只接受原 Redis 已登记且未收妥的后继阶段",
    )?;
    let output = context.run.join(format!("lifecycle-{number:04}"));
    let redis = output.join("redis");
    let authority_path = output.join("retained-redis-authority.json");
    let saved_authority = common::binding(&authority_path)?;
    let recorded = common::read_bound(&context.backend, &saved_authority, "原 Redis 接续权威")?;
    authority::verify_saved(context, &recorded["inputs"])?;
    let marker_path = output.join("marker-intent.json");
    let marker = common::binding(&marker_path)?;
    let intent = common::read_bound(&context.backend, &marker, "原 Redis 未确认写入意图")?;
    let request = lifecycle::read(&redis.join("request.json"))?;
    let runtime_path = redis.join("runtime.json");
    let started = lifecycle::read(&runtime_path)?;
    lifecycle::restart_redis::check_started(
        context,
        &redis,
        &request,
        &started,
        &binding(&runtime_path)?,
    )?;
    check(
        intent["authority"] == saved_authority
            && intent["process"] == started["process"]
            && intent["run_id"] == started["redis"]["run_id"]
            && intent["before"] == "empty"
            && intent["contract_sha256"] == digest::plan_hash(&recorded["markers"])?,
        "未确认写入意图未绑定同一 Redis 进程或原标记合同",
    )?;
    authority.check_storage(runtime, context)?;
    let current = runtime.call(
        "cache-retained-markers-observe",
        json!({
            "request":request,"runtime":started,"markers":recorded["markers"],
        }),
    )?;
    authority.check_storage(runtime, context)?;
    held_authority(context, &authority_path, &saved_authority)?;
    check(
        common::binding(&marker_path)? == marker,
        "未确认写入意图发生变化",
    )?;
    Ok(json!({"status":"retained_redis_marker_intent_observed",
        "intent":marker,"current":current["classification"],"process":current["process"],
        "remote_writes":0,"automatic_replay_permitted":false}))
}
