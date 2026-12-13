//! 只读检查已到 ready、未发布结果且监督清理失败的 API 启动。
#[cfg(windows)]
use super::super::{Operation, Role, operation};
#[cfg(test)]
use super::later_live;
#[cfg(windows)]
use super::{BOOT_DRIFT_TICKS, observe, require_retired, retired_or_reused, same_boot};
use super::{Path, Result, Value};
#[cfg(any(windows, test))]
use super::{json, started};

#[cfg(not(windows))]
pub(crate) fn observe_interrupted_api_start(_: &Path, _: &Path, _: &str, _: &str) -> Result<Value> {
    Err("中断的 API 启动观察仅支持 Windows".into())
}

#[cfg(any(windows, test))]
const FILES: [&str; 5] = [
    "candidate.json",
    "owner.json",
    "progress.json",
    "request.json",
    "supervisor.json",
];

#[cfg(any(windows, test))]
fn check_names(path: &Path) -> Result<()> {
    let mut names = std::fs::read_dir(path)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    if names.iter().map(|n| n.to_str()).ne(FILES.map(Some)) {
        return Err("中断的 API 启动锁须精确包含五份原收据且没有结果".into());
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn observe_interrupted_api_start(
    backend: &Path,
    directory: &Path,
    api_url: &str,
    worker_url: &str,
) -> Result<Value> {
    use crate::recovery::{
        clone::native::resources::common, monitoring::execution::ProtectedInputs,
    };
    let directory = operation::canonical(directory)?;
    let backend = operation::canonical(backend)?;
    let path = directory.join(Role::Api.lock());
    check_names(&path)?;
    let protected = ProtectedInputs::open(FILES.map(|name| path.join(name)))?;
    protected.finish((|| {
        let op = Operation::read(Role::Api, &directory, &operation::source(&directory)?)?;
        if op.request["operation"] != "start"
            || op.request["api_ready_url"]
                != format!(
                    "{}/readyz",
                    api_url.strip_suffix("/readyz").unwrap_or(api_url)
                )
        {
            return Err("仅受理原 API 启动与原就绪端点".into());
        }
        op.load_request(&backend)?.validate()?;
        let runtime = operation::read(&directory.join("runtime.json"))?;
        let mut result = observe(&directory, &runtime, api_url, worker_url, Some(&op))?;
        let mut receipts = serde_json::Map::new();
        for name in FILES {
            receipts.insert(name.to_owned(), common::binding(&path.join(name))?);
        }
        check_names(&path)?;
        op.check_source()?;
        result["kind"] = json!("windows-api-interrupted-start-incident");
        result["lock_receipts"] = Value::Object(receipts);
        result["identities"]["controller"] = op.owner["identity"].clone();
        Ok(result)
    })())
}

#[cfg(windows)]
pub(super) fn check_lock(op: &Operation, tree: &Value) -> Result<()> {
    let id = op.id()?;
    for entry in std::fs::read_dir(op.directory())? {
        let name = entry?.file_name();
        let name = name.to_str().ok_or("运行目录含非文本名称")?;
        if !matches!(
            name,
            "artifacts"
                | "api-control.guard"
                | "api-control.lock"
                | "api-tree.json"
                | "api.json"
                | "backend-build.json"
                | "binaries.json"
                | "build-evidence.json"
                | "runtime-evidence.json"
                | "runtime.json"
                | "source-pair.json"
        ) && name != format!("api-{id}.log")
            && name != format!("api-members-{id}-ready.json")
            && name != format!("api-members-{id}-stopped.json")
        {
            return Err("中断的启动存在其他控制或运行证据".into());
        }
    }
    check_names(&op.path)?;
    op.check_source()?;
    op.child("candidate.json")?;
    let supervisor = op.child("supervisor.json")?;
    let progress = op.validate("progress", operation::read(&op.path.join("progress.json"))?)?;
    check_ready(&op.owner, tree, &supervisor, &progress)
}

#[cfg(any(windows, test))]
fn check_ready(owner: &Value, tree: &Value, supervisor: &Value, progress: &Value) -> Result<()> {
    let controller = &owner["identity"];
    if tree["operation_id"] != owner["operation_id"]
        || supervisor["identity"] != tree["supervisor"]
        || progress["phase"] != "ready"
        || progress["identity"] != tree["process"]
        || ["supervisor", "monitor", "process"]
            .iter()
            .any(|key| tree[*key]["pid"] == controller["pid"])
        || started(controller)? >= started(&tree["monitor"])?
    {
        return Err("启动控制器、就绪进度与原 API 进程树不同代".into());
    }
    Ok(())
}

#[cfg(any(windows, test))]
pub(super) fn git_member(expected: &Value, controller: &Value, tree: &Value) -> bool {
    expected["pid"] != controller["pid"]
        && ["supervisor", "monitor", "process"]
            .iter()
            .all(|key| tree[*key]["pid"] != expected["pid"])
        && expected["executable"]
            .as_str()
            .and_then(|path| Path::new(path).file_name()?.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("git.exe"))
}

#[cfg(windows)]
pub(super) fn check_members(
    op: &Operation,
    tree: &Value,
    members: &[Value],
    boot: u64,
) -> Result<Vec<Value>> {
    let controller = &op.owner["identity"];
    let mut reused = Vec::new();
    require_retired(controller)?;
    require_retired(&tree["monitor"])?;
    for member in members {
        if git_member(member, controller, tree) {
            if let Some(later) = retired_or_reused(member, true)? {
                reused.push(json!({"original":member,"later_started":later.to_string()}));
            }
        } else {
            require_retired(member)?;
        }
    }
    if boot.abs_diff(same_boot(members, controller)?) > BOOT_DRIFT_TICKS {
        return Err("启动控制器并非同一次 Windows 启动".into());
    }
    Ok(reused)
}

#[cfg(test)]
#[test]
fn interrupted_api_lock_excludes_results_and_partial_sets() {
    let dir = tempfile::tempdir().unwrap();
    for name in FILES {
        assert!(check_names(dir.path()).is_err());
        std::fs::write(dir.path().join(name), b"{}").unwrap();
    }
    check_names(dir.path()).unwrap();
    std::fs::write(dir.path().join("result.json"), b"{}").unwrap();
    assert!(check_names(dir.path()).is_err());
}

#[cfg(test)]
#[test]
fn interrupted_api_requires_ready_and_only_allows_non_role_git_reuse() {
    let exe = std::env::current_exe().unwrap();
    let controller = json!({"executable":exe,"pid":20,"started":"100"});
    let owner = json!({"identity":controller,"operation_id":"original"});
    let tree = json!({"operation_id":"original","process":{"pid":23},"supervisor":{"pid":22},
        "monitor":{"pid":21,"started":"101","executable":exe}});
    let supervisor = json!({"identity":tree["supervisor"]});
    let mut progress = json!({"phase":"ready","identity":tree["process"]});
    check_ready(&owner, &tree, &supervisor, &progress).unwrap();
    progress["phase"] = json!("started");
    assert!(check_ready(&owner, &tree, &supervisor, &progress).is_err());
    progress["phase"] = json!("ready");
    progress["identity"] = tree["supervisor"].clone();
    assert!(check_ready(&owner, &tree, &supervisor, &progress).is_err());
    let mut member = json!({"pid":24,"executable":exe.with_file_name("git.exe")});
    assert!(git_member(&member, &controller, &tree));
    for pid in 20..24 {
        member["pid"] = json!(pid);
        assert!(!git_member(&member, &controller, &tree));
    }
    member["pid"] = json!(24);
    member["executable"] = json!(exe.with_file_name("other-git.exe"));
    assert!(!git_member(&member, &controller, &tree));
    assert!(later_live(101, 102, 0));
    assert!(!later_live(101, 101, 0));
    assert!(!later_live(101, 100, 0));
    assert!(!later_live(101, 102, 103));
}
