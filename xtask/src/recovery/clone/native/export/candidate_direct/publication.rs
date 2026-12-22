//! 只读核对唯一冻结导出、原数据库存和本次确切停止后的原件。
use std::path::Path;

use crate::recovery::timing::projection::at;
use serde_json::{Value, json};

use super::super::{
    frozen::{self, FrozenExport, HeldPayloads},
    inventory,
};
use super::{ATTEMPT, MODE, Paths, STAGE, authority};
use crate::{
    Result,
    recovery::clone::native::{
        digest,
        input::BUCKETS,
        json as document,
        lifecycle::{lock::owner_observation, state},
        resources::common,
    },
    recovery::source::evidence::control::candidate_direct::StoppedCandidate,
    utc_timestamp::{now_order_key, rfc3339_order_key},
};

#[cfg(windows)]
#[path = "publication/arm.rs"]
mod arm;
#[cfg(windows)]
pub(in crate::recovery) use arm::{close_arm_publication, open_arm_publication};
#[path = "publication/continuation.rs"]
mod continuation;
#[path = "publication/prefix.rs"]
mod prefix;
#[path = "publication/seal.rs"]
mod seal;
pub(in crate::recovery) use continuation::Continuation;
#[cfg(windows)]
pub(in crate::recovery) use continuation::{RestoreHistory, RestoreWindow};
pub(in crate::recovery) use seal::{check_seal, seal};
fn window(captured: (i64, u32), now: (i64, u32)) -> Result<()> {
    let limit = (
        captured.0.checked_add(86400).ok_or("事故窗口溢出")?,
        captured.1,
    );
    if now < captured || now > limit {
        return Err("当前时间已超出原库存的 24 小时 RPO 窗口".into());
    }
    Ok(())
}
#[cfg(windows)]
#[path = "publication/successor.rs"]
mod successor;
#[cfg(windows)]
pub(in crate::recovery) use successor::restart_rustfs;
#[cfg(not(windows))]
pub(in crate::recovery) fn restart_rustfs(_: &Path, _: &Path, _: &Path) -> Result<Value> {
    Err("原卷重挂后继只允许在原 Windows 主机执行".into())
}

pub(in crate::recovery) const IDENTIFICATION: &str = "restore-candidate-direct-source-export";
const INTENT: &str = "restore-candidate-direct-export-intent";

#[derive(Clone, PartialEq)]
pub(in crate::recovery) struct Published {
    pub(in crate::recovery) identity: Value,
    pub(in crate::recovery) request: Value,
    pub(in crate::recovery) generation: Value,
    pub(in crate::recovery) inventory: Value,
    pub(in crate::recovery) stop: Value,
    pub(in crate::recovery) quiescence: Value,
}

pub(super) struct Captured {
    export: Value,
    verified: FrozenExport,
    inventory: Value,
    quiescence: Value,
}

pub(super) fn validated_capture(
    backend: &Path,
    paths: &Paths,
    supplied: Option<&Value>,
    snapshot: &Value,
) -> Result<Captured> {
    validated_capture_using(backend, paths, supplied, snapshot, |export| {
        frozen::verify_with_payloads(backend, export, None)
    })
}

fn validated_capture_using(
    backend: &Path,
    paths: &Paths,
    supplied: Option<&Value>,
    snapshot: &Value,
    verify: impl FnOnce(&Value) -> Result<FrozenExport>,
) -> Result<Captured> {
    let file = paths.output().join("export.json");
    let export = common::binding(&common::common_file(backend, &file, "首次导出原候选")?)?;
    if supplied.is_some_and(|binding| *binding != export) {
        return Err("候选原冻结导出路径或字节发生替换".into());
    }
    let verified = at("导出正文、库存和对象证明", verify(&export))?;
    let public = common::read_bound(backend, &export, "候选原冻结导出")?;
    let request = common::binding(&paths.request())?;
    if public["request"] != request
        || public["artifact_root"] != json!(paths.output())
        || verified.request != common::read_bound(backend, &request, "候选原导出请求")?
        || verified.request["producers_registry"] != common::binding(&paths.producers())?
        || public["logical_inventory_sha256"]
            != digest::plan_hash(&inventory::logical(&verified.inventory)?)?
    {
        return Err("候选完整导出没有绑定本次原请求、原生产者或库存".into());
    }
    at(
        "导出冻结请求与原配置",
        authority::check_frozen_request(backend, paths, snapshot, &verified.request),
    )?;
    let quiescence = common::read_bound(backend, &snapshot["quiescence"], "候选原真实停止观察")?;
    at(
        "导出与 STOP 时间顺序",
        require_order(backend, snapshot, &public, &verified.inventory, &quiescence),
    )?;
    at(
        "导出与 STOP 原像",
        compare_stop(backend, paths, snapshot, &verified),
    )?;
    Ok(Captured {
        export,
        inventory: common::binding(&paths.output().join("inventory-before.json"))?,
        verified,
        quiescence,
    })
}

