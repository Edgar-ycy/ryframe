//! 第 93 次原 API/Worker 启停证明，只读核对原操作和退出身份。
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

const LABEL: &str = "第 93 次原双角色证据";
const NAMES: [&str; 2] = ["api", "worker"];
const FINISHED_NS: u64 = 1_795_816_657_418_210_000;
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
const RUNTIME: [(&str, &str); 2] = [
    (
        "binaries.json",
        "17941e549b33ae09e28ed5061b535a4d8980077ac8c130b64b23f5f5fdbf01ae",
    ),
    (
        "runtime.json",
        "184f0a9bf14f534f7041d5c6f77d160e3b680b6e2b493c8e9e073521c40d043c",
    ),
];

struct FrozenRole {
    name: &'static str,
    operation: &'static str,
    files: [&'static str; FILES.len()],
    archive: [&'static str; ARCHIVE.len()],
}

const ROLES: [FrozenRole; 2] = [
    FrozenRole {
        name: "api",
        operation: "16be4c12107444d9a9fecdc468c4cc2c",
        files: [
            "55bc077880a945e2bbdea32b70a034f9a80f35472184a97a033176a2c389c7d8",
            "27ad17072e931cfd7c5a3c4e69c8e9cc70041fc6844275647c088f3411caf26c",
            "e9628bfd904d26a6244f57a08e57f360016fe04a762534341af1ed4382b8cdd0",
            "09210bfea0258ba4917e9008efc28ea152713eca6bad8bf4f3c88015aa5a49ea",
            "152bdad0551b3faad6995e98a2a28cdd0de6ee973b5ea94ddf444e1a6a89afae",
            "b4601f0b0c22bc4a3563e04b44105a994118e57d965d1cb6a7781fb2489799f3",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "afec86226930594b07bc96d567bb93b6c9b8ac322058eb280f9a81eb6be40b93",
        ],
        archive: [
            "b60859855ca00cb7c1cdbe02325d7a92537d83e6fb7bdc43b6e0560afe5ba533",
            "aa80e45d731a8982d79e9811e9a9d0c22931fdb87923b450e3c3499dc09da8d4",
            "ff6c1672dfb1174e4da2eb8f6038646f2bb3bc86c7403476add97d0d927479f9",
            "090d3548b413b2c1a620a775d3f303928c270376681d45df225b3a97f98e594d",
            "58feb0d3d8e3b087aede3b0607bb27ea4f7acca460c2ea7427110487b0a79610",
            "e2fa4577892d2f76f53bd380d61d5a91bca5d8846c6a3847184ffd63b77c4fd4",
        ],
    },
    FrozenRole {
        name: "worker",
        operation: "b783b8dfef6d4f0b86509873725c5eb6",
        files: [
            "222b25bdcd69fcf32f09af8f0c02499d666351567d6163940e629dd972b58042",
            "d787179713f8678453c1cc56336ed39b4ac3eae1719c8287fee210b55be917aa",
            "4fff1784fae43df23bc329bc04eec493a6a61b6d4350912ab0d6e59385dd2bc9",
            "cb4c09ee79dba9ddd687fe6a0237233c0f8a6a4235d06962935d69c79d531490",
            "37f448423f0c3572943b36a0e7e00031b3151d8444a756854d35d9087f5c0f5a",
            "4a09ea81f36b3790239b6648d8a9495414f639b722eaadf9495aea1c36d54ca8",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "e150203d75b8be192797fef7f00369cdf7321407bd6b7d233c8b0f7626a3a943",
        ],
        archive: [
            "94ad49324aafffb05078e027bbf5071d85e6b2ee73f2900711c5ed48bb73bbb9",
            "3d1e5d7fce21a6868067a838a33ac8258c431a3667e3a53377cfd01f5feb0612",
            "8a3c192b51fc5829186d58a6e308f3d33a3672e5c0f3bf133aa761cbe0d5ee71",
            "357545217a7136a4c87719140f44ce0ed1e974c9e6f13d1824601b7dfc0ff752",
            "9b483c25b30eb0370703ba74b63abf095d347128fb31a53e25579d8f100612e6",
            "4e18c48be474873539365a3c7b8069c05aaf4670b4ca0610ac4d0081bba21c1d",
        ],
    },
];

impl FrozenRole {
    fn filenames(&self) -> [String; FILES.len()] {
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
    operations: &Value,
    scope: &Value,
    controller_owner: &Value,
) -> Result<Value> {
    require_runtime(backend, runtime)?;
    document::exact(operations, &NAMES, "第 93 次原角色操作")?;
    let controller = common::validate_process_identity(&controller_owner["identity"])?;
    let mut proofs = Map::new();
    let mut timing = Vec::new();
    let mut pids = BTreeSet::new();
    for role in &ROLES {
        if operations[role.name] != role.operation {
            return Err("第 93 次原角色操作与固定意图不同".into());
        }
        let proof = role.bindings(backend, runtime)?;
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
        return Err("第 93 次缺少双角色时序".into());
    };
    timeline(*api_started, *worker_started, *worker_stopped, *api_stopped)?;
    let proof = Value::Object(proofs);
    recheck(backend, runtime, &proof)?;
    Ok(proof)
}

pub(super) fn require_stopped(backend: &Path, proof: &Value) -> Result<()> {
    document::exact(proof, &NAMES, LABEL)?;
    let tree_path = Path::new(document::text(&proof["api"]["tree"]["path"], LABEL)?);
    let runtime = tree_path.parent().ok_or("第 93 次原 API 树缺少运行目录")?;
    require_runtime(backend, runtime)?;
    recheck(backend, runtime, proof)?;
    let mut pids = BTreeSet::new();
    for role in &ROLES {
        let row = &proof[role.name];
        let tree = common::read_bound(backend, &row["tree"], LABEL)?;
        let stopped = common::read_bound(backend, &row["members"], LABEL)?;
        for identity in closed_members(&tree, &stopped, &mut pids)? {
            common::require_recorded_stopped(identity)?;
        }
    }
    recheck(backend, runtime, proof)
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
        return Err("第 93 次原树、作用域与产品身份不同".into());
    }
    let completed = startup(backend, &row["archive"], &tree, controller)?;
    let control = common::read_bound(backend, &row["control"], LABEL)?;
    let product = common::read_bound(backend, &row["product_result"], LABEL)?;
    let stopped = common::read_bound(backend, &row["members"], LABEL)?;
    let requested = stop_time(&tree, &control, &product)?;
    closed_members(&tree, &stopped, pids)?;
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
        return Err("第 93 次原角色启动归档不是同一控制器及产品身份的成功结果".into());
    }
    result["completed_at_ns"]
        .as_u64()
        .filter(|n| {
            request["requested_at_ns"]
                .as_u64()
                .is_some_and(|requested| requested < *n)
        })
        .ok_or_else(|| "第 93 次原角色启动时间无效".into())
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
        return Err("第 93 次原停止控制与产品退出不属于同一正常停止".into());
    }
    control["requested_at_ns"]
        .as_u64()
        .ok_or_else(|| "第 93 次原停止时间无效".into())
}

