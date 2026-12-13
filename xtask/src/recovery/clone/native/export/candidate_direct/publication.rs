//! 只读核对唯一冻结导出、原数据库存和本次确切停止后的原件。
use std::path::Path;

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

pub(in crate::recovery) const IDENTIFICATION: &str = "restore-candidate-direct-source-export";
const INTENT: &str = "restore-candidate-direct-export-intent";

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
    validated_capture_with_payloads(backend, paths, supplied, snapshot, None)
}

fn validated_capture_with_payloads(
    backend: &Path,
    paths: &Paths,
    supplied: Option<&Value>,
    snapshot: &Value,
    held: Option<&HeldPayloads>,
) -> Result<Captured> {
    let file = paths.output().join("export.json");
    let export = common::binding(&common::common_file(backend, &file, "首次导出原候选")?)?;
    if supplied.is_some_and(|binding| *binding != export) {
        return Err("候选原冻结导出路径或字节发生替换".into());
    }
    let verified = frozen::verify_with_payloads(backend, &export, held)?;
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
    authority::check_frozen_request(backend, paths, snapshot, &verified.request)?;
    let quiescence = common::read_bound(backend, &snapshot["quiescence"], "候选原真实停止观察")?;
    require_order(backend, snapshot, &public, &verified.inventory, &quiescence)?;
    compare_stop(backend, paths, snapshot, &verified)?;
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
        || inventory["quiesced_at"] != export["quiesced_at"]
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
        != business_inventory(&captured.inventory, "quiesced_at")?
        || document::read(&paths.output().join("schema-before.json"))?["databases"]
            != image["schema"]
    {
        return Err("候选停机后的四库库存或完整 schema 与同一次冻结导出不同".into());
    }
    compare_objects(&captured.captures, &image["objects"])?;
    check_owners(paths, image)?;
    common::bound_file(backend, &snapshot["stop_after"], "候选原停机后像")?;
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
            if saved["metadata"] != original["metadata"]
                || saved["identity"] != original["identity"]
                || saved["artifact"]["bytes"] != original["bytes"]
                || saved["artifact"]["bytes"] != (4 * 1024 * 1024_u64)
                || saved["artifact"]["sha256"] != original["sha256"]
            {
                return Err("候选冻结导出的对象正文、版本或元数据不同于 STOP".into());
            }
            objects += 1;
        }
    }
    if objects != 256 {
        return Err("候选冻结导出必须覆盖原完整 256 个对象".into());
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
    Ok(json!({
        "format_version":1,"kind":IDENTIFICATION,"intent":launch,"source_generation":snapshot["stop"],
        "source_runtime":snapshot["source_runtime"],"source_request":common::binding(&paths.request())?,
        "quiescence":snapshot["quiescence"],"storage_history":snapshot["storage_history"],
        "export":captured.export,"inventory":captured.inventory,
        "summary":{"export_sha256":captured.export["sha256"],"logical_inventory_sha256":digest::plan_hash(&logical)?,
            "generation_sha256":digest::plan_hash(&captured.verified.generation)?,
            "proof_files_sha256":digest::plan_hash(&captured.verified.proof_files)?},
        "remote_writes":0,"restore_qualified":false
    }))
}

pub(in crate::recovery) fn read_published(backend: &Path, descriptor: &Value) -> Result<Published> {
    read_published_with_payloads(backend, descriptor, None)
}

pub(in crate::recovery) fn read_published_with_payloads(
    backend: &Path,
    descriptor: &Value,
    held: Option<&HeldPayloads>,
) -> Result<Published> {
    read_published_from(backend, descriptor, None, held)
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
    let file = common::bound_file(backend, descriptor, "唯一候选正式导出")?;
    let root = file
        .parent()
        .and_then(Path::parent)
        .ok_or("候选正式导出缺少原 seed 账本")?;
    let paths = paths(backend, root)?;
    if file != state::result_path(root, ATTEMPT) || owner_observation(root)?.is_some() {
        return Err("候选正式来源导出结果不属于已关闭首条账本阶段".into());
    }
    let (launch, intent, entry) = history(backend, &paths)?;
    if entry["status"] != "passed" || entry["result"] != *descriptor {
        return Err("候选正式来源导出没有正向封口的唯一发布结果".into());
    }
    let stored = common::read_bound(backend, descriptor, "唯一候选正式导出")?;
    let snapshot = &intent["snapshot"];
    match stopped {
        Some(active) => authority::check_stopped(backend, &paths, snapshot, active)?,
        None => authority::check_frozen_stop(
            backend,
            &paths,
            snapshot,
            held.and_then(HeldPayloads::runtime),
        )?,
    }
    let captured =
        validated_capture_with_payloads(backend, &paths, Some(&stored["export"]), snapshot, held)?;
    let expected = result(&paths, &launch, snapshot, &captured)?;
    if stored != expected
        || history(backend, &paths)? != (launch, intent, entry)
        || owner_observation(root)?.is_some()
    {
        return Err("候选正式来源导出发布或原账本发生变化".into());
    }
    common::bound_file(backend, descriptor, "唯一候选正式导出")?;
    let mut identity = json!({"kind":IDENTIFICATION,"result":descriptor,"source_generation":stored["source_generation"],
        "source_request":stored["source_request"],"export":stored["export"],"export_sha256":stored["summary"]["export_sha256"],
        "generation_sha256":stored["summary"]["generation_sha256"],"logical_inventory_sha256":stored["summary"]["logical_inventory_sha256"]});
    identity["identity_sha256"] = json!(digest::plan_hash(&identity)?);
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

fn paths(backend: &Path, root: &Path) -> Result<Paths> {
    let absolute = common::local_directory(backend, root, "原 seed 唯一导出账本")?;
    let seed = absolute.parent().ok_or("候选原 seed 目录缺失")?;
    let paths = Paths::for_seed(seed);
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
    if owner["identity"] != current || owner["directory"] != json!(paths.root) {
        return Err("候选原导出控制器未绑定确切原启动".into());
    }
    Ok((launch, intent, entry.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