fn require_order(
    backend: &Path,
    snapshot: &Value,
    export: &Value,
    inventory: &Value,
    quiescence: &Value,
) -> Result<()> {
    let runtime = common::read_bound(backend, &snapshot["source_runtime"], "候选原业务核验")?;
    let times = [
        &runtime["verified_at"],
        &runtime["candidate_closure"]["verified_at"],
        &quiescence["observed_stopped_at"],
        &export["quiesced_at"],
        &inventory["captured_at"],
        &export["completed_at"],
    ]
    .map(|value| rfc3339_order_key(document::text(value, "候选来源停机及导出时间")?));
    let [verified, sealed, stopped, quiesced, captured, completed] = times;
    let times = [
        verified?, sealed?, stopped?, quiesced?, captured?, completed?,
    ];
    if times.windows(2).any(|pair| pair[0] > pair[1])
        || times[5] > now_order_key()
        || rfc3339_order_key(document::text(&inventory["quiesced_at"], "原库存静止时间")?)?
            != times[3]
    {
        return Err("候选业务封口、实际停止与正式完整库存采集时间不同".into());
    }
    Ok(())
}

fn compare_stop(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    captured: &FrozenExport,
) -> Result<()> {
    let after = stop_images(backend, snapshot)?;
    compare_inventory(backend, paths, snapshot, &after, &captured.inventory)?;
    let image = &after["image"];
    compare_objects(&captured.captures, &image["objects"])?;
    check_owners(paths, image)?;
    common::bound_file(backend, &snapshot["stop_after"], "候选原停机后像")?;
    Ok(())
}

fn compare_inventory(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    after: &Value,
    before: &Value,
) -> Result<()> {
    let image = &after["image"];
    let path = common::bound_file(backend, &snapshot["stop_after"], "候选原停机后像")?;
    let path = path.parent().ok_or("候选原后像缺少根目录")?;
    let binding = &after["logical_inventories"][0];
    if common::bound_file(backend, binding, "候选 STOP 原逻辑库存")?
        != path.join("inventory-before.json")
    {
        return Err("候选导出需绑定原 STOP 后像的真实库存文件".into());
    }
    let stop_inventory = common::read_bound(backend, binding, "候选 STOP 原逻辑库存")?;
    if business_inventory(&stop_inventory, "observed_at")?
        != business_inventory(before, "quiesced_at")?
        || document::read(&paths.output().join("schema-before.json"))?["databases"]
            != image["schema"]
    {
        return Err("候选停机后的四库库存或完整 schema 与同一次冻结导出不同".into());
    }
    Ok(())
}

fn business_inventory(value: &Value, clock: &str) -> Result<Value> {
    let mut normalized = inventory::logical(value)?;
    if normalized
        .as_object_mut()
        .ok_or("源库存必须是对象")?
        .remove(clock)
        .is_none()
    {
        return Err("候选原库存缺少对应真实时间字段".into());
    }
    Ok(normalized)
}

fn compare_objects(
    captured: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, Value>>,
    original: &Value,
) -> Result<()> {
    document::exact(original, BUCKETS, "候选 STOP 五桶对象")?;
    let mut objects = 0;
    for bucket in BUCKETS {
        let actual = captured.get(*bucket).ok_or("候选冻结导出缺少原桶")?;
        let expected = document::object(&original[*bucket], "候选 STOP 桶内容")?;
        if actual.len() != expected.len() {
            return Err("候选冻结导出对象范围不同于 STOP".into());
        }
        for (key, saved) in actual {
            let original = expected.get(key).ok_or("候选冻结导出对象键不同于 STOP")?;
            compare_object(saved, original)?;
            objects += 1;
        }
    }
    if objects != 256 {
        return Err("候选冻结导出必须覆盖原完整 256 个对象".into());
    }
    Ok(())
}

