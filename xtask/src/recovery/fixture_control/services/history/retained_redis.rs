//! 只读核验 RustFS 移交之后登记的原夹具 Redis 后继。
use std::{fs, io, path::Path};

use serde_json::{Value, json};

use super::evidence::{
    binding, bound, check, controller, exact, path_is, read, restart_generation, text,
};
use crate::{
    Result,
    recovery::clone::native::{
        digest, lifecycle::state, resources::common::validate_process_identity,
    },
};

#[cfg(windows)]
#[path = "retained_redis/admission.rs"]
pub(in crate::recovery::fixture_control::services) mod admission;

const ATTEMPT: u64 = 30;
const MODE: &str = "restart-redis-after-handoff";
const PREDECESSOR: &str = "31348214014132c902d60977b8b2f4ae6abe50aeb006c2304b709c12a13434a0";
const HANDOFF: &str = "5ce7475e033702e6829164e0d4733940faccaca96c4348d5948eecda79df2b45";
const INTERRUPTION: &str = "9f7427ba1efb5d00efee29bb11b3b0e44fd0851501d1213a9151605f947ff567";
const MARKER_KEYS: &[&str] = &[
    "ownership_key",
    "ownership_value",
    "sentinel_key",
    "sentinel_value",
];

pub(super) fn validate(
    run: &Path,
    number: usize,
    item: &Value,
    result: &Value,
    history: &mut Value,
) -> Result<()> {
    let sources = &item["sources"];
    check(
        number == ATTEMPT as usize
            && item["number"] == ATTEMPT
            && item["stage"] == super::STAGE
            && item["mode"] == MODE
            && item["status"] == "passed"
            && history["initial_complete"] == true
            && history["closed"] == false
            && history["unsettled"].as_array().is_some_and(Vec::is_empty)
            && history["external_recovery"].is_null()
            && history["restart_predecessor"].is_null()
            && history["retained_redis_successor"].is_null()
            && result["predecessor"] == history["active_generation"]
            && result["handoff"] == history["rustfs_handoff"]
            && result["predecessor"] == sources["predecessor"]
            && result["handoff"] == sources["handoff"]
            && result["owner"] == sources["state_before"]
            && result["controller"] == controller(run, item)?,
        "保留 Redis 后继必须是原移交的唯一相邻阶段并绑定当前控制器",
    )?;
    check(
        bound_at(run, &item["result"], &state::result_path(run, ATTEMPT))? == *result,
        "保留 Redis 后继外层结果已变化",
    )?;
    read_successor(run, result)?;
    history["retained_redis_successor"] = item["result"].clone();
    Ok(())
}

/// 从已校验历史投影的外层结果绑定读取 Redis；运行身份由调用方另行检查。
pub(in crate::recovery) fn runtime(run: &Path, successor_result: &Value) -> Result<Value> {
    let outer = bound_at(run, successor_result, &state::result_path(run, ATTEMPT))?;
    read_successor(run, &outer)
}

fn bound_at(run: &Path, descriptor: &Value, path: &Path) -> Result<Value> {
    check(
        path_is(&descriptor["path"], path),
        "保留 Redis 后继收据不属于固定阶段路径",
    )?;
    bound(run, descriptor)
}

fn verify_outer(run: &Path, outer: &Value) -> Result<()> {
    exact(
        outer,
        &[
            "format_version",
            "kind",
            "run",
            "operation",
            "status",
            "owner",
            "controller",
            "services",
            "handoff",
            "predecessor",
            "successor",
            "remote_writes",
            "resources_deleted",
        ],
    )?;
    check(
        outer["format_version"] == 1
            && outer["kind"] == "reference-fixture-service-lifecycle"
            && path_is(&outer["run"], run)
            && outer["operation"] == MODE
            && outer["status"] == "retained_redis_restarted"
            && outer["services"] == json!({"redis":"running","rustfs":"handed-off"})
            && outer["resources_deleted"] == false,
        "保留 Redis 后继外层结果无效",
    )?;
    check(
        outer["predecessor"]["sha256"] == PREDECESSOR
            && path_is(&outer["predecessor"]["path"], &state::result_path(run, 28))
            && outer["handoff"]["sha256"] == HANDOFF,
        "保留 Redis 后继未绑定已登记的原服务代次与移交结果",
    )
}

