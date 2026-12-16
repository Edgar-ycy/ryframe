//! 仅允许原 r4 双终态与已签收的独立候选共用一次原 RustFS 目录。
use super::*;
use crate::recovery::{
    clone::native::{cache::host_control, lifecycle::identity},
    fixture_control::{request::successor, services::history},
};
use std::collections::BTreeSet;

pub(in super::super) const KIND: &str = "candidate-dual-service-successor";
const SCOPE: &str = "services-fixture-seed-v1p14r4";
const REGISTRATION: &str = "aa3d55437e7b6cdcdd64b6cf64148b530ff11e612701f34834c4011d2a38ce6b";
const EXPORT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";
const STOPPED: &str = "f9d6bc9d528dbb02160e38afed7bbc27f80dc0ab752d37aebe8754da029e9f07";
const EXIT: &str = "21a5cf92557708103b7c1f487c4897d9273004ad1714e4a16fcfb488647a1889";
const FAILED: &str = "749a8c59490058992c5224e400e43e4ec71a8489876b8c5deb5a3592940a60bb";
const REQUEST: &str = "2bd8a87671b0470bb6ac11475a16f5f3379001a096d506c886f70a1b9b3a0e98";
const PUBLISHED: &str = "d7d31355053e18393334b7d83b106899541f93c0112e80a09ed8214764c292ae";

fn seed(run: &Path) -> Result<&Path> {
    let service = run.ancestors().nth(2).ok_or("双服务后继缺少父账本")?;
    check(
        service.file_name().is_some_and(|v| v == "service-run")
            && run == service.join("candidate-source-export/dual-successor"),
        "双服务后继必须位于原服务唯一固定目录",
    )?;
    Ok(service)
}

fn contract(child: &Value, original: &Value, attempt: &Value) -> Result<()> {
    document::exact(
        child,
        &[
            "format_version",
            "kind",
            "scope_id",
            "service_manifest",
            "review",
            "bootstrap",
            "terminal",
            "registration",
            "successor_request",
        ],
        "双服务后继清单",
    )?;
    let sources = &attempt["sources"];
    document::exact(
        sources,
        &[
            "request",
            "service_manifest",
            "review",
            "bootstrap",
            "terminal",
            "registration",
            "successor_request",
        ],
        "双服务后继阶段来源",
    )?;
    check(
        child["format_version"] == 1
            && child["kind"] == KIND
            && child["scope_id"] == SCOPE
            && ["scope_id", "review", "bootstrap"]
                .iter()
                .all(|k| original[*k] == child[*k])
            && child["registration"]["sha256"] == REGISTRATION
            && child["successor_request"]["sha256"] == REQUEST
            && child["successor_request"]["bytes"] == 7571
            && attempt["number"] == 1
            && attempt["stage"] == "storage-target"
            && attempt["mode"] == "dual-successor"
            && [
                "service_manifest",
                "review",
                "bootstrap",
                "terminal",
                "registration",
                "successor_request",
            ]
            .iter()
            .all(|k| sources[*k] == child[*k]),
        "双服务后继必须属于原事故、首代服务和唯一签发的新候选",
    )
}

