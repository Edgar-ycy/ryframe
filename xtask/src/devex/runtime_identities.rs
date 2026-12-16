//! 从完整的身份发布证据构造仅供内存使用的运行时身份池。
use std::path::Path;

use serde_json::{Value, json};

use crate::{
    Result,
    data::performance_identities::{plan, seed_evidence},
    recovery::clone::native::resources::common,
};

pub(super) fn load(backend: &Path, plan: &Value, root: &Path) -> Result<Value> {
    let proof = seed_evidence::verify(backend, plan, root)
        .map_err(|_| "运行时身份计划、私有配置、账本或模板未通过发布核验")?;
    let receipt = common::read_bound(backend, &proof["verified"], "运行时身份收据")
        .map_err(|_| "运行时身份收据与发布绑定不符或无法读取")?;
    let private = plan::load(plan, backend).map_err(|_| "运行时身份私有配置缺失或已变化")?;
    let bindings = bind(
        &receipt["identity_pools"]["bindings"],
        &private["passwords"],
    )?;
    if seed_evidence::verify(backend, plan, root)
        .map_err(|_| "运行时身份读取后无法重新核验发布证据")?
        != proof
    {
        return Err("运行时身份发布证据在读取期间变化".into());
    }
    Ok(json!({
        "contract":receipt["identity_pools"]["contract"],
        "bindings":bindings,
        "message_audience":receipt["message_audience"],
        "homepage_user_slots":receipt["homepage_user_slots"],
        "templates":receipt["templates"],
        "proof":proof
    }))
}

fn bind(source: &Value, passwords: &Value) -> Result<Value> {
    let mut bindings = source.clone();
    for (pool, slot) in [("system", "system"), ("tenants", "tenant")] {
        let password = passwords[slot]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .ok_or("运行时身份池缺少有效私有凭据")?;
        let users = bindings
            .get_mut(pool)
            .and_then(Value::as_array_mut)
            .filter(|items| items.len() == 100)
            .ok_or("运行时身份池必须包含一百个用户")?;
        for user in users {
            let fields = user.as_object_mut().ok_or("运行时身份绑定必须为对象")?;
            if fields
                .remove("credential_slot")
                .as_ref()
                .and_then(Value::as_str)
                != Some(slot)
                || fields.contains_key("password")
            {
                return Err("运行时身份凭据槽与身份池不符".into());
            }
            fields.insert("password".into(), Value::from(password));
        }
    }
    Ok(bindings)
}

/// 身份在测量副本上准备，原数据集仍来自正式备份。两份原件均由协调根登记。
pub(super) fn sources(driver: &Path, source: &Value) -> Result<(Value, Value)> {
    crate::recovery::clone::native::json::exact(
        source,
        &["backend", "plan", "identity_state", "proof", "dataset"],
        "运行时身份来源",
    )
    .map_err(|_| "运行时身份来源字段不完整或包含未知字段")?;
    if !driver.is_absolute() || source["backend"].as_str().map(Path::new) != Some(driver) {
        return Err("运行时身份来源与协调根不符".into());
    }
    let plan = common::read_bound(driver, &source["plan"], "运行时身份计划")
        .map_err(|_| "运行时身份计划缺失或与登记摘要不符")?;
    let dataset = common::read_bound(driver, &source["dataset"], "运行时数据集")
        .map_err(|_| "运行时数据集缺失或与登记摘要不符")?;
    Ok((plan, dataset))
}