fn compare_object(saved: &Value, original: &Value) -> Result<()> {
    if saved["metadata"] != original["metadata"]
        || saved["identity"] != original["identity"]
        || saved["artifact"]["bytes"] != original["bytes"]
        || saved["artifact"]["bytes"] != (4 * 1024 * 1024_u64)
        || saved["artifact"]["sha256"] != original["sha256"]
    {
        return Err("候选冻结导出的对象正文、版本或元数据不同于 STOP".into());
    }
    Ok(())
}

fn check_owners(paths: &Paths, image: &Value) -> Result<()> {
    let original = document::array(&image["owners"], "候选 STOP 五桶归属")?;
    if original.len() != BUCKETS.len() {
        return Err("候选 STOP 缺少原五桶归属".into());
    }
    for bucket in BUCKETS {
        let owner = original
            .iter()
            .find(|value| value["bucket"] == *bucket)
            .ok_or("原桶归属未保存")?;
        for phase in ["before", "after"] {
            let file = paths.output().join(format!("owner-{phase}-{bucket}.bin"));
            let value = digest::file(&file)?;
            if owner["bytes"].as_u64() != Some(value.bytes) || owner["sha256"] != value.sha256 {
                return Err("候选冻结导出五桶原归属发生变化".into());
            }
        }
    }
    Ok(())
}

pub(super) fn result(
    paths: &Paths,
    launch: &Value,
    snapshot: &Value,
    captured: &Captured,
) -> Result<Value> {
    let logical = inventory::logical(&captured.verified.inventory)?;
    let mut result = json!({
        "format_version":1,"kind":IDENTIFICATION,"intent":launch,"source_generation":snapshot["stop"],
        "source_runtime":snapshot["source_runtime"],"source_request":common::binding(&paths.request())?,
        "quiescence":snapshot["quiescence"],"storage_history":snapshot["storage_history"],
        "export":captured.export,"inventory":captured.inventory,
        "summary":{"export_sha256":captured.export["sha256"],"logical_inventory_sha256":digest::plan_hash(&logical)?,
            "generation_sha256":digest::plan_hash(&captured.verified.generation)?,
            "proof_files_sha256":captured.verified.proof_files.sha256()?},
        "remote_writes":0,"restore_qualified":false
    });
    if paths.resumed() {
        let intent = document::read(&paths.launch)?;
        let binding = &intent["execution_source"]["continuation"];
        if !binding.is_object() {
            return Err("接续缺少后继血缘".into());
        }
        result["continuation"] = binding.clone();
    }
    Ok(result)
}

pub(in crate::recovery) fn read_published(backend: &Path, descriptor: &Value) -> Result<Published> {
    read_published_with_payloads(backend, descriptor, None)
}

pub(in crate::recovery) fn read_published_with_payloads(
    backend: &Path,
    descriptor: &Value,
    held: Option<&HeldPayloads>,
) -> Result<Published> {
    crate::recovery::timing::measure(crate::recovery::timing::Phase::Export, || {
        read_published_from(backend, descriptor, None, held)
    })
}

pub(in crate::recovery) fn read_published_stopped(
    backend: &Path,
    descriptor: &Value,
    stopped: &StoppedCandidate<'_>,
    held: Option<&HeldPayloads>,
) -> Result<Published> {
    read_published_from(backend, descriptor, Some(stopped), held)
}

fn read_published_from(
    backend: &Path,
    descriptor: &Value,
    stopped: Option<&StoppedCandidate<'_>>,
    held: Option<&HeldPayloads>,
) -> Result<Published> {
    read_published_using(backend, descriptor, stopped, held, |export| {
        frozen::verify_with_payloads(backend, export, held)
    })
}