pub(in super::super) fn originals(
    backend: &Path,
    run: &Path,
    child: &Value,
    attempt: &Value,
    request: &Value,
) -> Result<Vec<PathBuf>> {
    let base = seed(run)?;
    let current = state::load(run, true)?;
    check(
        cfg!(windows)
            && state::attempts(&current)? == std::slice::from_ref(attempt)
            && common::bound_file(
                backend,
                &attempt["sources"]["request"],
                "双后继 RustFS 请求",
            )? == run.join("rustfs/request.json")
            && common::bound_file(backend, &child["service_manifest"], "原服务清单")?
                == base.join("manifest.json")
            && common::bound_file(backend, &child["terminal"], "原双终态")?
                == run.join("terminal.json"),
        "双服务后继阶段、清单或收据路径不符",
    )?;
    let original = common::read_bound(backend, &child["service_manifest"], "首代服务")?;
    history::validate_manifest(&original)?;
    contract(child, &original, attempt)?;
    let review = common::read_bound(backend, &original["review"], "原服务审阅")?;
    let ledger = state::load(base, true)?;
    let entries = state::attempts(&ledger)?;
    let original_path = base.join("rustfs/request.json");
    let terminal = common::read_bound(backend, &child["terminal"], "双终态原件")?;
    check(
        Path::new(document::text(&review["future_root"], "审阅服务根")?).join("service-run")
            == base
            && terminal["service_manifest"] == child["service_manifest"]
            && entries.len() == history::INITIAL.len()
            && entries
                .iter()
                .zip(history::INITIAL)
                .all(|(entry, (stage, mode))| {
                    entry["stage"] == stage && entry["mode"] == mode && entry["status"] == "passed"
                })
            && entries[0]["sources"]["request"] == common::binding(&original_path)?
            && document::read(&original_path)? == *request,
        "原三项服务账本或 RustFS 固定请求已改变",
    )?;
    let mut paths = BTreeSet::from([run.join("terminal.json"), original_path]);
    paths.extend(signed(backend, base, child, &terminal)?);
    paths.extend(terminal_files(backend, base, &terminal)?);
    Ok(paths.into_iter().collect())
}

