//! 原 h 的 R100 只继承原 R99 前缀、R98 存储和 S31 服务，不读取当前服务投影。
use std::path::Path;

use serde_json::{Value, json};

use crate::recovery::clone::native::{
    json as document,
    lifecycle::{lock::ProcessGuard, state},
    resources::common,
};
use crate::{
    Result,
    cli::{CloneSide, StorageOperation, StorageOptions},
};

const COPY: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\c-wkc61101\wkc61111h-p2-r1-continuous-20261111-r1\clone-run";
const SERVICE: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\r8\.local-tests\g\backend\.local-tests\p\backend\.local-tests\reference-fixture\run-wkc61111h-p2-r1\service-run";
const COPY_SHA: &str = "95e7acd6d8dd5ec2fd90f5d5f161e586f2771ac956415ea100a7869bd456435d";
const FAILED_R100_SHA: &str = "97762ceb2c8bacd17a2b1f273a956e409ea7033e9ad213c5c5f0eeb0c043ed65";
const FAILED_R100_RECEIPT: &str =
    "8ff01386b3b8b3141fa9bda6ecb008d3e51324a9a2fe48fb5a65f0704862f48d";
const FAILED_R100_CONTROLLER: &str =
    "7aa225f9ed8baa1eb8a22634ce28d63212d474d89b262d7efe1f48eeedabbbd5";
const SERVICE_SHA: &str = "01148bb938eea387410be930c1eafb7218ef96c6c99fa063cb6ae2771f1309ba";
const R98: &str = "4870a42dc79f4d394327ea29897893e3bb374c29e0ab6be1184c3ab9eb348af8";
const S31: &str = "a176a4b1f6ccd3b4de6ea5df929f31c51c246315b2efff17b8ca817628d555db";
pub(super) const FIELD: &str = "retained_services_reboot";

pub(in crate::recovery::clone::native::resources) struct Held {
    service: ProcessGuard,
    proof: Value,
}

pub(in crate::recovery::clone::native::resources) fn selected(
    run: &Path,
    options: &StorageOptions,
) -> bool {
    cfg!(windows)
        && original_run(run)
        && options.side == CloneSide::Target
        && options.operation == StorageOperation::Restart
}

