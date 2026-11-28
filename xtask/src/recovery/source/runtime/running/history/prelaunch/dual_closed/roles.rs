//! 已登记的原 API/Worker 启停证明，只读核对原操作和退出身份。
use super::{
    BINARIES_SHA,
    registration::{FrozenRole, ROLE_FILES, ROLE_NAMES, Registration},
};
use crate::{
    Result,
    recovery::{
        clone::native::{json as document, resources::common},
        fixture_control::services::lifecycle::readonly,
        source::evidence::running::roles as runtime_roles,
    },
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, fs, path::Path};

const LABEL: &str = "原双角色证据";
const FILES: [&str; 8] = [
    "process",
    "tree",
    "ready",
    "control",
    "product_result",
    "members",
    "guard",
    "log",
];
const ARCHIVE: [&str; 6] = [
    "owner.json",
    "request.json",
    "candidate.json",
    "supervisor.json",
    "progress.json",
    "result.json",
];
impl FrozenRole {
    fn filenames(&self) -> [String; ROLE_FILES] {
        let role = self.name;
        let operation = self.operation;
        [
            format!("{role}.json"),
            format!("{role}-tree.json"),
            format!("{role}-members-{operation}-ready.json"),
            format!("{role}-tree-{operation}-control.json"),
            format!("{role}-tree-{operation}-result.json"),
            format!("{role}-members-{operation}-stopped.json"),
            format!("{role}-control.guard"),
            format!("{role}-{operation}.log"),
        ]
    }

    fn bindings(&self, backend: &Path, runtime: &Path) -> Result<Value> {
        let archive = runtime.join(format!("{}-control-receipts", self.name));
        common::local_directory(backend, &archive, LABEL)?;
        exact_names(&archive, [self.operation])?;
        let archive = archive.join(self.operation);
        common::local_directory(backend, &archive, LABEL)?;
        exact_names(&archive, ARCHIVE)?;
        let mut bound = Map::new();
        for ((key, name), sha) in FILES.into_iter().zip(self.filenames()).zip(self.files) {
            bound.insert(key.into(), frozen_file(backend, &runtime.join(name), sha)?);
        }
        let archived = ARCHIVE
            .into_iter()
            .zip(self.archive)
            .map(|(name, sha)| {
                Ok((
                    name.to_owned(),
                    frozen_file(backend, &archive.join(name), sha)?,
                ))
            })
            .collect::<Result<Map<_, _>>>()?;
        bound.insert("archive".into(), Value::Object(archived));
        bound.insert("operation_id".into(), json!(self.operation));
        Ok(Value::Object(bound))
    }
}

pub(super) fn read(
    backend: &Path,
    runtime: &Path,
    record: &Registration,
    operations: &Value,
    scope: &Value,
    controller_owner: &Value,
) -> Result<Value> {
    require_runtime(backend, runtime, record)?;
    document::exact(operations, &ROLE_NAMES, "原角色操作")?;
    let controller = common::validate_process_identity(&controller_owner["identity"])?;
    let mut proofs = Map::new();
    let mut timing = Vec::new();
    let mut pids = BTreeSet::new();
    for role in record.roles {
        if operations[role.name] != role.operation {
            return Err("原角色操作与固定意图不同".into());
        }
        let proof = role.bindings(backend, runtime)?;
        if record.first_error.is_some() {
            verify_ready(backend, &proof)?;
        }
        timing.push(read_role(
            backend,
            runtime,
            role,
            &proof,
            scope,
            &controller,
            &mut pids,
        )?);
        proofs.insert(role.name.into(), proof);
    }
    runtime_roles::directory(runtime, operations)?;
    let [(api_started, api_stopped), (worker_started, worker_stopped)] = timing.as_slice() else {
        return Err("缺少双角色时序".into());
    };
    let terminal = record.terminal.as_ref().ok_or("原双角色证据缺少失败终态")?;
    timeline(
        *api_started,
        *worker_started,
        *worker_stopped,
        *api_stopped,
        terminal.finished_ns,
    )?;
    let proof = Value::Object(proofs);
    recheck(backend, runtime, record, &proof)?;
    Ok(proof)
}

pub(super) fn require_stopped(backend: &Path, record: &Registration, proof: &Value) -> Result<()> {
    document::exact(proof, &ROLE_NAMES, LABEL)?;
    let tree_path = Path::new(document::text(&proof["api"]["tree"]["path"], LABEL)?);
    let runtime = tree_path.parent().ok_or("原 API 树缺少运行目录")?;
    recheck(backend, runtime, record, proof)?;
    let mut pids = BTreeSet::new();
    for role in record.roles {
        let row = &proof[role.name];
        let tree = common::read_bound(backend, &row["tree"], LABEL)?;
        let stopped = common::read_bound(backend, &row["members"], LABEL)?;
        for identity in closed_members(&tree, &stopped, role.members, &mut pids)? {
            common::require_recorded_stopped(identity)?;
        }
    }
    recheck(backend, runtime, record, proof)
}