pub(super) fn target<'a>(
    driver: &Path,
    bindings: &Value,
    plan: &Value,
    dataset: &'a Value,
) -> Result<&'a str> {
    use crate::recovery::inputs::{canonical_endpoint, document};
    let scope = dataset["source_scope_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("数据集缺少来源范围")?;
    let selected = bindings["scope_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("测量副本缺少独立范围")?;
    let environment = &plan["environment"];
    let receipt = &bindings["provenance"]["runtime_receipt"];
    let api = canonical_endpoint(&bindings["api_url"], "", "测量副本 API")?;
    if scope == selected
        || environment["scope_id"] != selected
        || environment["api_url"]
            .as_str()
            .map(|url| url.strip_suffix('/').unwrap_or(url))
            != Some(api.as_str())
        || environment["runtime"]["restore_receipt"] != *receipt
    {
        return Err("身份计划未绑定独立测量副本、API 或运行收据".into());
    }
    let (_, runtime) = document::bound_file(driver, receipt, "测量副本运行收据")?;
    match runtime.value["kind"].as_str() {
        Some(crate::recovery::runtime::performance::MEASUREMENT_RUNTIME) => {
            crate::recovery::runtime::performance::validate_identity_receipt(
                &runtime.value,
                environment,
            )?;
        }
        Some("restore-runtime") => {}
        _ => return Err("测量副本运行收据类型无效".into()),
    }
    if runtime.value["format_version"] != 3
        || runtime.value["restore"]["scope_id"] != selected
        || runtime.value["endpoints"]["api"] != format!("{api}/readyz")
    {
        return Err("测量副本运行代次与身份计划不符".into());
    }
    runtime.assert_unchanged()?;
    Ok(scope)
}

/// 所有正式运行时场景都由套件入口核验，不能靠改名、删字段或选择首页免检。
pub(super) fn verify(driver: &Path, config: &Value) -> Result<()> {
    let bindings = &config["bindings"];
    let (plan, dataset) = sources(driver, &bindings["identity_source"])?;
    target(driver, bindings, &plan, &dataset)?;
    verify_source(driver, config, &plan, &dataset)
}

fn verify_source(backend: &Path, config: &Value, plan: &Value, dataset: &Value) -> Result<()> {
    let source = &config["bindings"]["identity_source"];
    let root = source["identity_state"]
        .as_str()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or("运行时身份来源缺少绝对路径")?;
    if config["contract"]["dataset_sha256"] != source["dataset"]["sha256"] {
        return Err("运行时数据集与测量契约不符".into());
    }
    let identities = load(backend, plan, root)?;
    let prefix = dataset_prefix(dataset, &identities["bindings"])?;
    verify_projection(config, &identities, prefix)?;
    for key in ["plan", "dataset"] {
        common::bound_file(backend, &source[key], "运行时身份来源")
            .map_err(|_| "运行时身份来源在核验期间变化")?;
    }
    Ok(())
}

fn verify_projection(config: &Value, identities: &Value, prefix: &str) -> Result<()> {
    let contract = &config["contract"];
    let bindings = &config["bindings"];
    if bindings["identity_source"]["proof"] != identities["proof"]
        || contract["identity_pools"] != identities["contract"]
        || bindings["identity_pools"] != identities["bindings"]
    {
        return Err("运行时身份发布证明、槽位或私有绑定与已验原件不符".into());
    }
    let homepage = contract["identity_pools"]["tenants"]["slots"]
        .as_array()
        .ok_or("运行时缺少租户槽位")?
        .iter()
        .take(10)
        .map(|slot| slot["user_slot"].clone())
        .collect::<Vec<_>>();
    if contract["homepage"]["identity_pool"] != "tenants"
        || identities["homepage_user_slots"] != Value::Array(homepage)
    {
        return Err("运行时首页身份与已验租户槽位不符".into());
    }
    let (specification, paths) = import_templates(&identities["templates"])?;
    if contract["import_samples"] != specification || bindings["import_samples"] != paths {
        return Err("运行时租户模板路径、摘要或生成模型与原件不符".into());
    }
    super::runtime_workloads::verify(
        &contract["workloads"],
        prefix,
        &identities["message_audience"],
    )
}

/// 身份核验收据每个租户有独立模板，路径只进入私有绑定。
pub(super) fn import_templates(templates: &Value) -> Result<(Value, Value)> {
    let rows = templates
        .as_array()
        .filter(|rows| rows.len() == 10)
        .ok_or("运行时缺少十租户导入模板")?;
    let mut hashes = json!({});
    let mut paths = json!({});
    let mut unique = std::collections::BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let slot = format!("tenant-{:02}", index + 1);
        let path = row["path"].as_str().ok_or("运行时租户模板路径缺失")?;
        if row["tenant_slot"] != slot
            || !Path::new(path).is_absolute()
            || !unique.insert(path)
            || !row["template_sha256"]
                .as_str()
                .is_some_and(super::import_samples::valid_sha256)
        {
            return Err("运行时租户模板槽位、路径或摘要无效".into());
        }
        hashes[&slot] = row["template_sha256"].clone();
        paths[&slot] = row["path"].clone();
    }
    Ok((
        json!({"model_sha256":super::import_samples::model_sha256()?,"template_sha256":hashes}),
        json!({"templates":paths}),
    ))
}

pub(super) fn dataset_prefix<'a>(dataset: &'a Value, bindings: &Value) -> Result<&'a str> {
    let scope = dataset["source_scope_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("运行时缺少数据集来源范围")?;
    let tenants = dataset["tenants"]
        .as_array()
        .filter(|rows| rows.len() == 11 && dataset["format_version"] == 1)
        .ok_or("运行时需要完整的十一租户数据集")?;
    let prefix = tenants
        .iter()
        .find(|row| row["tenant_id"] == "system")
        .and_then(|row| row["posts"][0]["code"].as_str())
        .and_then(|code| code.strip_suffix("-0"))
        .ok_or("运行时数据集缺少系统租户首条岗位编码")?;
    let mut expected = std::collections::BTreeSet::from(["system".to_owned()]);
    let mut selected = std::collections::BTreeSet::new();
    for index in 1usize..=10 {
        let id = format!("{scope}-{index:02}");
        if !selected.insert(
            bindings["tenants"][index - 1]["tenant_id"]
                .as_str()
                .ok_or("缺少租户编号")?,
        ) {
            return Err("运行时身份池与数据集来源租户不符".into());
        }
        expected.insert(id);
    }
    for tenant in tenants {
        let id = tenant["tenant_id"]
            .as_str()
            .ok_or("运行时数据集缺少租户编号")?;
        if !expected.remove(id) || (id != "system" && !selected.remove(id)) {
            return Err("运行时数据集租户重复或不属于登记范围".into());
        }
        let posts = tenant["posts"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or("运行时租户缺少岗位样本")?;
        for (index, post) in posts.iter().enumerate() {
            let suffix = post["code"]
                .as_str()
                .and_then(|code| code.strip_prefix(prefix))
                .and_then(|tail| tail.strip_prefix('-'))
                .ok_or("运行时租户岗位样本前缀不一致")?;
            if suffix.parse::<u64>().is_err() || (index == 0 && suffix != "0") {
                return Err("运行时租户岗位样本编号无效".into());
            }
        }
    }
    Ok(prefix)
}

#[cfg(test)]
#[path = "../../tests/unit/devex/runtime_identities.rs"]
mod tests;
