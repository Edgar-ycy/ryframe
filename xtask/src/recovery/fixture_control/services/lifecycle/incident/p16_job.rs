//! 同一 Windows 启动期内的双服务事故。保留原失败，不签发正常退出收据。
use super::*;
use crate::recovery::{
    clone::native::{digest, lifecycle::identity},
    fixture_control::services::storage::binding as actor_binding,
    runtime::dataset_authority::reads::history as history_reads,
};
use std::fs;
#[path = "p16_job/held.rs"]
mod held;
pub(in crate::recovery) use held::IncidentWindow;
use winsafe::{HPROCESS, co, prelude::kernel_Hprocess};

pub(super) const VARIANT: &str = "windows-monitor-exited-redis-job-closed";
// 只允许已审阅的原始控制器及首代证据。收据集按角色和文件名排序，摘要不包含凭据。
const MONITOR: &str = "4a38333cc58f1a19510c1349e506fb25775842a6655ead604af65d12c91a4aeb";
const RECEIPTS: &str = "d2966e8d037833d4086b8d4ac3fd0af98e9c295af1f806918e885c73e50a3f80";
const SCOPE: &str = "services-fixture-candidate-v1p16r4";

pub(super) fn applies(tree: &Value, status: &Value) -> bool {
    tree["scope_id"] == SCOPE
        && status["status"] == "failed"
        && status["error_type"] == "MemberCleanupFailed"
}

pub(super) fn observe(
    runtime: &mut dyn Runtime,
    context: &Context,
    services: &Value,
    previous: Option<&Value>,
) -> Result<Option<Value>> {
    let now = host_boot_proof()?;
    let boot = match previous {
        None => &now,
        Some(original) => {
            let evidence = &original["termination"]["evidence"];
            check(evidence["variant"] == VARIANT, "不能跨类别接续夹具事故")?;
            &evidence["host_boot"]
        }
    };
    check_same_boot(boot, &now)?;
    let paths = Origins::new(
        &context.backend,
        &context.run,
        Path::new(text(&services["tree"], "runtime_directory")?),
        Path::new(text(&services["runtime"], "output")?),
    )?;
    let input = Frozen::open(&paths)?;
    input.guard.finish((|| {
        let original = input.capture(&paths, boot)?;
        check(
            original.requests == services["requests"]
                && original.tree == services["tree"]
                && original.cache == services["runtime"]
                && same_file_binding(
                    &services["evidence"]["rustfs_tree"],
                    &original.evidence["rustfs_tree"],
                )?
                && same_file_binding(
                    &services["evidence"]["redis_runtime"],
                    &original.evidence["redis_incident"]["runtime"],
                )?,
            "事故原始凭证不属于当前登记的两项服务",
        )?;
        let retired = || verify_retired(&original, super::super::require_retired);
        retired()?;
        observation::closed(&original.requests["rustfs"])?;
        let redis = runtime.call(
            "cache-accepted-failure",
            json!({"request":original.requests["redis"],"runtime":original.cache,"live":true}),
        )?;
        check(
            redis == original.evidence["redis_incident"],
            "原 Redis 双收据或 Job 状态变化",
        )?;
        observation::closed(&original.requests["rustfs"])?;
        retired()?;
        input.check(&paths)?;
        check_same_boot(boot, &host_boot_proof()?)?;
        Ok(Some(
            json!({"redis":"stopped","rustfs":"external-termination-unreconciled",
            "termination":termination(original.evidence)}),
        ))
    })())
}

pub(super) fn historical(paths: &Origins<'_>, boot: &Value) -> Result<Snapshot> {
    if let Some(original) = held::lookup(paths, boot)? {
        return Ok(original);
    }
    let input = Frozen::open(paths)?;
    input.guard.finish((|| {
        let proof = input.capture(paths, boot)?;
        input.check(paths)?;
        Ok(proof)
    })())
}

type DirectoryIds = [(u64, u64); 2];

struct Frozen {
    files: Vec<PathBuf>,
    directories: DirectoryIds,
    guard: ProtectedInputs,
}

fn inventory(paths: &Origins<'_>) -> Result<(Vec<PathBuf>, DirectoryIds)> {
    let mut files = Vec::new();
    let mut directories = [(0, 0); 2];
    for (index, directory) in [&paths.rustfs, &paths.redis].into_iter().enumerate() {
        directories[index] =
            common::device_inode_for(directory, &fs::symlink_metadata(directory)?)?;
        let mut names = BTreeSet::new();
        for entry in history_reads::entries(directory)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "事故文件名无效")?;
            check(
                entry.file_type()?.is_file()
                    && !digest::linked(&fs::symlink_metadata(entry.path())?)
                    && names.insert(name)
                    && names.len() <= 17,
                "事故服务目录有额外成员、链接或重复文件",
            )?;
        }
        files.extend(names.into_iter().map(|name| directory.join(name)));
    }
    check(files.len() == 29, "事故服务目录缺少原始收据或存在额外输入")?;
    Ok((files, directories))
}