fn read_published_using(
    backend: &Path,
    descriptor: &Value,
    stopped: Option<&StoppedCandidate<'_>>,
    held: Option<&HeldPayloads>,
    verify: impl FnOnce(&Value) -> Result<FrozenExport>,
) -> Result<Published> {
    let file = common::bound_file(backend, descriptor, "唯一候选正式导出")?;
    let root = file
        .parent()
        .and_then(Path::parent)
        .ok_or("候选正式导出缺少原 seed 账本")?;
    let paths = paths(backend, root)?;
    if file != state::result_path(root, ATTEMPT) || owner_observation(root)?.is_some() {
        return Err("候选正式来源导出结果不属于已关闭首条账本阶段".into());
    }
    let (launch, intent, entry) = at("导出发布账本", history(backend, &paths))?;
    let sealed = entry["status"] == "failed";
    if !sealed && (entry["status"] != "passed" || entry["result"] != *descriptor) {
        return Err("候选正式来源导出没有正向封口的唯一发布结果".into());
    }
    let stored = common::read_bound(backend, descriptor, "唯一候选正式导出")?;
    let snapshot = &intent["snapshot"];
    if let Some(active) = stopped
        && active.continuation.as_ref().map(Continuation::binding) != stored.get("continuation")
    {
        return Err("后继导出与当前 STOP 持锁血缘不同".into());
    }
    match stopped {
        Some(active) => authority::check_stopped(backend, &paths, snapshot, active)?,
        None => at(
            "导出冻结 STOP 绑定",
            authority::check_frozen_stop(
                backend,
                &paths,
                snapshot,
                held.and_then(HeldPayloads::runtime),
            ),
        )?,
    }
    let captured = at(
        "导出完整采集及后像",
        validated_capture_using(backend, &paths, Some(&stored["export"]), snapshot, verify),
    )?;
    let mut expected = result(&paths, &launch, snapshot, &captured)?;
    if sealed {
        expected["seal"] = seal::verify(backend, &paths, &intent, &entry, &stored["seal"])?;
    }
    if stored != expected
        || history(backend, &paths)? != (launch, intent, entry)
        || owner_observation(root)?.is_some()
    {
        return Err("候选正式来源导出发布或原账本发生变化".into());
    }
    common::bound_file(backend, descriptor, "唯一候选正式导出")?;
    let identity = published_identity(descriptor, &stored)?;
    let stop = common::read_bound(backend, &stored["source_generation"], "候选正式导出原 STOP")?;
    if let Some(active) = stopped {
        active.boundary()?;
    }
    Ok(Published {
        identity,
        request: captured.verified.request,
        generation: captured.verified.generation,
        inventory: captured.verified.inventory,
        stop,
        quiescence: captured.quiescence,
    })
}

fn published_identity(descriptor: &Value, stored: &Value) -> Result<Value> {
    let mut identity = json!({"kind":IDENTIFICATION,"result":descriptor,"source_generation":stored["source_generation"],
        "source_request":stored["source_request"],"export":stored["export"],"export_sha256":stored["summary"]["export_sha256"],
        "generation_sha256":stored["summary"]["generation_sha256"],"logical_inventory_sha256":stored["summary"]["logical_inventory_sha256"]});
    identity["identity_sha256"] = json!(digest::plan_hash(&identity)?);
    Ok(identity)
}