fn verify_ready(backend: &Path, proof: &Value) -> Result<()> {
    let tree = common::read_bound(backend, &proof["tree"], LABEL)?;
    let ready = common::read_bound(backend, &proof["ready"], LABEL)?;
    let expected = json!({
        "format_version":1,"directory":tree["runtime_directory"],"role":tree["role"],
        "scope_id":tree["scope_id"],"operation_id":tree["operation_id"],
        "supervisor":tree["supervisor"],"monitor":tree["monitor"]
    });
    if ready != expected {
        return Err("原角色就绪回执未绑定同一操作、范围及监督身份".into());
    }
    Ok(())
}

fn read_role(
    backend: &Path,
    runtime: &Path,
    role: &FrozenRole,
    row: &Value,
    scope: &Value,
    controller: &Value,
    pids: &mut BTreeSet<u64>,
) -> Result<(u64, u64)> {
    let tree = common::read_bound(backend, &row["tree"], LABEL)?;
    let process = common::read_bound(backend, &row["process"], LABEL)?;
    let parsed_tree = runtime_roles::tree(runtime, role.name, scope)?;
    let parsed_process = runtime_roles::process(runtime, role.name, scope)?;
    if tree != parsed_tree
        || process["identity"] != parsed_process
        || tree["process"] != parsed_process
        || tree["operation_id"] != role.operation
    {
        return Err("原树、作用域与产品身份不同".into());
    }
    let completed = startup(backend, &row["archive"], &tree, controller)?;
    let control = common::read_bound(backend, &row["control"], LABEL)?;
    let product = common::read_bound(backend, &row["product_result"], LABEL)?;
    let stopped = common::read_bound(backend, &row["members"], LABEL)?;
    let requested = stop_time(&tree, &control, &product)?;
    closed_members(&tree, &stopped, role.members, pids)?;
    Ok((completed, requested))
}

fn startup(backend: &Path, archive: &Value, tree: &Value, controller: &Value) -> Result<u64> {
    let owner = common::read_bound(backend, &archive["owner.json"], LABEL)?;
    let request = common::read_bound(backend, &archive["request.json"], LABEL)?;
    let result = common::read_bound(backend, &archive["result.json"], LABEL)?;
    if owner["identity"] != *controller
        || request["controller_identity"] != *controller
        || result["controller_identity"] != *controller
        || result["operation"] != "start"
        || result["operation_id"] != tree["operation_id"]
        || result["state"] != "running"
        || result["outcome"] != "succeeded"
        || result["identity"] != tree["process"]
        || result["scope_id"] != tree["scope_id"]
        || result["runtime_directory"] != tree["runtime_directory"]
        || result["reconciled"] != false
        || !result["error"].is_null()
        || !result["error_type"].is_null()
    {
        return Err("原角色启动归档不是同一控制器及产品身份的成功结果".into());
    }
    result["completed_at_ns"]
        .as_u64()
        .filter(|n| {
            request["requested_at_ns"]
                .as_u64()
                .is_some_and(|requested| requested < *n)
        })
        .ok_or_else(|| "原角色启动时间无效".into())
}

fn stop_time(tree: &Value, control: &Value, product: &Value) -> Result<u64> {
    if control["format_version"] != 1
        || control["kind"] != "full-stack-process-tree-control"
        || control["mode"] != "normal"
        || control["operation_id"] != tree["operation_id"]
        || product["format_version"] != 1
        || product["kind"] != "full-stack-process-tree-result"
        || product["operation_id"] != tree["operation_id"]
        || product["process"] != tree["process"]
        || product["termination"] != "forced"
        || product["exit_code"] != 1
    {
        return Err("原停止控制与产品退出不属于同一正常停止".into());
    }
    control["requested_at_ns"]
        .as_u64()
        .ok_or_else(|| "原停止时间无效".into())
}

fn closed_members<'a>(
    tree: &'a Value,
    stopped: &'a Value,
    expected_members: usize,
    pids: &mut BTreeSet<u64>,
) -> Result<Vec<&'a Value>> {
    readonly::check_restore_completion(tree, stopped)?;
    let members = document::array(&stopped["members"], LABEL)?;
    let monitor = &tree["monitor"];
    if members.len() != expected_members || !members.contains(&tree["process"]) {
        return Err("原成员停止证明不含完整产品树".into());
    }
    let identities = members
        .iter()
        .chain(std::iter::once(monitor))
        .collect::<Vec<_>>();
    for identity in &identities {
        let identity = common::validate_process_identity(identity)?;
        if !pids.insert(identity["pid"].as_u64().ok_or("原角色 PID 无效")?) {
            return Err("原成员停止证明包含重复 PID 或混入监控器".into());
        }
    }
    Ok(identities)
}

fn timeline(
    api_started: u64,
    worker_started: u64,
    worker_stopped: u64,
    api_stopped: u64,
    finished_ns: u64,
) -> Result<()> {
    if api_started == 0
        || !(api_started < worker_started
            && worker_started < worker_stopped
            && worker_stopped < api_stopped
            && api_stopped < finished_ns)
    {
        return Err("原启停时间与失败终态顺序不同".into());
    }
    Ok(())
}