impl Frozen {
    fn open(paths: &Origins<'_>) -> Result<Self> {
        let run = paths.rustfs.parent().ok_or("原监督目录缺少服务账本")?;
        check(
            paths.redis.parent() == Some(run)
                && run.file_name().is_some_and(|name| name == "service-run"),
            "事故只接受原账本直属的首代服务",
        )?;
        let (files, directories) = inventory(paths)?;
        let actor = read(&paths.rustfs.join("actor.json"))?;
        let exe = PathBuf::from(text(&actor["tool"], "path")?);
        check(
            actor["tool"]["sha256"] == MONITOR && actor["tool"] == common::binding(&exe)?,
            "原监督器签收与二进制不同",
        )?;
        let guard = ProtectedInputs::open(files.iter().cloned().chain([
            run.join("manifest.json"),
            run.join("controller-0001.json"),
            exe,
        ]))?;
        let result = Self {
            files,
            directories,
            guard,
        };
        result.check(paths)?;
        Ok(result)
    }

    fn check(&self, paths: &Origins<'_>) -> Result<()> {
        let (files, directories) = inventory(paths)?;
        check(
            self.files == files && self.directories == directories,
            "服务目录身份或成员清单发生变化",
        )?;
        let hashes = files
            .iter()
            .map(|file| -> Result<String> {
                let name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("事故文件名无效")?;
                let role = file
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|n| n.to_str())
                    .ok_or("事故目录名无效")?;
                Ok(format!("{role}/{name}={}", digest::file(file)?.sha256))
            })
            .collect::<Result<Vec<_>>>()?;
        check(
            digest::plan_hash(&json!(hashes))? == RECEIPTS,
            "事故收据集与已核对的首代原件不一致",
        )
    }

    fn capture(&self, paths: &Origins<'_>, boot: &Value) -> Result<Snapshot> {
        let tree_file = common::binding(&paths.rustfs.join("rustfs-tree.json"))?;
        let tree = common::read_bound(paths.backend, &tree_file, "原 RustFS 进程树")?;
        let rustfs_request = common::binding(&paths.rustfs.join("request.json"))?;
        let redis_request = common::binding(&paths.redis.join("request.json"))?;
        let storage = common::read_bound(paths.backend, &rustfs_request, "原 RustFS 请求")?;
        let request = common::read_bound(paths.backend, &redis_request, "原 Redis 请求")?;
        let cache = read_status(paths.backend, &paths.redis.join("runtime.json"), 64 * 1024)?;
        check_started(boot, &tree, &cache)?;
        check(
            tree["runtime_directory"] == json!(paths.rustfs)
                && cache["output"] == json!(paths.redis)
                && storage["scope_id"] == SCOPE
                && request["scope_id"] == SCOPE,
            "监督事故登记目录或服务范围变化",
        )?;
        common::directory_identity(paths.backend, &storage["data_directory"])?;
        common::directory_identity(paths.backend, &request["directory"])?;
        let policy = verify_monitor(paths, &tree, &storage, &cache)?;
        let member_file = common::binding(&observation::receipt(&tree, "stopped")?)?;
        let failed = common::read_bound(paths.backend, &member_file, "原 RustFS 成员清理失败")?;
        let actor = read(&paths.rustfs.join("actor-failed.json"))?;
        let diagnostic = read(&paths.rustfs.join("actor-failure-diagnostic.json"))?;
        let members = verify_failure(&tree, &failed, &actor, &diagnostic)?;
        validate_members(&tree, members, boot)?;
        let incident = host_control::accepted_failure(paths.backend, &request, &cache, false)?;
        let exit = read(&paths.redis.join("exited.json"))?;
        verify_cache(&cache, &incident, &exit)?;
        Ok(Snapshot {
            requests: json!({"rustfs":storage,"redis":request}),
            tree,
            cache,
            evidence: json!({"kind":MIXED_KIND,"variant":VARIANT,"host_boot":boot,
                "receipts_sha256":RECEIPTS,"directory_identities":self.directories,
                "rustfs_request":rustfs_request,"rustfs_tree":tree_file,"rustfs_members":member_file,
                "member_identities":members,"monitor_contract":policy,
                "cleanup":diagnostic["cleanup"],"normal_job_exit_proof":null,
                "redis_request":redis_request,"redis_incident":incident}),
        })
    }
}

