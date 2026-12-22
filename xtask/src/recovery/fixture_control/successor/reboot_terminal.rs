//! 只观察已登记的两次存储中断。原运行账本、持锁者、启动与成员证明保持只读。
//! 服务未留下正常关闭收据时保留这一事实，不生成关闭、启动或写入授权。
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    recovery::{
        clone::native::{
            cache, digest, json as document,
            lifecycle::{identity, lock, state},
            resources::common,
            target_verify::{authority, fresh::dual_history, guard::Inputs},
        },
        fixture_control::services::{history, lifecycle::readonly},
        source::evidence::{host_boot_proof, reboot_process_exited, verify_host_boot_proof},
    },
};

#[path = "reboot_terminal/snapshot.rs"]
mod snapshot;

// 仅接受两套已签运行的原子目录。集合摘要同时覆盖历史结果和当前代次的所有
// 角色文件，包括空日志、未正常关闭的失败事实及 P16 的完整成员收据。
struct Case {
    fixture: &'static str,
    scope: &'static str,
    child: &'static str,
    manifest: &'static str,
    owner: &'static str,
    inventory: &'static str,
    stages: u64,
    files: usize,
    stopped: Option<usize>,
}

const RESTORE: Case = Case {
    fixture: "r4b",
    scope: "services-fixture-seed-v1p14r4",
    child: "candidate-source-export/dual-successor",
    manifest: "d7ab427ceb7490fb75ab28e7e1b141607f8fd0b313aa89984909b2bdaa99d253",
    owner: "effd1f4e7b8776f10a4c1679563069f0c525cd97c789ae7da3f9191e9332bdd5",
    inventory: "380d10e63b07be311417a8c18953a2b21fd2da5006eee9a1a8d95cfc9ceb21bd",
    stages: 3,
    files: 40,
    stopped: None,
};

const MEASUREMENT: Case = Case {
    fixture: "b1dx16",
    scope: "services-fixture-candidate-v1p16r4",
    child: "lifecycle-0005",
    manifest: "b4a49d353e405936aa83d269a0df568bf0ebecc162dc58229f3873a150670ceb",
    owner: "0f9e17f0e68bc8e25edf6911533f15c02f0e91ecd917fa73057ebfab625c7668",
    inventory: "b9dc5f778091575dd778e7158ce21824b2d76bdb342d8bd610416c68a77d6a5b",
    stages: 5,
    files: 38,
    stopped: Some(285),
};

impl Case {
    fn select(backend: &Path, run: &Path) -> Result<&'static Self> {
        let root = backend.join(
            ".local-tests/g4b/backend/.local-tests/p4/backend/.local-tests/reference-fixture",
        );
        [&RESTORE, &MEASUREMENT]
            .into_iter()
            .find(|case| root.join(case.fixture).join("service-run") == run)
            .ok_or_else(|| "存储中断观察仅接受原协调根下已登记的两份服务账本".into())
    }

    fn generation(&self, run: &Path) -> PathBuf {
        run.join(self.child).components().collect()
    }
}