fn read_successor(run: &Path, outer: &Value) -> Result<Value> {
    verify_outer(run, outer)?;
    let old = restart_generation(run, &outer["predecessor"])?;
    let handoff = bound_at(run, &outer["handoff"], &state::result_path(run, 29))?;
    let root = run.join("lifecycle-0030");
    let successor = bound_at(run, &outer["successor"], &root.join("retained-redis.json"))?;
    exact(
        &successor,
        &[
            "format_version",
            "kind",
            "attempt",
            "predecessor",
            "handoff",
            "authority",
            "redis",
            "markers_after",
        ],
    )?;
    check(
        successor["format_version"] == 1
            && successor["kind"] == "reference-fixture-retained-redis-successor"
            && successor["attempt"] == ATTEMPT
            && successor["predecessor"] == outer["predecessor"]
            && successor["handoff"] == outer["handoff"],
        "保留 Redis 后继内层收据不属于原代次",
    )?;

    let current = verify_redis(run, &root.join("redis"), &successor["redis"], &old["redis"])?;
    let contract = marker_contract(run, &handoff, &old["redis"]["runtime"])?;
    let authority = bound_at(
        run,
        &successor["authority"],
        &root.join("retained-redis-authority.json"),
    )?;
    verify_marker_authority(&authority, &contract)?;
    verify_admission(run, outer, &old, &handoff, &authority)?;
    verify_marker_confirmation(
        run,
        &root,
        &successor,
        &current,
        &contract,
        &outer["remote_writes"],
    )?;
    Ok(current)
}

fn verify_redis(run: &Path, root: &Path, redis: &Value, old: &Value) -> Result<Value> {
    exact(redis, &["request", "runtime"])?;
    let old_root = run.join("lifecycle-0028").join("redis");
    let mut expected = bound_at(run, &old["request"], &old_root.join("request.json"))?;
    let previous = &old["runtime"];
    check(
        expected["format_version"] == 3
            && expected.get("previous_boot_id").is_none()
            && previous["request_sha256"] == digest::plan_hash(&expected)?
            && path_is(&previous["output"], &old_root),
        "保留 Redis 后继的原请求或运行收据不匹配",
    )?;
    expected["previous_identity"] = previous["process"].clone();
    expected["previous_run_id"] = previous["redis"]["run_id"].clone();
    let request = bound_at(run, &redis["request"], &root.join("request.json"))?;
    let runtime_path = root.join("runtime.json");
    let current = bound_at(run, &binding(&runtime_path)?, &runtime_path)?;
    verify_runtime(root, &request, &current, previous)?;
    check(
        request == expected && current == redis["runtime"],
        "保留 Redis 后继未使用同一请求或缺少精确运行收据",
    )?;
    Ok(current)
}

fn verify_runtime(root: &Path, request: &Value, current: &Value, previous: &Value) -> Result<()> {
    exact(
        current,
        &[
            "format_version",
            "request_sha256",
            "output",
            "launch",
            "supervisor",
            "process",
            "process_receipt",
            "facts",
            "redis",
        ],
    )?;
    let data = &current["redis"];
    exact(
        data,
        &[
            "platform",
            "port",
            "pid",
            "started",
            "executable",
            "sha256",
            "configuration",
            "run_id",
            "tool",
        ],
    )?;
    let process = &current["process"];
    let supervisor = &current["supervisor"];
    validate_process_identity(process)?;
    validate_process_identity(supervisor)?;
    let run_id = text(data, "run_id")?;
    check(
        current["format_version"] == 3
            && current["request_sha256"] == digest::plan_hash(request)?
            && path_is(&current["output"], root)
            && *process != previous["process"]
            && *supervisor != previous["supervisor"]
            && supervisor["pid"] != process["pid"]
            && data["platform"] == "windows"
            && data["tool"] == request["tool"]
            && data["executable"] == request["tool"]["path"]
            && text(process, "executable")?
                .replace('\\', "/")
                .eq_ignore_ascii_case(&text(data, "executable")?.replace('\\', "/"))
            && data["sha256"] == request["tool"]["sha256"]
            && data["configuration"] == request["configuration"]
            && data["port"] == request["port"]
            && data["pid"] == process["pid"]
            && data["started"] == process["started"]
            && data["run_id"] != previous["redis"]["run_id"]
            && current["facts"]["run_id"] == run_id
            && lower_hex(run_id, 40),
        "保留 Redis 后继未使用同一请求或缺少新的精确运行身份",
    )
}

fn marker_contract(run: &Path, handoff: &Value, previous: &Value) -> Result<String> {
    let stop = bound_at(
        run,
        &handoff["evidence"]["rustfs"],
        &run.join("lifecycle-0029").join("rustfs-stopped.json"),
    )?;
    let runtime_path = run
        .join("lifecycle-0028")
        .join("redis")
        .join("runtime.json");
    check(
        handoff["operation"] == "handoff-rustfs"
            && handoff["status"] == "rustfs_handed_off"
            && bound_at(run, &handoff["evidence"]["redis"], &runtime_path)? == *previous
            && stop["redis"]["process"] == previous["process"]
            && stop["redis"]["run_id"] == previous["redis"]["run_id"],
        "保留 Redis 后继未绑定原 RustFS 停机与 Redis 移交",
    )?;
    let contract = text(&stop["redis"], "markers_sha256")?;
    check(lower_hex(contract, 64), "原移交 Redis 标记摘要无效")?;
    Ok(contract.to_owned())
}