fn original_run(run: &Path) -> bool {
    run.to_str().is_some_and(|path| {
        let path = path.replace('/', "\\");
        path.strip_prefix(r"\\?\")
            .unwrap_or(&path)
            .eq_ignore_ascii_case(COPY)
    })
}

pub(super) fn pending_attempt(run: &Path, state: &Value) -> Option<u64> {
    if !cfg!(windows) || !original_run(run) {
        return None;
    }
    match state["sha256"].as_str() {
        Some(COPY_SHA) => Some(100),
        Some(FAILED_R100_SHA) => Some(101),
        _ => None,
    }
}

pub(super) fn observe_restart(backend: &Path, run: &Path) -> Result<Value> {
    let proof = observe(backend)?;
    verify_proof(backend, run, &proof)?;
    Ok(proof)
}

pub(in crate::recovery) fn verify_failed_r100(
    backend: &Path,
    run: &Path,
    descriptor: &Value,
) -> Result<()> {
    if pending_attempt(run, descriptor) != Some(101) {
        return Err("R101 缺少原 R100 精确失败账本".into());
    }
    let historical = state::historical(run, descriptor, true)?;
    let attempts = state::attempts(&historical["state"])?;
    let row = attempts.last().ok_or("R100 失败记录缺失")?;
    if attempts.len() != 100
        || row["number"] != 100
        || row["stage"] != "storage-target"
        || row["mode"] != "restart"
        || row["status"] != "failed"
        || row["error_type"] != "StageError"
        || !row["result"].is_null()
        || state::result_path(run, 100).try_exists()?
    {
        return Err("R100 未保持原启动前失败边界".into());
    }
    let mut running = row.clone();
    running["status"] = json!("running");
    running["finished_at"] = Value::Null;
    running["error_type"] = Value::Null;
    let (controller, _) = state::controller_record(run, 100, &running)?;
    let receipt = common::binding(&run.join("failure-0100.json"))?;
    if controller["sha256"] != FAILED_R100_CONTROLLER || receipt["sha256"] != FAILED_R100_RECEIPT {
        return Err("R100 原控制器或失败收据变化".into());
    }
    let expected = json!({"format_version":2,"kind":"devex-stage-failure","attempt":100,
        "controller":controller,"error_type":"StageError","stage":"storage-target",
        "mode":"restart","operation_id":"clone.storage-target.restart"});
    if common::read_bound(backend, &receipt, "原 R100 失败收据")? != expected {
        return Err("R100 失败未绑定同一控制器和阶段".into());
    }
    let output = run.join("storage-target/a0100");
    common::local_directory(backend, &output, "原 R100 空输出目录")?;
    if std::fs::read_dir(output)?.next().is_some() {
        return Err("R100 留下输出，须先核对未确认启动".into());
    }
    Ok(())
}

pub(super) fn preflight(backend: &Path, run: &Path) -> Result<()> {
    if common::binding(&run.join("state.json"))?["sha256"] != COPY_SHA {
        return Err("R100 必须继承原 R99 未启动前缀".into());
    }
    let saved = state::load(run, true)?;
    let attempts = state::attempts(&saved)?;
    let last = attempts.last().ok_or("R100 缺少 R99 前驱")?;
    if attempts.len() != 99 {
        return Err("R100 前驱不是原 R99 启动前失败".into());
    }
    for number in [100, 101] {
        if run.join(format!("g{number:04}")).try_exists()? {
            return Err("R100 前已有来源产品目录，禁止接管".into());
        }
    }
    verify_previous_failure(backend, run, last)
}

fn verify_previous_failure(backend: &Path, run: &Path, last: &Value) -> Result<()> {
    #[cfg(windows)]
    return crate::recovery::source::evidence::reboot_interruption::verify_r99_prelaunch_failure(
        backend, run, last,
    );
    #[cfg(not(windows))]
    {
        let _ = (backend, run, last);
        Err("原 h R100 仅支持 Windows".into())
    }
}

pub(in crate::recovery::clone::native::resources) fn acquire(
    backend: &Path,
    run: &Path,
) -> Result<Held> {
    preflight(backend, run)?;
    let service = ProcessGuard::acquire_existing(Path::new(SERVICE))?;
    let proof = observe(backend)?;
    verify_proof(backend, run, &proof)?;
    preflight(backend, run)?;
    service.check()?;
    Ok(Held { service, proof })
}

fn observe(backend: &Path) -> Result<Value> {
    #[cfg(windows)]
    return crate::recovery::fixture_control::services::observe_retained_reboot(
        backend,
        Path::new(SERVICE),
    );
    #[cfg(not(windows))]
    {
        let _ = backend;
        Err("原 h R100 仅支持 Windows".into())
    }
}

impl Held {
    pub(super) fn check(&self, backend: &Path, run: &Path) -> Result<()> {
        self.service.check()?;
        verify_proof(backend, run, &self.proof)?;
        common::bound_file(backend, &self.proof["owner"], "R100 原服务账本")?;
        let saved = state::load(run, true)?;
        let attempts = state::attempts(&saved)?;
        let running = attempts.last().ok_or("R100 阶段缺席")?;
        if attempts.len() != 100
            || running["number"] != 100
            || running["stage"] != "storage-target"
            || running["mode"] != "restart"
            || running["status"] != "running"
        {
            return Err("R100 持锁执行前缀变化".into());
        }
        Ok(())
    }

    pub(super) fn proof(&self) -> Value {
        self.proof.clone()
    }

    #[cfg(windows)]
    pub(super) fn admission(&self) -> &Value {
        &self.proof["admission"]
    }
}

/// 仅读取已发布描述符和历史前缀；不调用 storage/current 或服务历史投影。
pub(in crate::recovery) fn verify_result(backend: &Path, run: &Path, result: &Value) -> Result<()> {
    let special = original_run(run) && result["side"] == "target" && result["attempt"] == 100;
    match (special, result.get(FIELD)) {
        (true, Some(proof)) => {
            if pending_attempt(run, &proof["copy_state"]) != Some(100) {
                return Err("R100 结果未绑定原 R99 前驱".into());
            }
            verify_proof(backend, run, proof)?;
            let previous = common::read_bound(backend, &proof["previous_rustfs"], "R100 原 R98")?;
            for key in [
                "request",
                "data_directory",
                "api_url",
                "console_url",
                "fixture_handoff",
            ] {
                if result[key] != previous[key] {
                    return Err("R100 未继承原 R98 请求、目录或移交".into());
                }
            }
            let identity = common::validate_process_identity(&result["storage"]["identity"])?;
            let started: u64 = document::text(&identity["started"], "R100 创建刻度")?.parse()?;
            let observed = proof["admission"]["boot_after"]["observed_ticks"]
                .as_u64()
                .ok_or("R100 准入缺少观察刻度")?;
            let latest_boot = boot(&proof["admission"]["boot_before"])?
                .max(boot(&proof["admission"]["boot_after"])?);
            if result["status"] != "storage_restarted"
                || started <= observed
                || started <= latest_boot
            {
                return Err("R100 新存储身份不在本次准入之后".into());
            }
            Ok(())
        }
        (true, None) => Err("R100 缺少原存储跨启动准入绑定".into()),
        (false, Some(_)) => Err("原 h 跨启动准入不能用于其他存储阶段".into()),
        (false, None) => Ok(()),
    }
}

fn verify_proof(backend: &Path, run: &Path, proof: &Value) -> Result<()> {
    document::exact(
        proof,
        &[
            "status",
            "owner",
            "copy_state",
            "previous_redis",
            "previous_rustfs",
            "admission",
            "remote_writes",
            "inputs",
        ],
        "R100 跨启动准入",
    )?;
    if !original_run(run)
        || proof["status"] != "retained_services_host_reboot_observed"
        || proof["remote_writes"] != 0
        || proof["owner"]["sha256"] != SERVICE_SHA
    {
        return Err("R100 跨启动准入未绑定原两个账本".into());
    }
    let copy = &proof["copy_state"];
    let count = match pending_attempt(run, copy) {
        Some(100) => 99,
        Some(101) => {
            verify_failed_r100(backend, run, copy)?;
            100
        }
        _ => return Err("RustFS 跨启动准入未绑定原复制账本".into()),
    };
    let prefix = state::historical(run, copy, true)?;
    let service = Path::new(SERVICE);
    let service_prefix = state::historical(service, &proof["owner"], true)?;
    if prefix["historical_attempts"] != count || service_prefix["historical_attempts"] != 31 {
        return Err("R100 跨启动前缀长度不同".into());
    }
    if service_prefix["state"]["manifest"] != proof["inputs"]["manifest"] {
        return Err("R100 原服务清单不是原账本登记".into());
    }
    let rustfs = fixed(
        backend,
        &proof["previous_rustfs"],
        &state::result_path(run, 98),
        R98,
    )?;
    if common::bound_file(backend, &rustfs["request"], "R100 原固定请求")?
        != run.join("storage-target/request.json")
    {
        return Err("R100 固定请求不属于原存储登记".into());
    }
    let redis = fixed(
        backend,
        &proof["previous_redis"],
        &state::result_path(service, 31),
        S31,
    )?;
    verify_inputs(backend, service, proof)?;
    let successor = common::read_bound(backend, &redis["successor"], "R100 原 S31 后继")?;
    let authority = common::read_bound(backend, &successor["authority"], "R100 原 S31 准入")?;
    let redis_runtime =
        common::read_bound(backend, &successor["redis"]["request"], "R100 原 S31 请求")?;
    let runtime_path = Path::new(document::text(
        &successor["redis"]["request"]["path"],
        "S31 请求路径",
    )?)
    .parent()
    .ok_or("S31 请求没有目录")?
    .join("runtime.json");
    let runtime = document::read(&common::common_file(
        backend,
        &runtime_path,
        "原 S31 运行收据",
    )?)?;
    if runtime != successor["redis"]["runtime"]
        || runtime["request_sha256"]
            != crate::recovery::clone::native::digest::plan_hash(&redis_runtime)?
    {
        return Err("R100 原 S31 请求或运行收据变化".into());
    }
    verify_admission(
        &proof["admission"],
        &authority["admission"]["boot_after"],
        &json!([
            rustfs["storage"]["identity"],
            runtime["supervisor"],
            runtime["process"]
        ]),
    )
}

fn verify_inputs(backend: &Path, service: &Path, proof: &Value) -> Result<()> {
    let inputs = &proof["inputs"];
    document::exact(
        inputs,
        &["manifest", "review", "bootstrap"],
        "R100 原服务输入",
    )?;
    if common::bound_file(backend, &inputs["manifest"], "R100 原服务清单")?
        != service.join("manifest.json")
    {
        return Err("R100 服务清单路径不同".into());
    }
    let manifest = common::read_bound(backend, &inputs["manifest"], "R100 原服务清单")?;
    for key in ["review", "bootstrap"] {
        if manifest[key] != inputs[key] {
            return Err("R100 原服务输入不匹配".into());
        }
        common::bound_file(backend, &inputs[key], "R100 原服务输入")?;
    }
    Ok(())
}

fn fixed(backend: &Path, descriptor: &Value, path: &Path, sha: &str) -> Result<Value> {
    if descriptor["sha256"] != sha
        || common::bound_file(backend, descriptor, "R100 固定原件")? != path
    {
        return Err("R100 固定原件绑定变化".into());
    }
    common::read_bound(backend, descriptor, "R100 固定原件")
}

fn verify_admission(admission: &Value, original: &Value, members: &Value) -> Result<()> {
    document::exact(
        admission,
        &["boot_before", "boot_after", "previous_members"],
        "R100 启动观察",
    )?;
    if admission["previous_members"] != *members {
        return Err("R100 原成员身份变化".into());
    }
    let original = boot(original)?;
    let before = boot(&admission["boot_before"])?;
    let after = boot(&admission["boot_after"])?;
    verify_window(
        original,
        before,
        after,
        admission["boot_before"]["observed_ticks"]
            .as_u64()
            .ok_or("R100 缺少前观察刻度")?,
        admission["boot_after"]["observed_ticks"]
            .as_u64()
            .ok_or("R100 缺少后观察刻度")?,
        members,
    )
}

fn verify_window(
    original: u64,
    before: u64,
    after: u64,
    observed_before: u64,
    observed_after: u64,
    members: &Value,
) -> Result<()> {
    const DRIFT: u64 = 60 * 10_000_000;
    if before.checked_sub(original).is_none_or(|gap| gap <= DRIFT)
        || after.checked_sub(original).is_none_or(|gap| gap <= DRIFT)
        || before.abs_diff(after) > DRIFT
        || observed_after < observed_before
        || observed_before < before
        || observed_after < after
    {
        return Err("R100 缺少后一次 Windows 启动证明".into());
    }
    let members = document::array(members, "R100 原成员")?;
    if members.len() != 3 {
        return Err("R100 缺少三个原成员".into());
    }
    for member in members {
        if !crate::recovery::source::evidence::reboot_process_exited(member, before)?
            || !crate::recovery::source::evidence::reboot_process_exited(member, after)?
        {
            return Err("R100 原成员不在本次重启之前".into());
        }
    }
    Ok(())
}

fn boot(value: &Value) -> Result<u64> {
    #[cfg(windows)]
    return crate::recovery::source::evidence::verify_host_boot_proof(value);
    #[cfg(not(windows))]
    {
        let _ = value;
        Err("原 h 跨启动证据仅支持 Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SECOND: u64 = 10_000_000;

    fn members(started: u64) -> Value {
        let executable = if cfg!(windows) {
            r"D:\fixture\rustfs.exe"
        } else {
            "/fixture/rustfs"
        };
        json!(
            (2..5)
                .map(|pid| json!({"pid":pid,"started":started.to_string(),"executable":executable}))
                .collect::<Vec<_>>()
        )
    }

    #[test]
    fn retained_h_rejects_same_boot_drift_and_reversed_observation() {
        let original = 9_000 * SECOND;
        let members = members(8_000 * SECOND);
        let observed = 12_000 * SECOND;
        for gap in [0, 1, 59 * SECOND, 60 * SECOND] {
            assert!(
                verify_window(
                    original,
                    original + gap,
                    original + gap,
                    observed,
                    observed + 1,
                    &members
                )
                .is_err()
            );
        }
        let next = original + 61 * SECOND;
        assert!(verify_window(original, next, next, observed, observed + 1, &members).is_ok());
        assert!(verify_window(original, next, next, observed + 1, observed, &members).is_err());
    }

    #[test]
    fn retained_h_rejects_each_old_member_inside_either_boot_margin() {
        let original = 9_000 * SECOND;
        let boot = 10_000 * SECOND;
        let observed = 12_000 * SECOND;
        let safe = members(boot - 300 * SECOND - 1);
        assert!(verify_window(original, boot, boot, observed, observed + 1, &safe).is_ok());
        for index in 0..3 {
            for started in [boot - 300 * SECOND, boot - 1] {
                let mut unsafe_members = safe.clone();
                unsafe_members[index]["started"] = json!(started.to_string());
                assert!(
                    verify_window(
                        original,
                        boot,
                        boot,
                        observed,
                        observed + 1,
                        &unsafe_members
                    )
                    .is_err()
                );
            }
            let mut second_sample_rejects = members(8_000 * SECOND);
            second_sample_rejects[index]["started"] = json!((boot - 300 * SECOND - 1).to_string());
            assert!(
                verify_window(
                    original,
                    boot,
                    boot - 30 * SECOND,
                    observed,
                    observed + 1,
                    &second_sample_rejects
                )
                .is_err()
            );
        }
    }
}