pub(in crate::recovery) fn inspect(backend: &Path, run: &Path) -> Result<Value> {
    let case = Case::select(backend, run)?;
    common::local_directory(backend, run, "原存储账本")?;
    let snapshot = lock::lock_snapshot(run)?;
    let (_, binding, owner) = snapshot.as_ref().ok_or("缺少事故原存储锁")?;
    if binding["sha256"] != case.owner || owner["manifest_sha256"] != case.manifest {
        return Err("存储锁不属于本次中断或原服务清单不一致".into());
    }
    let inventory = inventory(backend, run, case)?;
    let inputs = Inputs::open(
        inventory
            .values()
            .cloned()
            .chain([run.join("run.lock/owner.json")]),
    )?;
    let result = (|| {
        verify_inventory(&inventory, case)?;
        let proof = host_boot_proof()?;
        let boot = verify_host_boot_proof(&proof)?;
        let history = generation(backend, run, case)?;
        let child = case.generation(run);
        let rustfs = document::read(&child.join("rustfs/request.json"))?;
        let redis = document::read(&child.join("redis/request.json"))?;
        let actor = document::read(&child.join("rustfs/actor.json"))?;
        let launch = document::read(&child.join("redis/launch-request.json"))?;
        let resources = resources(run, &rustfs, &redis, &actor, &launch)?;
        let observation = (|| {
            let mut identities = rustfs_members(&child, case, &history, &rustfs, &actor)?;
            let runtime = cache_runtime(backend, &child, case, &history, &redis)?;
            let control = common::read_bound(backend, &actor["controller"], "存储原启动控制器")?;
            let storage_controller = &control["owner"]["identity"];
            if storage_controller["executable"] != actor["tool"]["path"]
                || launch["owner"]["executable"] != launch["coordinator"]["path"]
            {
                return Err("存储启动控制器身份与原工具不一致".into());
            }
            identities.extend([
                runtime["supervisor"].clone(),
                runtime["process"].clone(),
                storage_controller.clone(),
                launch["owner"].clone(),
                owner["identity"].clone(),
            ]);
            let addresses = [
                document::text(&rustfs["api_url"], "原 RustFS 接口")?.to_owned(),
                document::text(&rustfs["console_url"], "原 RustFS 控制台")?.to_owned(),
                format!(
                    "http://127.0.0.1:{}",
                    redis["port"].as_u64().ok_or("原 Redis 端口无效")?
                ),
            ];
            snapshot::verify(case, &identities, &addresses, boot)?;
            Ok(summary(case, identities.len()))
        })();
        finish(observation, resources.check())
    })();
    let result = finish(result, inputs.check());
    let result = finish(result, check_inventory(backend, run, case, &inventory));
    finish(result, lock::check_recovery_snapshot(run, &snapshot))
}

/// 重建旧代的不可变文件集合。已释放的原锁不再充当在线凭据。
pub(in crate::recovery) fn historical_inputs(
    backend: &Path,
    run: &Path,
    proof: &Value,
) -> Result<(PathBuf, Vec<PathBuf>)> {
    let case = Case::select(backend, run)?;
    let files = inventory(backend, run, case)?;
    verify_inventory(&files, case)?;
    if *proof != summary(case, case.stopped.map_or(8, |count| count + 6)) {
        return Err("原存储终态与已签作用域不符".into());
    }
    Ok((case.generation(run), files.into_values().collect()))
}

fn summary(case: &Case, identities: usize) -> Value {
    json!({
        "format_version":1, "kind":"fixture-storage-reboot-terminal",
        "status":"external_termination_observed", "scope_id":case.scope,
        "service_manifest_sha256":case.manifest, "owner_sha256":case.owner,
        "evidence_sha256":case.inventory, "files":case.files,
        "recorded_identities":identities, "rustfs_stopped_members":case.stopped,
        "ports_idle":3, "redis_job_exit_proof":null, "normal_shutdown_proof":null,
        "remote_writes":0, "resources_deleted":false, "restart_authorized":false,
        "marker_write_authorized":false, "automatic_retry_permitted":false
    })
}

fn finish<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => Err(format!("{error}；中断观察终检同时失败：{check}").into()),
    }
}

type Inventory = BTreeMap<String, PathBuf>;