fn lower_hex(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn verify_marker_authority(value: &Value, expected: &str) -> Result<()> {
    exact(
        value,
        &["format_version", "kind", "inputs", "admission", "markers"],
    )?;
    exact(&value["markers"], MARKER_KEYS)?;
    check(
        value["format_version"] == 1
            && value["kind"] == "reference-fixture-retained-redis-authority"
            && value["inputs"].is_object()
            && value["admission"].is_object()
            && MARKER_KEYS.iter().all(|key| {
                value["markers"][*key]
                    .as_str()
                    .is_some_and(|field| !field.is_empty())
            })
            && digest::plan_hash(&value["markers"])? == expected,
        "保留 Redis 后继授权未绑定原移交标记",
    )
}

fn verify_admission(
    run: &Path,
    outer: &Value,
    original: &Value,
    handoff: &Value,
    authority: &Value,
) -> Result<()> {
    let inputs = &authority["inputs"];
    exact(
        inputs,
        &[
            "format_version",
            "kind",
            "redis_generation",
            "redis_generation_proof",
            "handoff",
            "interruption",
            "copy_prefix",
            "source_generation",
            "archive_owner",
            "rustfs",
            "storage_request",
            "rustfs_ready",
            "rustfs_launch",
            "rustfs_process",
            "original_rustfs_request",
            "original_redis_request",
        ],
    )?;
    let generation = run.join("lifecycle-0028").join("restart-redis.json");
    check(
        inputs["format_version"] == 1
            && inputs["kind"] == "h-redis-handoff-authority"
            && inputs["redis_generation"] == outer["predecessor"]
            && inputs["handoff"] == outer["handoff"]
            && bound_at(run, &inputs["redis_generation_proof"], &generation)? == *original
            && inputs["original_redis_request"] == original["redis"]["request"]
            && inputs["original_rustfs_request"] == original["rustfs"]["request"],
        "保留 Redis 后继未绑定原夹具授权与服务代次",
    )?;
    let copy_state = Path::new(text(&handoff["copy_state"], "path")?);
    let path = copy_state
        .parent()
        .ok_or("原移交缺少复制账本")?
        .join("g0097")
        .join("reboot-interruption")
        .join("intent.json");
    let before = binding(&path)?;
    check(
        before == inputs["interruption"] && before["sha256"] == INTERRUPTION,
        "保留 Redis 后继未绑定固定重启中断观察",
    )?;
    let interruption = read(&path)?;
    check(
        binding(&path)? == before
            && interruption["kind"] == "h97-source-verification-reboot-interruption"
            && interruption["inputs"]["state"] == inputs["copy_prefix"]
            && interruption["inputs"]["start"] == inputs["source_generation"],
        "保留 Redis 后继的原重启收据或账本前缀变化",
    )?;
    #[cfg(windows)]
    return admission::verify_saved(
        &interruption["host_boot"],
        &original["redis"]["runtime"],
        &authority["admission"],
    );
    #[cfg(not(windows))]
    Err("保留 Redis 后继只接受已登记 Windows 内核启动证明".into())
}

#[cfg(windows)]
fn verify_boot(original: &Value, admission: &Value) -> Result<()> {
    use crate::recovery::source::evidence::verify_host_boot_proof;

    let original = verify_host_boot_proof(original)?;
    let admission = verify_host_boot_proof(admission)?;
    check(
        original.abs_diff(admission) <= 60 * 10_000_000,
        "保留 Redis 后继准入不在原中断后的内核启动窗口",
    )
}

fn verify_marker_confirmation(
    run: &Path,
    root: &Path,
    successor: &Value,
    current: &Value,
    contract: &str,
    remote_writes: &Value,
) -> Result<()> {
    let confirmation = bound_at(
        run,
        &successor["markers_after"],
        &root.join("markers-after.json"),
    )?;
    exact(
        &confirmation,
        &[
            "format_version",
            "kind",
            "intent",
            "process",
            "run_id",
            "contract_sha256",
            "before",
            "after",
        ],
    )?;
    let process = &current["process"];
    let run_id = &current["redis"]["run_id"];
    check(
        confirmation["format_version"] == 1
            && confirmation["kind"] == "reference-fixture-retained-redis-marker-confirmation"
            && confirmation["process"] == *process
            && confirmation["run_id"] == *run_id
            && confirmation["contract_sha256"] == contract
            && confirmation["after"] == "exact",
        "保留 Redis 后继未确认同一运行代次的精确标记后像",
    )?;
    let path = root.join("marker-intent.json");
    match confirmation["before"].as_str() {
        Some("empty") => check(
            *remote_writes == 2
                && bound_at(run, &confirmation["intent"], &path)?
                    == json!({
                        "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
                        "authority":successor["authority"],"process":process,"run_id":run_id,
                        "contract_sha256":contract,"before":"empty"
                    }),
            "空 Redis 前像必须绑定两个已确认标记写入的原意图",
        ),
        Some("retained") => {
            let missing = match fs::symlink_metadata(&path) {
                Ok(_) => false,
                Err(error) if error.kind() == io::ErrorKind::NotFound => true,
                Err(error) => return Err(error.into()),
            };
            check(
                *remote_writes == 0 && confirmation["intent"].is_null() && missing,
                "已保留标记的 Redis 前像只允许零写入且无恢复意图",
            )
        }
        _ => Err("保留 Redis 后继未登记可接受的标记前像".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{binding, verify_marker_authority, verify_marker_confirmation};
    use crate::recovery::clone::native::{digest, json as json_io};
    use serde_json::{Value, json};
    use std::{fs, path::Path};

    fn write(path: &Path, value: &Value) -> Value {
        json_io::write_new(path, value).unwrap();
        binding(path).unwrap()
    }

    #[test]
    fn authority_requires_the_exact_original_marker_contract() {
        let mut authority = json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-authority",
            "inputs":{},"admission":{},
            "markers":{"ownership_key":"owner","ownership_value":"scope",
                "sentinel_key":"sentinel","sentinel_value":"original"}
        });
        let digest = digest::plan_hash(&authority["markers"]).unwrap();
        verify_marker_authority(&authority, &digest).unwrap();
        authority["markers"]["sentinel_value"] = json!("different");
        assert!(verify_marker_authority(&authority, &digest).is_err());
        authority["markers"]["sentinel_value"] = json!("original");
        authority["unexpected"] = json!(true);
        assert!(verify_marker_authority(&authority, &digest).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn admission_requires_a_valid_proof_from_the_original_reboot_window() {
        let record = |boot: u64| {
            let seconds = i64::try_from(boot / 10_000_000).unwrap() - 11_644_473_600;
            let nanos = u32::try_from((boot % 10_000_000 / 10) * 1_000).unwrap();
            let encoded =
                crate::utc_timestamp::rfc3339_seconds_or_micros_from_order_key((seconds, nanos))
                    .unwrap();
            json!({"format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
                "margin_seconds":300,"observed_ticks":boot + 36_000_000_000,
                "uptime_ticks":36_000_000_000_u64,"boot_ticks":boot,"boot_time":encoded})
        };
        let boot = 130_000_000_000_000_019;
        let original = record(boot);
        let within = record(boot + 600_000_000);
        super::verify_boot(&original, &within).unwrap();
        assert!(super::verify_boot(&original, &record(boot + 600_000_001)).is_err());
        let mut invalid = within;
        invalid["source"] = json!("/proc/stat");
        assert!(super::verify_boot(&original, &invalid).is_err());
    }

    #[test]
    fn restored_markers_require_exact_intent_and_two_writes() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("lifecycle-0030");
        fs::create_dir(&root).unwrap();
        let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
        let contract = "a".repeat(64);
        let authority = json!({"path": root.join("retained-redis-authority.json"),
            "bytes":90,"sha256":"b".repeat(64)});
        let intent = write(
            &root.join("marker-intent.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
                "authority":authority,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"empty"
            }),
        );
        let after = write(
            &root.join("markers-after.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
                "intent":intent,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"empty","after":"exact"
            }),
        );
        let successor = json!({"authority":authority,"markers_after":after});
        let validate = |current: &Value, count: u32| {
            verify_marker_confirmation(
                run.path(),
                &root,
                &successor,
                current,
                &contract,
                &json!(count),
            )
        };
        validate(&current, 2).unwrap();
        assert!(validate(&current, 0).is_err());
        let mut foreign = current.clone();
        foreign["redis"]["run_id"] = json!("foreign");
        assert!(validate(&foreign, 2).is_err());
        fs::write(root.join("marker-intent.json"), b"{}").unwrap();
        assert!(validate(&current, 2).is_err());
    }

    #[test]
    fn retained_markers_require_zero_writes_and_no_intent_file() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("lifecycle-0030");
        fs::create_dir(&root).unwrap();
        let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
        let contract = "a".repeat(64);
        let after = write(
            &root.join("markers-after.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
                "intent":null,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"retained","after":"exact"
            }),
        );
        let successor = json!({"markers_after":after});
        let validate = |count: u32| {
            verify_marker_confirmation(
                run.path(),
                &root,
                &successor,
                &current,
                &contract,
                &json!(count),
            )
        };
        validate(0).unwrap();
        assert!(validate(2).is_err());
        fs::write(root.join("marker-intent.json"), b"{}").unwrap();
        assert!(validate(0).is_err());
    }
}