fn verify_monitor(
    paths: &Origins<'_>,
    tree: &Value,
    request: &Value,
    cache: &Value,
) -> Result<Value> {
    let descriptor = read(&paths.rustfs.join("actor-binding.json"))?;
    actor_binding::verify_snapshot(&descriptor)?;
    let actor = common::read_bound(paths.backend, &descriptor["binding"], "原监督器登记")?;
    let run = paths.rustfs.parent().ok_or("缺少原夹具服务根目录")?;
    let tool = &actor["tool"];
    let file = Path::new(text(tool, "path")?);
    check(
        actor["operation_id"] == tree["operation_id"]
            && actor["request"] == *request
            && actor["number"] == 1
            && actor["output"] == json!(paths.rustfs)
            && actor["manifest"] == common::binding(&run.join("manifest.json"))?
            && actor["controller"] == common::binding(&run.join("controller-0001.json"))?
            && tool["sha256"] == MONITOR
            && *tool == common::binding(file)?
            && !digest::linked_path(file)?.contains(&true)
            && tool["path"] == tree["monitor"]["executable"]
            && tool["path"] == tree["supervisor"]["executable"]
            && tool["path"] == cache["supervisor"]["executable"]
            && tree["process"]["executable"] == request["executable"]["path"],
        "原控制器、映像、监督器构建或服务请求与事故登记不同",
    )?;
    // 源码审阅仅作旁证，不从构建路径推断现场句柄数或精确提交。
    // 只核对事故退出依据，绝不把失败收据当成成功关闭或实时 Job 计数。
    Ok(
        json!({"actor":descriptor,"tool":tool,"controller":actor["controller"],
        "reviewed_source":"6b96129737a4ac5520ff71d3be05794e92ad77d2","exact_build_source":null,"job_empty_receipt":null,
        "reviewed_processkit_sha256":"1549b59abbe4fc78aa39860e36c81da89262c1278679b8f7299ef4ad7668c004",
        "reviewed_policy":"exclusive-unnamed-non-inheritable-kill-on-close-no-breakaway"}),
    )
}

fn verify_failure<'a>(
    tree: &Value,
    failure: &'a Value,
    actor: &Value,
    diagnostic: &Value,
) -> Result<&'a [Value]> {
    let members = json_io::array(&failure["members"], "原 RustFS 事故成员")?;
    check(
        applies(tree, failure)
            && tree["group_id"] == tree["supervisor"]["pid"]
            && failure
                == &json!({"format_version":1,"operation_id":tree["operation_id"],
            "directory":tree["runtime_directory"],"role":"rustfs","scope_id":tree["scope_id"],
            "supervisor":tree["supervisor"],"monitor":tree["monitor"],
            "status":"failed","error_type":"MemberCleanupFailed","members":members})
            && actor
                == &json!({"operation_id":tree["operation_id"],"stage":"supervision",
            "outcome":"unknown","error_type":"SupervisionFailed"})
            && diagnostic
                == &json!({"format_version":1,"operation_id":tree["operation_id"],
            "observation":{"category":"rejected","reason":"Job 成员句柄创建身份或归属变化"},
            "cleanup":{"category":"unknown"}}),
        "RustFS 监督或成员失败证据不属于该次原始事故",
    )?;
    Ok(members)
}

fn validate_members(tree: &Value, members: &[Value], boot: &Value) -> Result<()> {
    let start = text(&tree["supervisor"], "started")?.parse::<u64>()?;
    let end = boot["observed_ticks"]
        .as_u64()
        .ok_or("事故启动时间证据缺失")?;
    check(
        members.contains(&tree["process"])
            && members.contains(&tree["supervisor"])
            && text(&tree["monitor"], "started")?.parse::<u64>()? < start
            && text(&tree["process"], "started")?.parse::<u64>()? > start,
        "事故缺少原进程成员或启动次序冲突",
    )?;
    let mut pids = BTreeSet::new();
    for member in members {
        common::validate_process_identity(member)?;
        let pid = u32::try_from(member["pid"].as_u64().ok_or("原 Job 成员缺少 PID")?)?;
        let born = text(member, "started")?.parse::<u64>()?;
        check(
            member["pid"] != tree["monitor"]["pid"]
                && pids.insert(pid)
                && (start..=end).contains(&born)
                && (member["pid"] == tree["supervisor"]["pid"] || born > start),
            "原 Job 成员重复、超出同次启动窗口或混入外部监督器",
        )?;
    }
    Ok(())
}