fn inventory(backend: &Path, run: &Path, case: &Case) -> Result<Inventory> {
    let child = case.generation(run);
    let mut files = Inventory::new();
    let mut add = |path: PathBuf| -> Result<()> {
        let name = path
            .strip_prefix(run)?
            .to_str()
            .ok_or("事故文件路径无法核对")?
            .replace('\\', "/");
        let path = common::common_file(backend, &path, "存储事故原件")?;
        if files.insert(name, path).is_some() {
            return Err("存储事故原件出现重复路径".into());
        }
        Ok(())
    };
    for file in ["manifest.json", "state.json"] {
        add(run.join(file))?;
    }
    for number in 1..=case.stages {
        add(state::controller_path(run, number))?;
    }
    let mut directories = vec![run.join("results"), child.clone()];
    while let Some(dir) = directories.pop() {
        common::local_directory(backend, &dir, "原存储证据目录")?;
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let path = item.path();
            let meta = fs::symlink_metadata(&path)?;
            if digest::linked(&meta) {
                return Err("存储证据目录出现重解析点".into());
            }
            if meta.is_file() && common::link_count_for(&path, &meta)? == 1 {
                add(path)?;
            } else if meta.is_dir()
                && dir == child
                && (path == child.join("rustfs")
                    || path == child.join("redis")
                    || case.stopped.is_none() && path == child.join("results"))
            {
                directories.push(path);
            } else {
                return Err("存储证据目录含额外子目录、硬链接或非常规文件".into());
            }
        }
    }
    Ok(files)
}

fn check_inventory(backend: &Path, run: &Path, case: &Case, before: &Inventory) -> Result<()> {
    let after = inventory(backend, run, case)?;
    if after != *before {
        return Err("中断核验期间存储证据目录成员变化".into());
    }
    verify_inventory(&after, case)
}

fn verify_inventory(files: &Inventory, case: &Case) -> Result<()> {
    if files.len() != case.files || inventory_hash(files)? != case.inventory {
        return Err("本次中断的服务清单、结果、日志、成员或启动原件不完整或发生变化".into());
    }
    Ok(())
}

// 路径按 UTF-8 字节排序，逐项绑定相对路径、NUL、文件 SHA-256 小写文本和换行。
// 仅报告集合摘要，日志、配置与命令行均不进入输出。
fn inventory_hash(files: &Inventory) -> Result<String> {
    let mut hash = Sha256::new();
    for (name, path) in files {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(digest::file(path)?.sha256.as_bytes());
        hash.update(b"\n");
    }
    Ok(hex::encode(hash.finalize()))
}

fn generation(backend: &Path, run: &Path, case: &Case) -> Result<Value> {
    let ledger = state::load(run, true)?;
    let manifest = common::read_bound(backend, &ledger["manifest"], "原服务清单")?;
    history::validate_manifest(&manifest)?;
    let entries = state::attempts(&ledger)?;
    if ledger["manifest"] != state::manifest_binding(run)?
        || ledger["manifest"]["sha256"] != case.manifest
        || manifest["scope_id"] != case.scope
        || entries.len() != usize::try_from(case.stages)?
        || entries.iter().any(|entry| entry["status"] != "passed")
    {
        return Err("原夹具服务清单、范围或连续成功阶段不符".into());
    }
    let child = case.generation(run);
    let generation = if case.stopped.is_none() {
        let child_manifest = document::read(&child.join("manifest.json"))?;
        let descriptor = &child_manifest["successor_request"];
        let request = common::read_bound(backend, descriptor, "双服务原后继请求")?;
        let terminal = document::read(&child.join("terminal.json"))?;
        let original = common::read_bound(backend, &terminal["original_request"], "原候选请求")?;
        let history = dual_history::read(backend, run, descriptor, &request, &original)?;
        history.check()?;
        if history.child != child
            || history.receipt != common::binding(&child.join("reconciled.json"))?
        {
            return Err("存储代次与原双服务和解不一致".into());
        }
        history.result
    } else {
        let history = history::validate(run, &ledger, true, true)?;
        let published = &history["active_generation"];
        let restart = common::read_bound(backend, published, "测量原第五代签收")?;
        if history["closed"] != false
            || !history["unsettled"].as_array().is_some_and(Vec::is_empty)
            || *published != common::binding(&state::result_path(run, case.stages))?
            || restart["generation"] != common::binding(&child.join("restart.json"))?
        {
            return Err("测量代次没有绑定原第五阶段正式签收".into());
        }
        common::read_bound(backend, &restart["generation"], "测量原重启代次")?
    };
    Ok(generation)
}

