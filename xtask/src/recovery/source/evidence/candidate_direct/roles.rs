//! 只读核对原角色进程树证据，当前进程与监听由正式控制器核验。
use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::resources::common,
        fixture_runtime::Runtime,
        full_stack::worker::{controller, role::Role},
        inputs::document::{self, Document},
    },
};

pub(super) struct Registered {
    receipt: Document,
    tree: Document,
    archived: Value,
}

impl Registered {
    pub(super) fn identity(&self) -> &Value {
        &self.receipt.value["identity"]
    }

    pub(super) fn check_current(&self) -> Result<()> {
        self.receipt.assert_unchanged()?;
        self.tree.assert_unchanged()
    }

    pub(super) fn check(&self, execution: &std::path::Path) -> Result<()> {
        self.check_current()?;
        let receipts = document::array(&self.archived["native_start_receipts"], "原角色启动归档")?;
        for file in receipts
            .iter()
            .chain(std::iter::once(&self.archived["members_ready"]))
        {
            common::bound_file(execution, file, "原角色启动归档绑定")?;
        }
        Ok(())
    }

    pub(super) fn summary(&self) -> Value {
        json!({"process":document::binding(&self.receipt),"tree":document::binding(&self.tree),
            "native_start":self.archived})
    }
}

pub(super) fn load(
    runtime: &Runtime,
    producer: &Value,
    reviewed: &Value,
) -> Result<[Registered; 2]> {
    let base = document::text(&reviewed["api_url"], "原 seed API 地址")?;
    let worker_ready = document::text(&reviewed["worker_ready_url"], "原 seed Worker 地址")?;
    let api = read(runtime, Role::Api, &format!("{base}/readyz"))?;
    let worker = read(runtime, Role::Worker, worker_ready)?;
    let started = created(producer)?;
    let mut pids = BTreeSet::from([pid(producer)?]);
    for role in [&api, &worker] {
        for member in ["process", "supervisor", "monitor"] {
            let identity = &role.tree.value[member];
            if !pids.insert(pid(identity)?) || created(identity)? > started {
                return Err("已登记角色身份冲突或晚于原数据生产者".into());
            }
        }
    }
    Ok([api, worker])
}

fn read(runtime: &Runtime, role: Role, ready: &str) -> Result<Registered> {
    let name = role.name();
    let receipt = document::read(
        &runtime.output.join(format!("{name}.json")),
        &runtime.execution,
        "原角色进程",
    )?;
    let tree = document::read(
        &runtime.output.join(format!("{name}-tree.json")),
        &runtime.execution,
        "原角色进程树",
    )?;
    let scope = &runtime.receipt["scope_id"];
    let file = &runtime.receipt["artifacts"][name]["path"];
    document::exact(
        &receipt.value,
        &["format_version", "role", "scope_id", "identity"],
        "原角色进程",
    )?;
    if receipt.value["format_version"] != 1
        || receipt.value["role"] != name
        || receipt.value["scope_id"] != *scope
        || receipt.value["identity"]["executable"] != *file
        || tree.value["process"] != receipt.value["identity"]
    {
        return Err("原候选角色与已登记作用域、运行合同或进程树不符".into());
    }
    let archived = controller::registered_start(
        role,
        &runtime.execution,
        &runtime.output,
        &tree.value,
        ready,
    )?;
    Ok(Registered {
        receipt,
        tree,
        archived,
    })
}

fn pid(identity: &Value) -> Result<u32> {
    identity["pid"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 1)
        .ok_or_else(|| "原候选进程 PID 无效".into())
}

fn created(identity: &Value) -> Result<u64> {
    let text = document::text(&identity["started"], "候选角色 Windows FILETIME")?;
    let stamp = text.parse::<u64>()?;
    if stamp == 0 || stamp.to_string() != text {
        return Err("候选角色 Windows FILETIME 无效".into());
    }
    Ok(stamp)
}
