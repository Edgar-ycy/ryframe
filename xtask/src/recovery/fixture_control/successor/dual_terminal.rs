//! 候选直建在导出与缓存各接续一次后同时中断。只观察原终态，不取得启动权限。
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use crate::{
    Result,
    recovery::{
        clone::native::{
            cache::candidate::successor,
            digest, json as document,
            lifecycle::lock::owner_observation,
            resources::common,
            target_verify::{authority, candidate_storage, fresh::registration::Registration},
        },
        fixture_control::services::lifecycle::readonly,
        monitoring::execution::ProtectedInputs,
    },
};
use serde_json::{Value, json};

const SERVICES: &str = "services-fixture-seed-v1p14r4";

/// 只读命令以原初始化登记为输入。只返回摘要，私有路径、进程及日志原文保留在本机。
pub(in crate::recovery) fn inspect(
    backend: &Path,
    run: &Path,
    registration: &Path,
) -> Result<Value> {
    let file = common::common_file(backend, registration, "原候选初始化登记")?;
    let workspace = file.parent().ok_or("原初始化工作区缺失")?;
    if file != workspace.join("registration.json") {
        return Err("只接受原初始化工作区的 registration.json".into());
    }
    let held = ProtectedInputs::open([file.clone()])?;
    let result = (|| {
        let bound = registration_binding(backend, run, &file)?;
        let record = common::read_bound(backend, &bound, "原初始化登记")?;
        let storage = Path::new(document::text(
            &record["storage_run"]["path"],
            "原服务账本",
        )?);
        let proof = observe(backend, storage, &record["request"])?;
        if registration_binding(backend, run, &file)? != bound {
            return Err("核验期间原初始化登记发生变化".into());
        }
        summary(&bound, &proof)
    })();
    held.finish(result)
}

pub(super) fn registration_binding(backend: &Path, run: &Path, file: &Path) -> Result<Value> {
    let workspace = file.parent().ok_or("原登记没有父目录")?;
    // load 只读严格重建登记、原环境和存储状态，不调用 execute 或创建运行锁。
    Registration::load(backend, workspace)?;
    let registration = document::read(file)?;
    require_paths(file, run, &registration)?;
    if owner_observation(run)?.is_some() {
        return Err("原服务账本存在控制锁，不能签认事故终态".into());
    }
    // 从已登记缓存后继反向核对原运行登记与目标计划，拒绝提交同内容的副本。
    let start = common::common_file(
        backend,
        &run.join("candidate-source-export/redis-successor/start.json"),
        "原缓存接续",
    )?;
    let read = |binding: &Value| common::read_bound(backend, binding, "缓存后继原候选登记");
    let original = read(&document::read(&start)?["observation"])?;
    let runtime = read(&original["incident"]["registration"])?;
    let plan = read(&runtime["target_plan"])?;
    let bound = &plan["fresh_target"]["registration"];
    if common::bound_file(backend, bound, "原候选初始化登记")? != file
        || read(bound)? != registration
    {
        return Err("登记路径或摘要不同于原缓存事故所绑定的初始化".into());
    }
    Ok(bound.clone())
}

fn require_paths(file: &Path, run: &Path, registration: &Value) -> Result<()> {
    let storage = &registration["storage_run"];
    let at = |value: &Value, expected: &Path| -> Result<()> {
        if Path::new(document::text(value, "登记中的原始路径")?) != expected {
            return Err("原候选登记与运行目录、清单或状态路径不符".into());
        }
        Ok(())
    };
    at(
        &registration["target_directory"],
        &file.parent().ok_or("原登记工作区缺失")?.join("target"),
    )?;
    at(&storage["path"], run)?;
    at(&storage["manifest"]["path"], &run.join("manifest.json"))?;
    at(&storage["state"]["path"], &run.join("state.json"))
}

fn summary(registration: &Value, proof: &Value) -> Result<Value> {
    let hash = |entry: &Value| -> Result<String> {
        Ok(document::text(&entry["sha256"], "原证据摘要")?.to_owned())
    };
    Ok(json!({
        "status":"candidate_dual_terminal_verified",
        "registration_sha256":hash(registration)?,
        "source_export_sha256":hash(&proof["source_export"])?,
        "evidence_sha256":digest::plan_hash(proof)?,
        "rustfs_members":proof["rustfs"]["members"].as_u64().ok_or("缺少原成员计数")?,
        "files":document::array(&proof["files"],"事故原件")?.len(),
        "remote_writes":0,
        "restart_authorized":false
    }))
}