struct Resources {
    files: Inputs,
    storage: Inputs,
    cache: Inputs,
    cache_path: PathBuf,
}

impl Resources {
    fn check(&self) -> Result<()> {
        let contents = fs::read_dir(&self.cache_path)?
            .map(|item| item.map(|entry| entry.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        let members = if contents.len() == 1 && contents[0] == "redis.conf" {
            Ok(())
        } else {
            Err("原缓存目录出现未登记状态，禁止推断空缓存".into())
        };
        let result = finish(members, self.files.check());
        let result = finish(result, self.storage.check());
        finish(result, self.cache.check())
    }
}

fn resources(
    run: &Path,
    rustfs: &Value,
    redis: &Value,
    actor: &Value,
    launch: &Value,
) -> Result<Resources> {
    let base = run.parent().ok_or("原夹具根目录缺失")?;
    let backend = Path::new(document::text(&actor["backend"], "原协调根")?);
    let storage = Inputs::directory(&base.join("rustfs"))?;
    let cache_path = base.join("redis");
    let cache = Inputs::directory(&cache_path)?;
    if common::directory_identity(backend, &rustfs["data_directory"])? != base.join("rustfs")
        || common::directory_identity(backend, &redis["directory"])? != cache_path
        || common::bound_file(backend, &redis["configuration"], "原 Redis 配置")?
            != cache_path.join("redis.conf")
    {
        return Err("原存储数据目录或缓存配置身份变化".into());
    }
    let mut bindings = cache::windows_tool::package_bindings(&redis["tool"])?;
    bindings.extend([
        rustfs["executable"].clone(),
        actor["tool"].clone(),
        launch["coordinator"].clone(),
        rustfs["credential_files"]["access_key"].clone(),
        rustfs["credential_files"]["secret_key"].clone(),
        redis["configuration"].clone(),
    ]);
    let paths = bindings
        .iter()
        .map(|bound| document::text(&bound["path"], "原工具或私有文件").map(PathBuf::from))
        .collect::<Result<Vec<_>>>()?;
    let files = Inputs::open(paths.iter().cloned().collect::<BTreeSet<_>>())?;
    for (path, bound) in paths.iter().zip(&bindings) {
        let file = files.file_digest(path)?;
        if !path.is_absolute()
            || bound["sha256"] != file.sha256
            || bound.get("bytes").is_some_and(|n| *n != file.bytes)
        {
            return Err("存储工具包、控制器、配置或运行凭据原件变化".into());
        }
    }
    let held = Resources {
        files,
        storage,
        cache,
        cache_path,
    };
    held.check()?;
    Ok(held)
}

fn rustfs_members(
    child: &Path,
    case: &Case,
    generation: &Value,
    request: &Value,
    actor: &Value,
) -> Result<Vec<Value>> {
    let dir = child.join("rustfs");
    let tree = document::read(&dir.join("rustfs-tree.json"))?;
    let operation = document::text(&tree["operation_id"], "原存储操作")?;
    let member = |suffix: &str| dir.join(format!("rustfs-members-{operation}-{suffix}.json"));
    let supervisor = document::read(&member("ready"))?;
    let product = document::read(&member("product"))?;
    let tree_dir = Path::new(document::text(&tree["runtime_directory"], "原监督目录")?);
    if tree["kind"] != "full-stack-process-tree"
        || tree["format_version"] != 2
        || tree["group_id"] != tree["supervisor"]["pid"]
        || tree["scope_id"] != case.scope
        || tree["role"] != "rustfs"
        || tree_dir != dir
        || actor["operation_id"] != operation
        || actor["output"] != tree["runtime_directory"]
        || tree["supervisor"]["executable"] != actor["tool"]["path"]
        || tree["monitor"]["executable"] != actor["tool"]["path"]
        || tree["process"]["executable"] != request["executable"]["path"]
        || supervisor
            != json!({"format_version":1,"operation_id":operation,
            "directory":tree["runtime_directory"],"role":"rustfs","scope_id":case.scope,
            "supervisor":tree["supervisor"],"monitor":tree["monitor"]})
        || product
            != json!({"identity":tree["process"],"operation_id":operation,"monitor":tree["monitor"]})
    {
        return Err("RustFS 成员启动、监督或产品收据不属于原代次".into());
    }
    storage_records(&dir, case, generation, request, actor, &tree)?;
    let mut members = if let Some(count) = case.stopped {
        let path = member("stopped");
        if digest::file(&path)?.sha256 != snapshot::STOPPED {
            return Err("成员终态收据与本次中断绑定不一致".into());
        }
        let proof = document::read(&path)?;
        completion(&tree, &proof, count)?
    } else {
        if member("stopped").try_exists()? {
            return Err("原候选事故与新增成员关闭收据冲突".into());
        }
        vec![tree["supervisor"].clone(), tree["process"].clone()]
    };
    members.push(tree["monitor"].clone());
    Ok(members)
}

fn completion(tree: &Value, proof: &Value, count: usize) -> Result<Vec<Value>> {
    readonly::check_restore_completion(tree, proof)?;
    let members = document::array(&proof["members"], "原存储停止成员")?;
    if members.len() != count
        || !members.contains(&tree["process"])
        || members.contains(&tree["monitor"])
    {
        return Err("测量的成员收据不完整或包含非 Job 成员".into());
    }
    Ok(members.to_vec())
}

fn storage_records(
    dir: &Path,
    case: &Case,
    generation: &Value,
    request: &Value,
    actor: &Value,
    tree: &Value,
) -> Result<()> {
    let binding = |name: &str| common::binding(&dir.join(name));
    let read = |name: &str| document::read(&dir.join(name));
    let receipt = read("actor-binding.json")?;
    let path = dir.join("actor.json");
    let (device, inode) = common::device_inode_for(&path, &fs::symlink_metadata(&path)?)?;
    let expected = &generation["rustfs"]["storage"];
    let ready = read("ready.json")?;
    let process = read("process.json")?;
    let launch = read("launch.json")?;
    let intent = read("intent.json")?;
    if receipt != json!({"binding":binding("actor.json")?,"device":device,"inode":inode})
        || actor["request"] != *request
        || request["scope_id"] != case.scope
        || ready["attempt"] != actor["number"]
        || ready["controller"] != actor["controller"]
        || ready["request"] != actor["manifest"]
        || ready["storage"] != *expected
        || ready["listeners"] != json!([request["api_url"], request["console_url"]])
        || expected["identity"] != tree["process"]
        || expected["sha256"] != request["executable"]["sha256"]
        || expected["tree"] != binding("rustfs-tree.json")?
        || expected["process_receipt"] != binding("process.json")?
        || expected["launch_receipt"] != binding("launch.json")?
        || intent["controller"] != actor["controller"]
        || intent["request"] != actor["manifest"]
        || intent["attempt"] != actor["number"]
        || launch["arguments"] != intent["arguments"]
        || launch["credential_files"] != request["credential_files"]
        || launch["identity"] != tree["process"]
        || launch["scope_id"] != case.scope
        || process["intent"] != binding("intent.json")?
        || process["identity"] != tree["process"]
        || process["api_url"] != request["api_url"]
        || process["console_url"] != request["console_url"]
        || process["data_dir"] != request["data_directory"]["path"]
        || read("rustfs.json")?["identity"] != tree["process"]
        || read("spawned.json")?["pid"] != tree["process"]["pid"]
    {
        return Err("RustFS 启动控制、进程和存储登记不一致".into());
    }
    Ok(())
}

fn cache_runtime(
    backend: &Path,
    child: &Path,
    case: &Case,
    generation: &Value,
    request: &Value,
) -> Result<Value> {
    let dir = child.join("redis");
    let path = dir.join("runtime.json");
    let runtime = document::read(&path)?;
    let result = &generation["redis"];
    let accepted = if case.stopped.is_some() {
        result["runtime"] == runtime
    } else {
        result["runtime"] == common::binding(&path)? && result["redis"] == runtime["redis"]
    };
    if !accepted
        || request["scope_id"] != case.scope
        || common::bound_file(backend, &result["request"], "原缓存请求")?
            != dir.join("request.json")
        || cache::reboot_predecessor_request(backend, &path, &runtime)? != *request
    {
        return Err("Redis 已签代次与冻结监督、配置或原接受收据不符".into());
    }
    Ok(runtime)
}

// 拒绝旧身份、启动时刻在安全余量内的身份及无法打开或无法稳定读取的复用 PID。
// 原同代进程一律不得借用其他事故的快照或已退出映像例外。
fn current_process(pid: u32) -> Result<Option<Value>> {
    use winsafe::{HPROCESS, co, prelude::kernel_Hprocess};

    let handle = match HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    ) {
        Ok(handle) => handle,
        Err(co::ERROR::INVALID_PARAMETER) => return Ok(None),
        Err(error) => return Err(format!("无法打开原成员 {pid} 的进程句柄：{error}").into()),
    };
    let status = handle.WaitForSingleObject(Some(0))?;
    let (started, exited) = identity::windows_lifetime(&handle, pid)?;
    let first = identity::windows_snapshot(&handle, pid)?;
    let expected_start = started.to_string();
    let live = status == co::WAIT::TIMEOUT && exited == 0;
    let ended = status == co::WAIT::OBJECT_0 && exited >= started;
    if !(live || ended)
        || first["started"].as_str() != Some(expected_start.as_str())
        || identity::windows_snapshot(&handle, pid)? != first
        || identity::windows_lifetime(&handle, pid)? != (started, exited)
        || handle.WaitForSingleObject(Some(0))? != status
    {
        return Err(format!("原成员 {pid} 的同句柄身份或退出状态不一致").into());
    }
    Ok(Some(first))
}

fn exits(
    recorded: &[Value],
    addresses: &[String; 3],
    boot: u64,
    mut observe: impl FnMut(u32) -> Result<Option<Value>>,
    mut closed: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut members = BTreeSet::new();
    for item in recorded {
        if !reboot_process_exited(item, boot)? {
            return Err("存储原成员创建时刻未早于本机重启安全余量".into());
        }
        let pid = u32::try_from(item["pid"].as_u64().ok_or("缺少原成员 PID")?)?;
        let started = document::text(&item["started"], "原成员创建时刻")?.parse::<u64>()?;
        if !members.insert((pid, started)) {
            return Err("原监督身份或成员记录重复".into());
        }
    }
    if members.is_empty() || addresses.iter().collect::<BTreeSet<_>>().len() != addresses.len() {
        return Err("存储原成员为空或端口重复".into());
    }
    let mut sample = || -> Result<Vec<Option<Value>>> {
        members
            .iter()
            .map(|&(pid, original)| {
                let actual = observe(pid)?;
                if let Some(current) = &actual {
                    common::validate_process_identity(current)?;
                    let created =
                        document::text(&current["started"], "复用进程创建时刻")?.parse::<u64>()?;
                    if current["pid"] != pid || created <= original || created < boot {
                        return Err(format!("未证明原成员 {pid} 已退出或 PID 为重启后复用").into());
                    }
                }
                Ok(actual)
            })
            .collect()
    };
    let before = sample()?;
    for address in addresses {
        closed(address)?;
    }
    if sample()? != before {
        return Err("存储原端口核验前后成员状态变化".into());
    }
    for address in addresses {
        closed(address)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/reboot_terminal.rs"]
mod tests;