/// 显式只读核验原完整候选，禁止自动重跑、释放旧锁或代替正式发布。
pub(in crate::recovery) fn inspect_complete(backend: &Path, root: &Path) -> Result<Value> {
    let paths = paths(backend, root)?;
    let (launch, intent, entry) = history(backend, &paths)?;
    if let Some((_, owner)) = owner_observation(root)? {
        let identity = common::validate_process_identity(&owner["identity"])?;
        let pid = identity["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .ok_or("候选原导出 PID 无效")?;
        if identity != intent["controller"]
            || common::process_identity(pid)?.as_ref() == Some(&identity)
        {
            return Err("候选原导出仍持有活动或未知控制，无法只读采用".into());
        }
    }
    authority::check_frozen_stop(backend, &paths, &intent["snapshot"], None)?;
    let captured = validated_capture(backend, &paths, None, &intent["snapshot"])?;
    if history(backend, &paths)? != (launch.clone(), intent.clone(), entry.clone()) {
        return Err("候选只读核验期间原导出账本变化".into());
    }
    Ok(
        json!({"status":"candidate_export_frozen_verified","stage_passed":entry["status"] == "passed",
        "frozen":result(&paths,&launch,&intent["snapshot"],&captured)?,"remote_writes":0}),
    )
}

/// 仅核对未发布的失败记录。完整导出仍须由 inspect_complete 和发布入口分别验证。
pub(in crate::recovery) fn inspect_failed(
    backend: &Path,
    root: &Path,
    review: Option<&Path>,
) -> Result<Value> {
    let paths = paths(backend, root)?;
    common::local_directory(backend, &paths.output(), "候选原导出采集目录")?;
    let held = protect_failure(backend, &paths, review)?;
    held.finish(verify_failed_record(backend, &paths, review))
}

fn protect_failure(
    backend: &Path,
    paths: &Paths,
    review: Option<&Path>,
) -> Result<crate::recovery::monitoring::execution::ProtectedInputs> {
    let root = &paths.root;
    let mut originals = vec![
        paths.launch.clone(),
        paths.seed.join("manifest.json"),
        paths.seed.join("state.json"),
        root.join("manifest.json"),
        root.join("state.json"),
        state::controller_path(root, ATTEMPT),
        root.join("failure-0001.json"),
        paths.seed_state(),
        paths.producers(),
        paths.request(),
    ];
    if let Some(file) = review {
        originals.push(file.to_owned());
    }
    for path in &originals {
        common::common_file(backend, path, "候选原导出失败输入")?;
    }
    crate::recovery::monitoring::execution::ProtectedInputs::open(originals)
}

fn verify_failed_record(backend: &Path, paths: &Paths, review: Option<&Path>) -> Result<Value> {
    let (record, snapshot) = failed_record(backend, paths)?;
    authority::check_frozen_stop(backend, paths, &snapshot, None)?;
    let after = stop_images(backend, &snapshot)?;
    let request = common::read_bound(backend, &record["request"], "候选原导出请求")?;
    authority::check_frozen_request(backend, paths, &snapshot, &request)?;
    let observation = match review {
        None => Value::Null,
        Some(path) => {
            let mut observation = observe_incident(backend, paths, &record, &snapshot, path)?;
            observation["object_prefix"] =
                prefix::inspect(backend, paths, &snapshot, &after, &request, &record)?;
            observation
        }
    };
    if failed_record(backend, paths)? != (record.clone(), snapshot) {
        return Err("核对期间原导出失败记录变化".into());
    }
    Ok(
        json!({"status":"candidate_export_failure_verified","stage_passed":false,
        "record":record,"observation":observation,"remote_writes":0}),
    )
}

#[cfg(not(windows))]
fn observe_incident(_: &Path, _: &Paths, _: &Value, _: &Value, _: &Path) -> Result<Value> {
    Err("卷重挂事故只能在原 Windows 主机只读观察".into())
}

#[cfg(windows)]
fn observe_incident(
    backend: &Path,
    paths: &Paths,
    record: &Value,
    snapshot: &Value,
    path: &Path,
) -> Result<Value> {
    use crate::recovery::fixture_control::services::lifecycle::query;
    let binding = common::binding(path)?;
    let review = common::read_bound(backend, &binding, "候选卷重挂观察审阅")?;
    let redis = common::binding(&common::common_file(
        backend,
        &paths.seed.join("redis/runtime.json"),
        "候选首代缓存运行收据",
    )?)?;
    verify_review(&review, record, &redis)?;
    let observed =
        query::observe_export_incident(backend, &paths.seed, snapshot, &review["events"])?;
    if observed["rustfs"]["evidence"]["redis_runtime"] != redis
        || observed["rustfs"]["status"] != "external-termination-unreconciled"
        || !observed["rustfs"]
            .get("normal_shutdown_proof")
            .is_some_and(Value::is_null)
    {
        return Err("候选存储事故现场与原缓存或外部终止证据不同".into());
    }
    let cache = &observed["redis"];
    if cache["before"] != review["events"]["before"] || cache["after"] != review["events"]["after"]
    {
        return Err("候选卷重挂的两次登记事件与实查不同".into());
    }
    require_incident_time(record, cache)?;
    Ok(json!({"review":binding,"services":observed}))
}

fn verify_review(review: &Value, record: &Value, redis: &Value) -> Result<()> {
    let events = &review["events"];
    document::exact(events, &["before", "after"], "原卷与重挂事件")?;
    let [before, after] =
        ["before", "after"].map(|field| events[field].as_u64().and_then(|n| u32::try_from(n).ok()));
    if !matches!((before,after),(Some(a),Some(b)) if a>0 && a<b)
        || *review
            != json!({"format_version":1,"kind":"candidate-export-remount-observation",
        "intent_sha256":record["intent"]["sha256"],"failure_sha256":record["failure"]["sha256"],
        "state_sha256":record["state"]["sha256"],"stop_sha256":record["stop"]["sha256"],
        "redis_runtime_sha256":redis["sha256"],"events":events})
    {
        return Err("卷观察必须绑定同一导出意图、失败、状态、STOP、缓存及有序事件号".into());
    }
    Ok(())
}

fn require_incident_time(record: &Value, cache: &Value) -> Result<()> {
    let ticks = cache["after_ticks"].as_u64().ok_or("重挂事件时间缺失")?;
    let time = (
        i64::try_from(ticks / 10_000_000)? - 11_644_473_600,
        u32::try_from(ticks % 10_000_000)? * 100,
    );
    let start = rfc3339_order_key(document::text(&record["started_at"], "导出开始")?)?;
    let end = rfc3339_order_key(document::text(&record["finished_at"], "导出失败")?)?;
    if time < start || time > end {
        return Err("重挂事件不在原导出窗口内".into());
    }
    Ok(())
}

fn require_unpublished(output: &Path) -> Result<()> {
    for name in ["export.json", "inventory-after.json"] {
        match std::fs::symlink_metadata(output.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(_) => return Err("原导出已有后像或完整件，不能按中断核对".into()),
        }
    }
    Ok(())
}

fn failed_record(backend: &Path, paths: &Paths) -> Result<(Value, Value)> {
    let root = &paths.root;
    let (launch, intent, entry) = history(backend, paths)?;
    if owner_observation(root)?.is_some() {
        return Err("原导出仍有控制锁，不能核对已结束的失败阶段".into());
    }
    common::require_recorded_stopped(&intent["controller"])?;
    let results = common::local_directory(backend, &root.join("results"), "候选原导出结果目录")?;
    if std::fs::read_dir(results)?.next().transpose()?.is_some() {
        return Err("原导出已有结果，不能按未发布事故核对".into());
    }
    require_unpublished(&paths.output())?;
    if common::binding(&paths.seed.join("state.json"))? != intent["snapshot"]["storage_state"] {
        return Err("原服务账本已变化，不能以原停机状态核对失败记录".into());
    }
    let controller = common::binding(&state::controller_path(root, ATTEMPT))?;
    let failure = common::binding(&root.join("failure-0001.json"))?;
    let value = common::read_bound(backend, &failure, "候选导出失败记录")?;
    verify_failure(&entry, &controller, &value)?;
    let request = common::binding(&paths.request())?;
    let record = json!({"intent":launch,"controller":controller,"failure":failure,
        "state":common::binding(&root.join("state.json"))?,"request":request,
        "stop":intent["snapshot"]["stop"],"started_at":entry["started_at"],"finished_at":entry["finished_at"]});
    Ok((record, intent["snapshot"].clone()))
}

fn verify_failure(entry: &Value, controller: &Value, failure: &Value) -> Result<()> {
    let start = rfc3339_order_key(document::text(&entry["started_at"], "候选原导出开始时间")?)?;
    let end = rfc3339_order_key(document::text(&entry["finished_at"], "候选原导出失败时间")?)?;
    if entry["number"] != ATTEMPT
        || entry["status"] != "failed"
        || !entry.get("result").is_some_and(Value::is_null)
        || entry["error_type"] != "StageError"
        || start > end
        || end > now_order_key()
        || *failure
            != json!({"format_version":2,"kind":"devex-stage-failure",
            "attempt":ATTEMPT,"stage":STAGE,"mode":MODE,"error_type":entry["error_type"],
            "operation_id":"clone.export.candidate-direct-source","controller":controller})
    {
        return Err("候选导出的失败状态、时序或原控制器收据不一致".into());
    }
    Ok(())
}

fn stop_images(backend: &Path, snapshot: &Value) -> Result<Value> {
    let after = common::read_bound(backend, &snapshot["stop_after"], "候选原停机后像")?;
    let before = common::read_bound(backend, &snapshot["stop_before"], "候选原停机前像")?;
    let image = &after["image"];
    if image != &before["image"]
        || image["storage"] != snapshot["storage"]
        || before["image_sha256"] != digest::plan_hash(image)?
        || after["image_sha256"] != before["image_sha256"]
    {
        return Err("候选正停机双像或其同代服务不再相同".into());
    }
    Ok(after)
}

fn paths(backend: &Path, root: &Path) -> Result<Paths> {
    let absolute = common::local_directory(backend, root, "原 seed 唯一导出账本")?;
    let seed = absolute.parent().ok_or("候选原 seed 目录缺失")?;
    let paths = if root.file_name().is_some_and(|v| v == "resumed") {
        Paths::for_seed(seed.parent().ok_or("接续缺少原 seed")?).next()
    } else {
        Paths::for_seed(seed)
    };
    if root != paths.root || absolute != paths.root {
        return Err("候选导出必须读取原 seed 下的固定账本".into());
    }
    Ok(paths)
}

fn history(backend: &Path, paths: &Paths) -> Result<(Value, Value, Value)> {
    let launch = common::binding(&paths.launch)?;
    let intent = common::read_bound(backend, &launch, "候选唯一导出启动意图")?;
    document::exact(
        &intent,
        &[
            "format_version",
            "kind",
            "attempt",
            "controller",
            "snapshot",
            "execution_source",
            "remote_writes",
        ],
        "候选唯一导出意图",
    )?;
    let ledger = document::read(&paths.root.join("manifest.json"))?;
    let snapshot = &intent["snapshot"];
    if intent["format_version"] != 1
        || intent["kind"] != INTENT
        || intent["attempt"] != ATTEMPT
        || intent["remote_writes"] != 0
        || ledger
            != json!({"format_version":1,"kind":"restore-candidate-direct-export-ledger","intent":launch,
            "seed_manifest":snapshot["seed_manifest"],"remote_writes":0})
        || common::bound_file(backend, &snapshot["seed_manifest"], "候选原种子清单")?
            != paths.seed.join("manifest.json")
    {
        return Err("候选原导出账本未绑定同一固定种子及唯一意图".into());
    }
    let lineage = intent["execution_source"].get("continuation");
    if paths.resumed() {
        let bound = lineage.ok_or("接续意图缺少 RustFS 绑定")?;
        Continuation::historical(
            backend,
            &paths.seed.join(super::ROOT),
            &bound["result"],
            |proof, _| {
                proof.require_stop(&paths.seed, &snapshot["stop"], &snapshot["storage"])?;
                if proof.binding() != bound {
                    return Err("后继导出绑定发生变化".into());
                }
                Ok(())
            },
        )?;
    } else if lineage.is_some() {
        return Err("首次导出不可冒用后继身份".into());
    }
    let stored = state::load(&paths.root, true)?;
    let [entry] = state::attempts(&stored)? else {
        return Err("正式候选只能有一条导出执行".into());
    };
    if entry["stage"] != STAGE
        || entry["mode"] != MODE
        || entry["sources"] != intent["execution_source"]
    {
        return Err("候选唯一导出阶段与原意图不同".into());
    }
    let mut running = entry.clone();
    running["status"] = json!("running");
    for field in ["finished_at", "result", "error_type"] {
        running[field] = Value::Null;
    }
    let (_, owner) = state::controller_record(&paths.root, ATTEMPT, &running)?;
    let current = common::validate_process_identity(&intent["controller"])?;
    crate::recovery::clone::native::lifecycle::identity::validate(&owner, &paths.root)?;
    if owner["manifest_sha256"] != stored["manifest"]["sha256"]
        || owner["identity"] != current
        || owner["directory"] != json!(paths.root)
    {
        return Err("候选原导出控制器未绑定确切原启动".into());
    }
    Ok((launch, intent, entry.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remount_observation_rejects_cross_ledger_and_out_of_window_events() -> Result<()> {
        let record = json!({"intent":{"sha256":"a"},"failure":{"sha256":"b"},"state":{"sha256":"c"},
            "stop":{"sha256":"d"},"started_at":"1970-01-01T00:00:01Z","finished_at":"1970-01-01T00:00:02Z"});
        let redis = json!({"sha256":"e"});
        let review = json!({"format_version":1,"kind":"candidate-export-remount-observation",
            "intent_sha256":"a","failure_sha256":"b","state_sha256":"c","stop_sha256":"d",
            "redis_runtime_sha256":"e","events":{"before":7,"after":9}});
        verify_review(&review, &record, &redis)?;
        for key in [
            "failure_sha256",
            "intent_sha256",
            "state_sha256",
            "redis_runtime_sha256",
            "stop_sha256",
            "extra",
        ] {
            let mut changed = review.clone();
            changed[key] = json!("other");
            assert!(verify_review(&changed, &record, &redis).is_err());
        }
        for event in [0, 7, 10] {
            let mut changed = review.clone();
            changed["events"]["after"] = json!(event);
            assert_eq!(
                verify_review(&changed, &record, &redis).is_ok(),
                event == 10
            );
        }
        for (delta, allowed) in [
            (9_999_999, false),
            (10_000_000, true),
            (20_000_000, true),
            (20_000_001, false),
        ] {
            let cache = json!({"after_ticks":116_444_736_000_000_000_u64+delta});
            assert_eq!(require_incident_time(&record, &cache).is_ok(), allowed);
        }
        Ok(())
    }

    #[test]
    fn candidate_export_failure_rejects_unfinished_published_or_unbound_attempts() -> Result<()> {
        let entry = json!({"number":1,"status":"failed","error_type":"StageError","result":null,
            "started_at":"2024-01-01T00:00:00Z","finished_at":"2024-01-01T01:00:00Z"});
        let controller = json!({"sha256":"f".repeat(64)});
        let failure = json!({"format_version":2,"kind":"devex-stage-failure","attempt":1,
            "stage":"export","mode":"candidate-direct-source","error_type":"StageError",
            "operation_id":"clone.export.candidate-direct-source","controller":controller});
        verify_failure(&entry, &controller, &failure)?;
        for (key, value) in [
            ("status", json!("running")),
            ("result", json!({})),
            ("number", json!(2)),
            ("finished_at", json!("2023-12-31T23:59:59Z")),
            ("error_type", Value::Null),
        ] {
            let mut changed = entry.clone();
            changed[key] = value;
            assert!(verify_failure(&changed, &controller, &failure).is_err());
        }
        for key in ["controller", "stage", "operation_id", "attempt", "extra"] {
            let mut changed = failure.clone();
            changed[key] = Value::Null;
            assert!(verify_failure(&entry, &controller, &changed).is_err());
        }
        Ok(())
    }

    #[test]
    fn candidate_export_inventory_ignores_only_observation_clocks() -> Result<()> {
        let before = json!({"scope_id":"seed-unique","captured_at":"a","observed_at":"b",
            "databases":[{"key":"control","tables":[{"table":"sys_post","rows":100000}],"placements":[]}],
            "objects":[{"bucket":"uploads","entries":[{"key":"seed-unique/one","bytes":4194304,"sha256":"original"}]}]});
        let mut after = before.clone();
        let expected = after.as_object_mut().unwrap();
        expected.remove("observed_at");
        expected.insert("quiesced_at".into(), json!("d"));
        expected.insert("captured_at".into(), json!("e"));
        assert_eq!(
            business_inventory(&before, "observed_at")?,
            business_inventory(&after, "quiesced_at")?
        );
        after["objects"][0]["entries"][0]["sha256"] = json!("different");
        assert_ne!(
            business_inventory(&before, "observed_at")?,
            business_inventory(&after, "quiesced_at")?
        );
        assert!(business_inventory(&after, "observed_at").is_err());
        Ok(())
    }
}
