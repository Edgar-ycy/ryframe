//! 岗位只存于控制库。租户开通复制模板岗位，之后才写入演练数据。
use super::{BTreeMap, Context, Result, Transport, Value, document};
use crate::recovery::clone::native::export::database;

pub(super) fn expected(
    initialized: &Value,
    observed: &Value,
    tenants: &[Value],
) -> Result<BTreeMap<String, u64>> {
    let databases = document::exact(
        observed,
        &["shared-control", "shared", "dedicated-a", "dedicated-b"],
        "候选四库",
    )?;
    let mut counts = BTreeMap::new();
    for (key, image) in databases {
        let db = &image["target"]["database"];
        let name = document::text(&db["database"], "候选物理库名称")?;
        let original = document::object(&initialized[name]["tables"], "原初始化库表")?;
        let rows = document::array(&db["tables"], "候选四库原始表")?
            .iter()
            .filter(|table| table["table"] == "sys_post")
            .collect::<Vec<_>>();
        if key != "shared-control" {
            if original.contains_key("sys_post") || !rows.is_empty() {
                return Err("独立租户数据面不应包含控制库岗位表".into());
            }
            continue;
        }
        let baseline = original
            .get("sys_post")
            .and_then(|v| v["rows"].as_u64())
            .ok_or("原控制库缺少岗位基线")?;
        let mut total = 0_u64;
        for tenant in tenants {
            let id = document::text(&tenant["tenant_id"], "岗位所属租户")?;
            let records = tenant["records"].as_u64().ok_or("候选租户岗位数无效")?;
            let count = baseline.checked_add(records).ok_or("租户岗位数溢出")?;
            if counts.insert(id.to_owned(), count).is_some() {
                return Err("候选岗位租户重复".into());
            }
            total = total.checked_add(count).ok_or("岗位行数溢出")?;
        }
        if rows.len() != 1 || rows[0]["rows"].as_u64() != Some(total) {
            return Err("控制库岗位总数与模板及演练数据不同".into());
        }
    }
    Ok(counts)
}

pub(super) fn verify(
    context: &Context,
    transport: &impl Transport,
    expected: &BTreeMap<String, u64>,
) -> Result<()> {
    let databases = context.databases()?;
    let control = databases
        .iter()
        .find(|db| db["key"] == "shared-control" && db["kind"] == "combined")
        .ok_or("候选缺少控制库")?;
    let raw = database::mysql(
        context,
        transport,
        control,
        "SELECT tenant_id, COUNT(*) FROM sys_post GROUP BY tenant_id ORDER BY tenant_id;",
        "候选分租户岗位数量",
    )?;
    compare(&raw, expected)
}

fn compare(raw: &str, expected: &BTreeMap<String, u64>) -> Result<()> {
    let mut actual = BTreeMap::new();
    for line in raw.lines() {
        let (tenant, count) = line.split_once('\t').ok_or("岗位租户行数格式无效")?;
        if actual
            .insert(tenant.to_owned(), count.parse::<u64>()?)
            .is_some()
        {
            return Err("控制库岗位租户重复".into());
        }
    }
    if actual != *expected {
        return Err("控制库各租户岗位数与模板及演练数据不同".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn candidate_before_checks_post_delta_per_tenant_in_control_only() -> Result<()> {
        let mut initialized = json!({});
        let mut image = json!({});
        for name in ["shared-control", "shared", "dedicated-a", "dedicated-b"] {
            initialized[name] = json!({"tables":{}});
            image[name] = json!({"target":{"database":{"database":name,"tables":[]}}});
        }
        initialized["shared-control"]["tables"]["sys_post"] = json!({"rows":4});
        let control = json!([{"table":"sys_post","rows":45}]);
        image["shared-control"]["target"]["database"]["tables"] = control.clone();
        let tenants = [
            json!({"tenant_id":"system","database":"shared-control","records":30}),
            json!({"tenant_id":"other","database":"dedicated-a","records":7}),
        ];
        let counts = expected(&initialized, &image, &tenants)?;
        compare("system\t34\nother\t11", &counts)?;
        for drift in [
            "system\t33\nother\t12",
            "system\t34",
            "other\t11\nsystem\t34\nother\t11",
        ] {
            assert!(compare(drift, &counts).is_err());
        }
        image["shared"]["target"]["database"]["tables"] = control;
        assert!(expected(&initialized, &image, &tenants).is_err());
        image["shared"]["target"]["database"]["tables"] = json!([]);
        image["shared-control"]["target"]["database"]["tables"][0]["rows"] = json!(44);
        assert!(expected(&initialized, &image, &tenants).is_err());
        Ok(())
    }
}
