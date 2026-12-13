//! 仅观察监督已就绪但候选尚未登记的 API 准备故障，绝不签发产品关闭证明。
#[cfg(windows)]
use super::super::{Operation, Role, operation, tree};
#[cfg(windows)]
use super::{BOOT_DRIFT_TICKS, interrupted_start::check_members, same_boot};
use super::{Path, Result, Value};
#[cfg(any(windows, test))]
use super::{interrupted_start::git_member, json, started};
#[cfg(windows)]
use crate::recovery::{
    clone::native::{resources::common, target_verify::authority::require_closed},
    monitoring::execution::ProtectedInputs,
};

#[cfg(not(windows))]
pub(crate) fn observe_failed_api_preparation(
    _: &Path,
    _: &Path,
    _: &str,
    _: &str,
) -> Result<Value> {
    Err("API 准备阶段故障观察仅支持 Windows".into())
}

#[cfg(any(windows, test))]
const FILES: [&str; 3] = ["owner.json", "preparation-failed.json", "request.json"];

#[cfg(any(windows, test))]
fn layout(directory: &Path, id: &str) -> Result<()> {
    let mut names = std::fs::read_dir(directory.join("api-control.lock"))?
        .map(|e| e.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    if names.iter().map(|n| n.to_str()).ne(FILES.map(Some)) {
        return Err("准备失败锁须且仅有 owner、request 与 preparation-failed".into());
    }
    let mut archive = false;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("准备失败目录含非文本名称")?;
        if let Some(previous) = name.strip_prefix("interrupted-start-") {
            // 外层持有并核验原代次的归档清单和全部文件。
            if archive
                || previous == id
                || previous.len() != 32
                || !previous.bytes().all(|b| b.is_ascii_hexdigit())
                || !entry.file_type()?.is_dir()
            {
                return Err("前次中断启动归档不唯一或代次无效".into());
            }
            archive = true;
        } else if !matches!(
            name,
            "artifacts"
                | "api-control.guard"
                | "api-control.lock"
                | "backend-build.json"
                | "binaries.json"
                | "build-evidence.json"
                | "runtime-evidence.json"
                | "runtime.json"
                | "source-pair.json"
        ) && name != format!("api-members-{id}-ready.json")
            && name != format!("api-members-{id}-stopped.json")
        {
            return Err("出现候选启动、产品或其他控制历史，保留准备失败现场".into());
        }
    }
    if !archive {
        return Err("缺少前次中断启动归档".into());
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn validated_members<'a>(
    owner: &Value,
    scope: &Value,
    preparation: &Value,
    ready: &Value,
    failure: &'a Value,
) -> Result<&'a [Value]> {
    let controller = &owner["identity"];
    let monitor = &preparation["monitor"];
    let supervisor = &ready["supervisor"];
    let mut expected = json!({"format_version":1,"operation_id":owner["operation_id"],"directory":owner["runtime_directory"],
        "role":"api","scope_id":scope,"supervisor":supervisor,"monitor":monitor});
    if preparation["detail"]["stage"] != "member_observation"
        || *ready != expected
        || monitor["executable"] != supervisor["executable"]
        || controller["pid"] == monitor["pid"]
        || controller["pid"] == supervisor["pid"]
        || monitor["pid"] == supervisor["pid"]
        || started(controller)? >= started(monitor)?
        || started(monitor)? >= started(supervisor)?
    {
        return Err("准备失败、监督就绪与原控制身份不一致".into());
    }
    expected["status"] = json!("failed");
    expected["error_type"] = json!("MemberCleanupFailed");
    expected["members"] = failure["members"].clone();
    let members = failure["members"]
        .as_array()
        .ok_or("准备失败缺少监督成员")?;
    if *failure != expected || !members.contains(supervisor) {
        return Err("成员清理失败不属于本次准备或缺少监督器".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    let born = started(supervisor)?;
    for member in members {
        let when = started(member)?;
        if !seen.insert((member["pid"].as_u64(), when))
            || (member != supervisor && (when <= born || !git_member(member, controller, ready)))
        {
            return Err("准备失败成员含产品、重复身份或非受理的子进程".into());
        }
    }
    Ok(members)
}

#[cfg(windows)]
pub(crate) fn observe_failed_api_preparation(
    backend: &Path,
    directory: &Path,
    api_url: &str,
    worker_url: &str,
) -> Result<Value> {
    let directory = operation::canonical(directory)?;
    let backend = operation::canonical(backend)?;
    let op = Operation::read(Role::Api, &directory, &operation::source(&directory)?)?;
    let id = op.id()?;
    layout(&directory, id)?;
    let ready = tree::path(&directory, Role::Api, id, "ready");
    let failure = tree::path(&directory, Role::Api, id, "stopped");
    let protected = ProtectedInputs::open(
        FILES
            .map(|name| op.path.join(name))
            .into_iter()
            .chain([ready.clone(), failure.clone()]),
    )?;
    let inspect = || -> Result<Value> {
        let api = api_url.strip_suffix("/readyz").unwrap_or(api_url);
        let worker = worker_url
            .strip_suffix("/readyz")
            .ok_or("Worker 就绪地址无效")?;
        if op.request["operation"] != "start"
            || op.request["api_ready_url"] != format!("{api}/readyz")
            || operation::read(&directory.join("runtime.json"))?["worker_ready_url"] != worker_url
            || common::endpoint(api)?.0 == common::endpoint(worker)?.0
        {
            return Err("原 API 启动或就绪地址不匹配".into());
        }
        op.load_request(&backend)?.validate()?;
        let preparation = operation::read(&op.path.join("preparation-failed.json"))?;
        super::super::super::preparation::validate_record(
            &preparation,
            &directory,
            &op.owner,
            &op.request,
        )?;
        let registration = operation::read(&ready)?;
        let stopped = operation::read(&failure)?;
        let members = validated_members(
            &op.owner,
            &op.request["scope_id"],
            &preparation,
            &registration,
            &stopped,
        )?;
        let reused = rounds(&op, &registration, members, api, worker_url)?;
        let mut receipts = serde_json::Map::new();
        for name in FILES {
            receipts.insert(name.to_owned(), common::binding(&op.path.join(name))?);
        }
        layout(&directory, id)?;
        op.check_source()?;
        Ok(json!({
            "kind":"windows-api-preparation-incident","operation_id":id,"scope_id":op.request["scope_id"],
            "lock_receipts":receipts,"ready":common::binding(&ready)?,"failure":common::binding(&failure)?,
            "identities":{"controller":op.owner["identity"],"monitor":registration["monitor"],"supervisor":registration["supervisor"],"members":members},
            "normal_job_exit_proof":null,"reused_git_pids":reused
        }))
    };
    protected.finish(inspect())
}

#[cfg(windows)]
fn rounds(
    op: &Operation,
    ready: &Value,
    members: &[Value],
    api: &str,
    worker: &str,
) -> Result<Vec<Value>> {
    let before = same_boot(members, &ready["monitor"])?;
    let check = || -> Result<Vec<Value>> {
        layout(op.directory(), op.id()?)?;
        op.check_source()?;
        let reused = check_members(op, ready, members, before)?;
        require_closed(api)?;
        require_closed(worker)?;
        Ok(reused)
    };
    let first = check()?;
    if check()? != first
        || before.abs_diff(same_boot(members, &ready["monitor"])?) > BOOT_DRIFT_TICKS
    {
        return Err("准备事故窗口内出现启动刻度或 Git 复用身份变化".into());
    }
    Ok(first)
}

#[cfg(test)]
#[test]
fn failed_api_preparation_refuses_later_phases_and_unrelated_members() {
    let exe = std::env::current_exe().unwrap();
    let identity = |pid: u32| json!({"pid":pid,"executable":exe,"started":pid.to_string()});
    let owner =
        json!({"operation_id":"start","runtime_directory":exe.parent(),"identity":identity(10)});
    let preparation = json!({"monitor":identity(11),"detail":{"stage":"member_observation"}});
    let ready = json!({"format_version":1,"operation_id":"start","directory":exe.parent(),"role":"api","scope_id":"test","monitor":identity(11),"supervisor":identity(12)});
    let mut failed = ready.clone();
    failed["status"] = json!("failed");
    failed["error_type"] = json!("MemberCleanupFailed");
    let mut git = identity(13);
    git["executable"] = json!(exe.with_file_name("git.exe"));
    failed["members"] = json!([identity(12), git]);
    let valid = |p: &Value, r: &Value, f: &Value| {
        validated_members(&owner, &json!("test"), p, r, f).is_ok()
    };
    assert!(valid(&preparation, &ready, &failed));
    let mut other = preparation.clone();
    other["detail"]["stage"] = json!("candidate_publication");
    assert!(!valid(&other, &ready, &failed));
    let mut wrong = ready.clone();
    wrong["operation_id"] = json!("other");
    assert!(!valid(&preparation, &wrong, &failed));
    for invalid in [
        json!([git]),
        json!([identity(12), identity(13)]),
        json!([identity(12), git, git]),
    ] {
        let mut changed = failed.clone();
        changed["members"] = invalid;
        assert!(!valid(&preparation, &ready, &changed));
    }
    failed["status"] = json!("stopped");
    assert!(!valid(&preparation, &ready, &failed));
}

#[cfg(test)]
#[test]
fn failed_api_preparation_rejects_candidate_result_product_and_worker() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let lock = root.path().join("api-control.lock");
    fs::create_dir(&lock).unwrap();
    for name in FILES {
        fs::write(lock.join(name), b"{}").unwrap();
    }
    let check = || layout(root.path(), &"b".repeat(32));
    assert!(check().is_err());
    fs::create_dir(
        root.path()
            .join(format!("interrupted-start-{}", "a".repeat(32))),
    )
    .unwrap();
    check().unwrap();
    for name in [
        "api-control.lock/candidate.json",
        "api-control.lock/result.json",
        "api-control.lock/supervisor.json",
        "api-control.lock/progress.json",
        "api.json",
        "api-tree.json",
        "api-start.log",
        "worker.json",
        "worker-control.guard",
    ] {
        let path = root.path().join(name);
        fs::write(&path, b"{}").unwrap();
        assert!(check().is_err(), "{name}");
        fs::remove_file(path).unwrap();
    }
}