/// 传入原候选的 fresh 请求描述符。两项后继必须经原导出独立重建，不能由新请求替代。
pub(in crate::recovery) fn observe(
    backend: &Path,
    run: &Path,
    original_request: &Value,
) -> Result<Value> {
    common::local_directory(backend, run, "原直建服务账本")?;
    let request = common::read_bound(backend, original_request, "原候选请求")?;
    require_original(&request)?;
    let export = run.join("candidate-source-export");
    let rustfs = export.join("rustfs-successor/rustfs");
    let redis = export.join("redis-successor/redis");
    let paths = originals(backend, run, original_request)?;
    let held = ProtectedInputs::open(paths.iter().cloned())?;
    let result = (|| {
        let retired = readonly::RetiredMembers::r4(backend, run)?;
        let selected = candidate_storage::terminal(backend, run, &request, &retired)?
            .ok_or("原请求未使用独立导出后继")?;
        let runtime = selected.runtime.ok_or("导出后继缺少运行绑定")?;
        let lineage = &runtime["lineage"];
        let storage = storage_terminal(backend, &rustfs, lineage, &retired)?;
        let cache = successor::terminal_history(backend, run, &request)?;
        let receipts = &cache["receipts"];
        let redis_request = common::read_bound(backend, &receipts["request"], "缓存后继请求")?;
        let redis_runtime = common::read_bound(backend, &receipts["runtime"], "缓存后继登记")?;
        if common::binding(&redis.join("request.json"))? != receipts["request"]
            || common::binding(&redis.join("runtime.json"))? != receipts["runtime"]
            || redis_request["scope_id"] != SERVICES
            || redis_runtime["redis"] != receipts["redis"]
        {
            return Err("缓存事故未指向同一服务账本的独立后继".into());
        }
        require_cache_exit(
            &redis_runtime,
            &document::read(&redis.join("exited.json"))?,
            &document::read(&redis.join("failed.json"))?,
        )?;
        let files = paths
            .iter()
            .map(|path| common::binding(path))
            .collect::<Result<Vec<_>>>()?;
        if originals(backend, run, original_request)? != paths {
            return Err("两项服务的终态证据目录在核验期间变化".into());
        }
        common::bound_file(backend, original_request, "原候选请求")?;
        observe_absence(&runtime, &redis_runtime)?;
        Ok(json!({
            "format_version":1,"kind":"candidate-dual-service-terminal",
            "original_request":original_request,
            "service_manifest":common::binding(&run.join("manifest.json"))?,
            "source_export":common::binding(&export.join("resumed/results/0001.json"))?,
            "lineage":lineage,"rustfs":storage,"redis":cache,"files":files,
            "remote_writes":0,"restart_authorized":false,"normal_shutdown_proof":null
        }))
    })();
    held.finish(result)
}

fn require_original(request: &Value) -> Result<()> {
    if request["format_version"] != 1
        || request["kind"] != "devex-clone-fresh-target"
        || request["side"] != "candidate"
        || request["target"]["scope_id"] != "fixture-candidate-v1p14r4"
        || !request["candidate_relationship"].is_object()
        || request.get("successor_runtime").is_some()
    {
        return Err("双终态核对仅适用于已登记原直建候选".into());
    }
    Ok(())
}

pub(super) fn originals(backend: &Path, run: &Path, original: &Value) -> Result<BTreeSet<PathBuf>> {
    let root = run.join("candidate-source-export");
    let rustfs = &root.join("rustfs-successor/rustfs");
    let redis = &root.join("redis-successor/redis");
    let mut paths = BTreeSet::from([common::bound_file(backend, original, "原候选请求")?]);
    for name in [
        "manifest.json",
        "state.json",
        "candidate-source-export/resumed/results/0001.json",
        "candidate-source-export/rustfs-successor/results/0001.json",
    ] {
        paths.insert(common::common_file(backend, &run.join(name), "原后继账本")?);
    }
    for dir in [rustfs, redis] {
        common::local_directory(backend, dir, "原后继监督目录")?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("原终态收据文件名无效")?;
            if !entry.file_type()?.is_file() || conflicts_with_terminal(name) {
                return Err("终态目录含取消、停机控制记录或非普通文件".into());
            }
            let path = entry.path();
            if !paths.insert(common::common_file(backend, &path, "原后继监督证据")?) {
                return Err("监督器目录有重复文件".into());
            }
        }
    }
    for (dir, name) in [
        (rustfs, "stderr.log"),
        (rustfs, "stdout.log"),
        (redis, "redis.stderr.log"),
        (redis, "redis.stdout.log"),
    ] {
        if !paths.contains(&dir.join(name)) {
            return Err("后继监督器缺少原日志".into());
        }
    }
    let predecessor = redis.parent().ok_or("缓存后继原目录缺失")?;
    for name in ["start.json", "ready.json", "intent.json", "result.json"] {
        paths.insert(common::common_file(
            backend,
            &predecessor.join(name),
            "缓存后继签收",
        )?);
    }
    Ok(paths)
}