fn closed_members<'a>(
    tree: &'a Value,
    stopped: &'a Value,
    pids: &mut BTreeSet<u64>,
) -> Result<Vec<&'a Value>> {
    readonly::check_restore_completion(tree, stopped)?;
    let members = document::array(&stopped["members"], LABEL)?;
    let monitor = &tree["monitor"];
    if members.len() != 4 || !members.contains(&tree["process"]) {
        return Err("第 93 次原成员停止证明不含完整产品树".into());
    }
    let identities = members
        .iter()
        .chain(std::iter::once(monitor))
        .collect::<Vec<_>>();
    for identity in &identities {
        let identity = common::validate_process_identity(identity)?;
        if !pids.insert(identity["pid"].as_u64().ok_or("原角色 PID 无效")?) {
            return Err("第 93 次原成员停止证明包含重复 PID 或混入监控器".into());
        }
    }
    Ok(identities)
}

fn timeline(
    api_started: u64,
    worker_started: u64,
    worker_stopped: u64,
    api_stopped: u64,
) -> Result<()> {
    if api_started == 0
        || !(api_started < worker_started
            && worker_started < worker_stopped
            && worker_stopped < api_stopped
            && api_stopped < FINISHED_NS)
    {
        return Err("第 93 次原启停时间与失败终态顺序不同".into());
    }
    Ok(())
}

fn require_runtime(backend: &Path, runtime: &Path) -> Result<()> {
    common::local_directory(backend, runtime, LABEL)?;
    if !runtime.ends_with(Path::new("g0093").join("runtime")) {
        return Err("仅接受第 93 次原角色运行目录".into());
    }
    let mut names = RUNTIME.map(|(name, _)| name.to_owned()).to_vec();
    for role in &ROLES {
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
        return Err("第 93 次原角色运行目录或启动归档内容变化".into());
    }
    Ok(())
}

fn frozen_file(backend: &Path, path: &Path, sha: &str) -> Result<Value> {
    common::common_file(backend, path, LABEL)?;
    let metadata = fs::symlink_metadata(path)?;
    if common::link_count_for(path, &metadata)? != 1 {
        return Err("第 93 次原角色证据存在额外硬链接".into());
    }
    let binding = common::binding(path)?;
    if binding["sha256"] != sha {
        return Err("第 93 次原角色证据路径或摘要变化".into());
    }
    Ok(binding)
}

fn recheck(backend: &Path, runtime: &Path, proof: &Value) -> Result<()> {
    require_runtime(backend, runtime)?;
    for (name, sha) in RUNTIME {
        frozen_file(backend, &runtime.join(name), sha)?;
    }
    for role in &ROLES {
        if role.bindings(backend, runtime)? != proof[role.name] {
            return Err("第 93 次原双角色证据在核验期间变化".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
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
        assert!(timeline(1, 2, 3, 4).is_ok());
        assert!(timeline(1, 3, 2, 4).is_err());
        assert!(timeline(1, 2, 3, FINISHED_NS).is_err());
        product["process"] = identity(16);
        assert!(stop_time(&tree, &control, &product).is_err());
        product["process"] = identity(12);
        control["mode"] = json!("crash");
        assert!(stop_time(&tree, &control, &product).is_err());
        assert_eq!(
            closed_members(&tree, &stopped, &mut BTreeSet::new())
                .unwrap()
                .len(),
            5
        );
        assert!(closed_members(&tree, &stopped, &mut BTreeSet::from([15])).is_err());
        for suspect in [identity(13), identity(15), json!(null)] {
            stopped["members"][3] = suspect;
            assert!(closed_members(&tree, &stopped, &mut BTreeSet::new()).is_err());
        }
        stopped["members"][3] = identity(14);
        stopped["members"][1] = identity(16);
        assert!(closed_members(&tree, &stopped, &mut BTreeSet::new()).is_err());
    }
}
