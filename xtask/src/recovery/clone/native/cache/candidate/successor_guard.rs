//! 事故原件仅从原目标计划旁的独立观察读取；持有期间不允许替换。
use super::*;
use crate::recovery::clone::native::target_verify::{
    database::model, guard::Inputs, storage::StorageInputs,
};

pub(super) fn location(plan: &Path, file: &Path, inventory: &Path) -> Result<()> {
    let root = file.parent().ok_or("事故观察目录缺失")?;
    if root.parent() != plan.parent()
        || !root
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.starts_with("cache-observation-"))
        || file != root.join("observation.json")
        || inventory != root.join("inventory/inventory.json")
    {
        return Err(rejected("库存必须来自目标计划旁的同次事故观察"));
    }
    Ok(())
}

pub(super) fn verify(
    backend: &Path,
    reg: &Value,
    binding: &Value,
    target: &Value,
    inventory: &Value,
    captured: &Value,
) -> Result<()> {
    let path = common::bound_file(backend, binding, "事故观察")?;
    location(
        &common::bound_file(backend, &reg["target_plan"], "原计划")?,
        &path,
        &common::bound_file(backend, &inventory["receipt"], "观察库存")?,
    )?;
    let inputs = StorageInputs {
        backend,
        request: target,
        environment: &Default::default(),
        observation_dir: path.parent().ok_or("事故观察路径缺失")?,
    };
    let logical = serde_json::from_value::<std::collections::BTreeMap<String, Value>>(
        captured["observations"].clone(),
    )?;
    if logical.len() != 4
        || serde_json::to_value(model::physical_images(&inputs, &logical, true)?)?
            != inventory["observations"]
    {
        return Err(rejected("事故盘点四库内容与候选初始化不一致"));
    }
    Ok(())
}

impl Proof<'_> {
    pub(super) fn hold(&self, run: &Path, operation: &str) -> Result<Inputs> {
        let read = |d: &Value| common::read_bound(self.backend, d, "事故来源原件");
        let incident = &self.observation["incident"];
        let reg = read(&incident["registration"])?;
        let plan = read(&reg["target_plan"])?;
        let fresh = &plan["fresh_target"];
        let tr = read(&fresh["registration"])?;
        let rel = read(&self.target["candidate_relationship"])?;
        let export = read(&rel["source_export"]["result"])?;
        let intent = read(&export["intent"])?;
        let snapshot = &intent["snapshot"];
        let mut paths = std::collections::BTreeSet::new();
        for d in [
            &self.binding,
            &self.observation["inventory"]["receipt"],
            &incident["registration"],
            &reg["target_plan"],
            &fresh["registration"],
            &fresh["initialized"],
            &fresh["initialized_files"],
            &tr["request"],
            &tr["environment"],
            &tr["storage_run"]["state"],
            &tr["storage_run"]["manifest"],
            &self.target["candidate_relationship"],
            &rel["source_export"]["result"],
            &export["intent"],
            &export["source_request"],
            &export["source_runtime"],
            &export["continuation"]["result"],
            &snapshot["stop"],
            &snapshot["stop_after"],
            &incident["source_loss"]["after"],
            &incident["termination"]["runtime"],
            &self.request["configuration"],
        ] {
            paths.insert(common::bound_file(self.backend, d, "缓存接续固定原件")?);
        }
        for name in [
            "results/0002.json",
            "redis/request.json",
            "redis/launch-request.json",
            "redis/accepted.json",
            "redis/acknowledged.json",
            "redis/authorized.json",
            "redis/process.json",
            "redis/intent.json",
        ] {
            paths.insert(common::common_file(
                self.backend,
                &run.join(name),
                "原缓存收据",
            )?);
        }
        if operation != "start" {
            for name in [
                "start.json",
                "ready.json",
                "redis/request.json",
                "redis/runtime.json",
            ] {
                paths.insert(common::common_file(
                    self.backend,
                    &self.root.join(name),
                    "后继收据",
                )?);
            }
        }
        let held = Inputs::open(paths)?;
        if Self::read(self.backend, run, &self.binding)? != *self {
            return Err(rejected("打开保护句柄期间缓存事故原件漂移"));
        }
        Ok(held)
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/cache/candidate_successor.rs"]
mod tests;