fn conflicts_with_terminal(name: &str) -> bool {
    matches!(name, "actor-cancel.json" | "cancel.json") || name.starts_with("rustfs-tree-")
}

fn storage_terminal(
    backend: &Path,
    expected: &Path,
    lineage: &Value,
    retired: &readonly::RetiredMembers,
) -> Result<Value> {
    let result = common::read_bound(backend, &lineage["result"], "原 RustFS 后继")?;
    // 原启动目录可能混用分隔符，树中的 runtime_directory 是原字符串。
    let directory = Path::new(document::text(&result["ready"]["path"], "原就绪收据")?)
        .parent()
        .ok_or("原 RustFS 目录缺失")?;
    if directory != expected || result["storage"] != lineage["storage"] {
        return Err("原 RustFS 后继与导出血缘不一致".into());
    }
    let binding = common::binding(&directory.join("rustfs-tree.json"))?;
    let tree = common::read_bound(backend, &binding, "原 RustFS 进程树")?;
    let (completion, stopped) = retired.evidence();
    let failure = common::binding(&directory.join("actor-failed.json"))?;
    let diagnostic = common::binding(&directory.join("actor-failure-diagnostic.json"))?;
    if binding != result["storage"]["tree"] || tree["process"] != result["storage"]["identity"] {
        return Err("RustFS 已停止树与原导出后继不是同一代".into());
    }
    require_storage_exit(
        &tree,
        stopped,
        &common::read_bound(backend, &failure, "RustFS 监督失败")?,
        &common::read_bound(backend, &diagnostic, "RustFS 监督诊断")?,
    )?;
    Ok(
        json!({"tree":binding,"stopped":completion,"failure":failure,"diagnostic":diagnostic,
                "members":document::array(&stopped["members"],"RustFS 原成员")?.len(),
        "process":tree["process"],"supervisor":tree["supervisor"],"monitor":tree["monitor"]}),
    )
}

fn require_storage_exit(
    tree: &Value,
    stopped: &Value,
    failure: &Value,
    diagnostic: &Value,
) -> Result<()> {
    let operation = document::text(&tree["operation_id"], "RustFS 操作")?;
    if *failure
        != json!({"operation_id":operation,"stage":"supervision",
        "error_type":"SupervisionFailed","outcome":"closed"})
        || *diagnostic
            != json!({"operation_id":operation,"format_version":1,
            "observation":{"category":"unknown"},"cleanup":null})
        || stopped["operation_id"] != operation
        || stopped["status"] != "stopped"
        || !stopped.get("error_type").is_some_and(Value::is_null)
    {
        return Err("原 RustFS 监督失败、诊断和关闭终态不一致".into());
    }
    let members = document::array(&stopped["members"], "RustFS 原成员")?;
    let mut identities = BTreeSet::new();
    for member in members {
        let id = common::validate_process_identity(member)?;
        if !identities.insert((
            id["pid"].as_u64(),
            document::text(&member["started"], "成员创建时间")?,
        )) {
            return Err("RustFS 退出成员身份重复".into());
        }
    }
    if !members.contains(&tree["supervisor"])
        || !members.contains(&tree["process"])
        || members.contains(&tree["monitor"])
    {
        return Err("RustFS 已关闭 Job 未精确覆盖原监督和产品".into());
    }
    Ok(())
}

fn require_cache_exit(runtime: &Value, exit: &Value, failure: &Value) -> Result<()> {
    if *failure
        != json!({"launch":runtime["launch"],"supervisor":runtime["supervisor"],
        "spawn_attempted":true,"cleanup_completed":true})
        || *exit != json!({"process":runtime["process_receipt"],"returncode":1,"job_empty":true})
    {
        return Err("缓存双收据不属于同代已清空 Job 的原失败".into());
    }
    Ok(())
}

fn observe_absence(runtime: &Value, redis: &Value) -> Result<()> {
    for identity in [&redis["process"], &redis["supervisor"]] {
        let pid = u32::try_from(identity["pid"].as_u64().ok_or("服务原 PID 无效")?)?;
        if common::process_identity(pid)?.is_some() {
            return Err("监督或产品进程仍存在或 PID 已复用".into());
        }
    }
    // RustFS 监督器、产品和全部成员已在原导出血缘校验中按绑定的关闭收据逐一核验。
    for key in ["api_url", "console_url"] {
        authority::require_closed(document::text(&runtime[key], "原 RustFS 地址")?)?;
    }
    let port = redis["redis"]["port"].as_u64().ok_or("缓存缺少原端口")?;
    authority::require_closed(&format!("http://127.0.0.1:{port}"))
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/dual_terminal.rs"]
mod tests;