fn signed(backend: &Path, base: &Path, child: &Value, proof: &Value) -> Result<Vec<PathBuf>> {
    let registration = common::bound_file(backend, &child["registration"], "原登记")?;
    let old = document::read(&registration)?;
    let storage = &old["storage_run"];
    let original = common::read_bound(backend, &proof["original_request"], "原请求")?;
    check(
        registration
            .file_name()
            .is_some_and(|v| v == "registration.json")
            && Path::new(document::text(&old["target_directory"], "原初始化位置")?)
                == registration
                    .parent()
                    .ok_or("原登记缺少工作区")?
                    .join("target")
            && old["request"] == proof["original_request"]
            && original["target"]["scope_id"] == "fixture-candidate-v1p14r4"
            && storage["manifest"] == child["service_manifest"]
            && storage["state"] == common::binding(&base.join("state.json"))?
            && Path::new(document::text(&storage["path"], "原登记服务")?) == base,
        "原候选与双终态的服务登记或初像不一致",
    )?;
    let descriptor = &child["successor_request"];
    let input = common::bound_file(backend, descriptor, "新候选原请求")?;
    let dir = input.parent().ok_or("后继请求缺少父目录")?;
    let seal = dir.join("published.json");
    successor::private_directory(dir)?;
    let mut entries = fs::read_dir(dir)?
        .map(|e| e.map(|i| i.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_unstable();
    check(
        entries
            .iter()
            .map(|v| v.to_str())
            .eq([Some("published.json"), Some("request.json")]),
        "后继请求有失败、缺失或额外文件",
    )?;
    let authority = common::binding(&seal)?;
    for file in [&input, &seal] {
        check(
            common::link_count_for(file, &fs::symlink_metadata(file)?)? == 1,
            "签收与请求不允许额外链接",
        )?;
        #[cfg(windows)]
        crate::windows_acl::read(file)?.verify_mysql(false)?;
    }
    let request = document::read(&input)?;
    let relation = common::bound_file(backend, &request["candidate_relationship"], "新候选关系")?;
    let bound = document::read(&relation)?;
    check(
        input == dir.join("request.json")
            && authority["sha256"] == PUBLISHED
            && common::read_bound(backend, &authority, "新候选签收")?
                == json!({"format_version":1,"kind":"fresh-successor-request-published","request":descriptor,"remote_writes":0})
            && request["format_version"] == 2
            && request["kind"] == "devex-clone-fresh-target-successor"
            && request["side"] == "candidate"
            && request["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
            && request["storage"] == original["storage"]
            && bound["original_relationship"] == original["candidate_relationship"]
            && bound["source_export"]["result"] == proof["source_export"],
        "新候选签收、原直建关系或固定导出不一致",
    )?;
    Ok(vec![registration, input, seal, relation])
}

fn terminal_identity(proof: &Value) -> Result<()> {
    document::exact(
        proof,
        &[
            "format_version",
            "kind",
            "original_request",
            "service_manifest",
            "source_export",
            "lineage",
            "rustfs",
            "redis",
            "files",
            "remote_writes",
            "restart_authorized",
            "normal_shutdown_proof",
        ],
        "原双终态",
    )?;
    let cache = &proof["redis"]["terminal"];
    check(
        proof["format_version"] == 1
            && proof["kind"] == "candidate-dual-service-terminal"
            && proof["remote_writes"] == 0
            && proof["restart_authorized"] == false
            && proof["normal_shutdown_proof"].is_null()
            && proof["source_export"]["sha256"] == EXPORT
            && proof["rustfs"]["stopped"]["sha256"] == STOPPED
            && cache["kind"] == "windows-redis-accepted-failure"
            && cache["windows_closed"]["exit"]["sha256"] == EXIT
            && cache["windows_closed"]["failure"]["sha256"] == FAILED,
        "双服务事故不属于原导出或缺少指定的完整关闭证明",
    )
}

fn terminal_files(backend: &Path, base: &Path, proof: &Value) -> Result<BTreeSet<PathBuf>> {
    terminal_identity(proof)?;
    document::exact(
        &proof["rustfs"],
        &[
            "tree",
            "stopped",
            "failure",
            "diagnostic",
            "members",
            "process",
            "supervisor",
            "monitor",
        ],
        "原 RustFS 终态",
    )?;
    document::exact(&proof["redis"], &["terminal", "receipts"], "原 Redis 终态")?;
    document::exact(
        &proof["redis"]["receipts"],
        &["redis", "request", "runtime", "restart_result"],
        "原 Redis 签收",
    )?;
    let root = base.join("candidate-source-export");
    let storage = root.join("rustfs-successor/rustfs");
    let cache = root.join("redis-successor");
    let redis = cache.join("redis");
    let mut paths = BTreeSet::from([
        base.join("manifest.json"),
        base.join("state.json"),
        common::bound_file(backend, &proof["original_request"], "旧候选请求")?,
        root.join("resumed/results/0001.json"),
        root.join("rustfs-successor/results/0001.json"),
    ]);
    for dir in [&storage, &redis] {
        common::local_directory(backend, dir, "原服务事故目录")?;
        for file in fs::read_dir(dir)? {
            let entry = file?;
            let name = entry.file_name();
            let value = name.to_str().ok_or("事故文件名无效")?;
            check(
                entry.file_type()?.is_file()
                    && !matches!(value, "cancel.json" | "actor-cancel.json")
                    && !value.starts_with("rustfs-tree-"),
                "原服务出现冲突的终止或非文件记录",
            )?;
            paths.insert(common::common_file(backend, &entry.path(), "事故原件")?);
        }
    }
    for name in ["start.json", "ready.json", "intent.json", "result.json"] {
        paths.insert(common::common_file(
            backend,
            &cache.join(name),
            "原缓存签收",
        )?);
    }
    for log in [
        storage.join("stdout.log"),
        storage.join("stderr.log"),
        redis.join("redis.stdout.log"),
        redis.join("redis.stderr.log"),
    ] {
        check(paths.contains(&log), "原双终态缺失日志")?;
    }
    let list = paths
        .iter()
        .map(|path| common::binding(path))
        .collect::<Result<Vec<_>>>()?;
    check(
        document::array(&proof["files"], "原件")? == list.as_slice()
            && common::binding(&root.join("resumed/results/0001.json"))? == proof["source_export"]
            && common::read_bound(backend, &proof["source_export"], "正式导出")?["continuation"]
                == proof["lineage"],
        "原导出、双终态证据成员或摘要变化",
    )?;
    rustfs(backend, &storage, proof)?;
    let receipts = &proof["redis"]["receipts"];
    let req = document::read(&redis.join("request.json"))?;
    let runtime = document::read(&redis.join("runtime.json"))?;
    check(
        common::binding(&redis.join("request.json"))? == receipts["request"]
            && common::binding(&redis.join("runtime.json"))? == receipts["runtime"]
            && common::binding(&cache.join("result.json"))? == receipts["restart_result"]
            && runtime["redis"] == receipts["redis"]
            && req["scope_id"] == SCOPE
            && Path::new(document::text(&runtime["output"], "原缓存目录")?) == redis
            && common::binding(&redis.join("exited.json"))?["sha256"] == EXIT
            && common::binding(&redis.join("failed.json"))?["sha256"] == FAILED
            && host_control::accepted_failure(backend, &req, &runtime, false)?
                == proof["redis"]["terminal"],
        "原 Redis 终态、签收或进程绑定不一致",
    )?;
    // 零字节日志仍由双终态完整清单绑定，不能作为要求非空的 actor 输入描述符。
    Ok(paths
        .into_iter()
        .zip(list)
        .filter_map(|(path, item)| (item["bytes"] != 0).then_some(path))
        .collect())
}

fn rustfs(backend: &Path, dir: &Path, proof: &Value) -> Result<()> {
    let storage = &proof["rustfs"];
    let tree = common::read_bound(backend, &storage["tree"], "已停树")?;
    let operation = document::text(&tree["operation_id"], "监督操作")?;
    let stopped = common::read_bound(backend, &storage["stopped"], "原成员")?;
    let failure = dir.join("actor-failed.json");
    let diagnostic = dir.join("actor-failure-diagnostic.json");
    check(
        storage["tree"] == common::binding(&dir.join("rustfs-tree.json"))?
            && storage["tree"] == proof["lineage"]["storage"]["tree"]
            && storage["stopped"]
                == common::binding(&dir.join(format!("rustfs-members-{operation}-stopped.json")))?
            && storage["failure"] == common::binding(&failure)?
            && storage["diagnostic"] == common::binding(&diagnostic)?
            && tree["scope_id"] == SCOPE
            && tree["role"] == "rustfs"
            && stopped["status"] == "stopped"
            && stopped["operation_id"] == operation
            && stopped["error_type"].is_null()
            && ["monitor", "supervisor", "process"]
                .iter()
                .all(|k| tree[*k] == storage[*k])
            && tree["supervisor"] == stopped["supervisor"]
            && tree["monitor"] == stopped["monitor"]
            && document::array(&stopped["members"], "已停成员")?.contains(&tree["process"])
            && storage["members"] == json!(document::array(&stopped["members"], "已停成员")?.len())
            && document::read(&failure)?
                == json!({"operation_id":operation,"stage":"supervision","error_type":"SupervisionFailed","outcome":"closed"})
            && document::read(&diagnostic)?
                == json!({"operation_id":operation,"format_version":1,"observation":{"category":"unknown"},"cleanup":null}),
        "原 RustFS 后继关闭证据不一致",
    )
}

pub(in super::super) fn owner_binding(run: &Path, owner: &Value) -> Result<Value> {
    let parent = seed(run)?;
    identity::validate(owner, run)?;
    export_successor::parent_binding(run, parent, owner)
}

pub(super) fn locked(run: &Path, owner: &Value) -> Result<PathBuf> {
    let parent = seed(run)?;
    let (descriptor, actual) = lock::owner_observation(parent)?.ok_or("缺少原服务父锁")?;
    check(
        actual["identity"] == owner["identity"] && descriptor == owner_binding(run, owner)?,
        "双服务后继父子锁不属于同一身份或清单",
    )?;
    Ok(parent.join("run.lock/owner.json"))
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/services/dual_successor.rs"]
mod tests;
