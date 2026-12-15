//! 从脱敏模板生成或核验十二项运行时工作流，仅替换数据集前缀和系统用户受众。
use std::collections::BTreeSet;

use serde_json::Value;

use crate::{Result, data::performance_identities::state, recovery::clone::native::json};

const TEMPLATE: &str = include_str!("runtime_workloads.json");
const PREFIX: &str = "__DATASET_POST_CODE_PREFIX__";

pub(super) fn render(prefix: &str, audience: &Value) -> Result<Value> {
    // 对齐 dataset_prepare::model::specification 的数据集 ID 约束。
    if !regex::Regex::new(r"^[a-z][a-z0-9_-]{2,31}$")?.is_match(prefix) {
        return Err("运行时岗位前缀必须是原数据集的安全标识".into());
    }
    let mut workloads = json::parse_fragment(TEMPLATE, "运行时工作流模板")?;
    for path in [
        "/api/1/steps/0/query/code",
        "/jobs/0/steps/0/body/filter/code",
        "/tenants/2/steps/0/body/filter/code",
    ] {
        let code = workloads
            .pointer_mut(path)
            .ok_or("运行时工作流缺少岗位筛选条件")?;
        if code.as_str() != Some(PREFIX) {
            return Err("运行时岗位筛选模板不匹配".into());
        }
        *code = Value::from(prefix);
    }
    let users = audience
        .as_array()
        .filter(|users| users.len() == 10)
        .ok_or("运行时消息受众必须是十名用户")?;
    let slots = workloads
        .pointer_mut("/jobs/2/steps/0/body/audiences")
        .and_then(Value::as_array_mut)
        .filter(|slots| slots.len() == users.len())
        .ok_or("运行时消息受众模板不匹配")?;
    let mut ids = BTreeSet::new();
    for (index, (slot, user)) in slots.iter_mut().zip(users).enumerate() {
        json::exact(user, &["kind", "target_id"], "运行时消息受众")?;
        if user["kind"] != "user" || !ids.insert(state::id(&user["target_id"])?) {
            return Err("运行时消息必须绑定不同的用户".into());
        }
        let marker = format!("__VERIFIED_SYSTEM_USER_{}_ID__", index + 1);
        if slot["kind"] != "user" || slot["target_id"] != marker {
            return Err("运行时消息受众槽位不匹配".into());
        }
        *slot = user.clone();
    }
    if regex::Regex::new(r"__[A-Z0-9_]+__")?.is_match(&serde_json::to_string(&workloads)?) {
        return Err("运行时工作流仍有未绑定的模板字段".into());
    }
    Ok(workloads)
}

pub(super) fn verify(workloads: &Value, prefix: &str, audience: &Value) -> Result<()> {
    if workloads != &render(prefix, audience)? {
        return Err("运行时工作流与已绑定的完整模板不符".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/devex/runtime_workloads.rs"]
mod tests;