fn require_runtime(backend: &Path, runtime: &Path, record: &Registration) -> Result<()> {
    common::local_directory(backend, runtime, LABEL)?;
    if !runtime.ends_with(Path::new(&format!("g{:04}", record.attempt)).join("runtime")) {
        return Err("仅接受原角色运行目录".into());
    }
    let mut names = vec!["binaries.json".to_owned(), "runtime.json".to_owned()];
    for role in record.roles {
        names.extend(role.filenames());
        names.push(format!("{}-control-receipts", role.name));
    }
    exact_names(runtime, names.iter().map(String::as_str))?;
    Ok(())
}

fn exact_names<'a>(directory: &Path, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let expected = names
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<BTreeSet<_>>();
    let entries = crate::recovery::runtime::dataset_authority::reads::entries(directory)?
        .collect::<std::io::Result<Vec<_>>>()?;
    let actual = entries
        .into_iter()
        .map(|entry| entry.file_name())
        .collect::<BTreeSet<_>>();
    if actual != expected {
        return Err("原角色运行目录或启动归档内容变化".into());
    }
    Ok(())
}

fn frozen_file(backend: &Path, path: &Path, sha: &str) -> Result<Value> {
    common::common_file(backend, path, LABEL)?;
    let metadata = fs::symlink_metadata(path)?;
    if common::link_count_for(path, &metadata)? != 1 {
        return Err("原角色证据存在额外硬链接".into());
    }
    let binding = common::binding(path)?;
    if binding["sha256"] != sha {
        return Err("原角色证据路径或摘要变化".into());
    }
    Ok(binding)
}

fn recheck(backend: &Path, runtime: &Path, record: &Registration, proof: &Value) -> Result<()> {
    require_runtime(backend, runtime, record)?;
    for (name, sha) in [
        ("binaries.json", BINARIES_SHA),
        ("runtime.json", record.runtime),
    ] {
        frozen_file(backend, &runtime.join(name), sha)?;
    }
    for role in record.roles {
        if role.bindings(backend, runtime)? != proof[role.name] {
            return Err("原双角色证据在核验期间变化".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::registration::FIRST;
    use super::*;

    fn identity(pid: u64) -> Value {
        let executable = crate::workspace::root_dir().join("fixture.exe");
        json!({"pid":pid,"started":"1","executable":executable})
    }

    #[test]
    fn dual_closed_rejects_non_original_stop_and_membership() {
        let tree = json!({"format_version":2,"kind":"full-stack-process-tree",
            "runtime_directory":crate::workspace::root_dir(),"role":"api",
            "scope_id":"fixture","operation_id":"original", "process":identity(12),
            "supervisor":identity(11),"monitor":identity(15),"group_id":11});
        let mut stopped = json!({"format_version":1,"status":"stopped","error_type":null,
            "directory":tree["runtime_directory"],"role":tree["role"],"scope_id":tree["scope_id"],
            "operation_id":tree["operation_id"],"supervisor":identity(11),"monitor":identity(15),
            "members":[identity(11),identity(12),identity(13),identity(14)]});
        let mut control = json!({"format_version":1,"kind":"full-stack-process-tree-control",
            "operation_id":"original","mode":"normal","requested_at_ns":3});
        let mut product = json!({"format_version":1,"kind":"full-stack-process-tree-result",
            "operation_id":"original","process":identity(12),"termination":"forced","exit_code":1});
        assert_eq!(stop_time(&tree, &control, &product).unwrap(), 3);
        let finished = FIRST.terminal.as_ref().unwrap().finished_ns;
        assert!(timeline(1, 2, 3, 4, finished).is_ok());
        assert!(timeline(1, 3, 2, 4, finished).is_err());
        assert!(timeline(1, 2, 3, finished, finished).is_err());
        product["process"] = identity(16);
        assert!(stop_time(&tree, &control, &product).is_err());
        product["process"] = identity(12);
        control["mode"] = json!("crash");
        assert!(stop_time(&tree, &control, &product).is_err());
        assert_eq!(
            closed_members(&tree, &stopped, 4, &mut BTreeSet::new())
                .unwrap()
                .len(),
            5
        );
        assert!(closed_members(&tree, &stopped, 3, &mut BTreeSet::new()).is_err());
        assert!(closed_members(&tree, &stopped, 4, &mut BTreeSet::from([15])).is_err());
        for suspect in [identity(13), identity(15), json!(null)] {
            stopped["members"][3] = suspect;
            assert!(closed_members(&tree, &stopped, 4, &mut BTreeSet::new()).is_err());
        }
        stopped["members"][3] = identity(14);
        stopped["members"][1] = identity(16);
        assert!(closed_members(&tree, &stopped, 4, &mut BTreeSet::new()).is_err());
        stopped["members"] = json!([identity(11), identity(12), identity(13)]);
        assert!(closed_members(&tree, &stopped, 3, &mut BTreeSet::new()).is_ok());
        assert!(closed_members(&tree, &stopped, 4, &mut BTreeSet::new()).is_err());
    }
}