fn verify_cache(cache: &Value, incident: &Value, exit: &Value) -> Result<()> {
    let closed = &incident["windows_closed"];
    check(
        incident["kind"] == "windows-redis-accepted-failure"
            && closed["state"] == "stopped"
            && closed["supervisor"] == cache["supervisor"]
            && closed["process"] == cache["process"]
            && closed["failure"] == incident["bindings"]["redis_failed.json"]
            && closed["failure"].is_object()
            && closed["exit"] == incident["bindings"]["redis_exited.json"]
            && closed["exit"].is_object()
            && exit["returncode"] == 1
            && exit["job_empty"] == true
            && exit["process"] == cache["process_receipt"],
        "原 Redis 退出、失败、Job 或进程双收据不一致",
    )
}

fn verify_retired(
    original: &Snapshot,
    mut retired: impl FnMut(&Value) -> Result<()>,
) -> Result<()> {
    retired(&original.tree["monitor"])?;
    for member in json_io::array(&original.evidence["member_identities"], "事故受管成员")? {
        retired(member)?;
    }
    retired(&original.cache["supervisor"])?;
    retired(&original.cache["process"])
}

/// 脱敏错误只携带原记录中的 PID 和内核错误，不转发路径、命令行或任意文本。
#[derive(Debug)]
pub(in crate::recovery) struct RetiredHandleError {
    pid: u32,
    error: co::ERROR,
}

impl std::fmt::Display for RetiredHandleError {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            output,
            "核对事故原进程 {} 的 Windows 句柄失败：{}",
            self.pid, self.error
        )
    }
}
impl std::error::Error for RetiredHandleError {}

/// 仅用于已绑定原件的两组双服务事故。新身份只证明旧 PID 已释放，不操作新进程。
pub(in crate::recovery) fn require_retired(member: &Value) -> Result<()> {
    use co::WAIT;
    common::validate_process_identity(member)?;
    let pid = u32::try_from(member["pid"].as_u64().ok_or("事故成员缺少 PID")?)?;
    let started = text(member, "started")?.parse::<u64>()?;
    let handle = match HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    ) {
        Ok(process) => process,
        Err(co::ERROR::INVALID_PARAMETER) => return Ok(()),
        Err(error) => {
            return Err(Box::new(RetiredHandleError { pid, error }));
        }
    };
    let status = handle.WaitForSingleObject(Some(0))?;
    let (created, exit) = identity::windows_lifetime(&handle, pid)?;
    check(
        retired_by_handle(
            started,
            created,
            exit,
            status == WAIT::OBJECT_0,
            status == WAIT::TIMEOUT,
        ),
        "原事故成员未退出、创建刻度未晚于旧成员或进程句柄结果未知",
    )?;
    // 仅限这两次事故。更晚创建且已退出的内核对象可能已无法转换为盘符路径。
    // 直接双读同一进程句柄的完整 NT 映像，不在查询失败时切换身份来源。
    if created > started && status == WAIT::OBJECT_0 {
        let image = || {
            handle
                .QueryFullProcessImageName(co::PROCESS_NAME::NATIVE)
                .map_err(|error| format!("历史成员 {pid} 的后继原生映像读取失败：{error}"))
        };
        let first = image()?;
        let second = image()?;
        return check(
            same_native_image(&first, &second)
                && handle.WaitForSingleObject(Some(0))? == WAIT::OBJECT_0
                && identity::windows_lifetime(&handle, pid)? == (created, exit),
            "已退出后继的完整原生映像、创建或退出时间在同一句柄内不一致",
        );
    }
    let snapshot = identity::windows_snapshot(&handle, pid)?;
    common::validate_process_identity(&snapshot)?;
    if created == started {
        check(snapshot == *member, "原事故同代成员的映像与登记不符")?;
    }
    check(
        handle.WaitForSingleObject(Some(0))? == status
            && identity::windows_lifetime(&handle, pid)? == (created, exit)
            && identity::windows_snapshot(&handle, pid)? == snapshot,
        "原事故成员在同一进程句柄核验期间变化",
    )
}

fn same_native_image(first: &str, second: &str) -> bool {
    let Some((volume, relative)) = first
        .strip_prefix(r"\Device\HarddiskVolume")
        .and_then(|rest| rest.split_once('\\'))
    else {
        return false;
    };
    first == second
        && !first.chars().any(char::is_control)
        && !first.contains(['/', ':', '\u{fffd}'])
        && volume
            .parse::<u32>()
            .is_ok_and(|n| n > 0 && n.to_string() == volume)
        && relative
            .split('\\')
            .all(|part| !matches!(part, "" | "." | ".."))
}

fn retired_by_handle(started: u64, created: u64, exit: u64, signaled: bool, running: bool) -> bool {
    started > 0
        && ((signaled && created >= started && exit >= created)
            || (!signaled && running && created > started && exit == 0))
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/fixture_control/services/lifecycle/incident/p16_job.rs"]
mod tests;
