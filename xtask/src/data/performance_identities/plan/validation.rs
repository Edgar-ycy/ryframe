use std::{collections::BTreeSet, net::Ipv4Addr, path::Path};

use serde_json::Value;

use super::{array, text};
use crate::{Result, recovery::clone::native::json};

pub(super) fn environment(value: &Value, private: bool) -> Result<()> {
    let mut fields = vec![
        "format_version",
        "plan_id",
        "scope_id",
        "backend_dir",
        "frontend_dir",
        "api_url",
        "frontend_url",
        "environment_document",
        "runtime",
        "database",
        "system_admin",
        "tenants",
        "quota",
        "pacing",
    ];
    if private {
        fields.push("passwords");
    }
    if let Some(workload) = value.get("import_workload") {
        fields.push("import_workload");
        if !value["runtime"]["restore_receipt"].is_object()
            || value["quota"]["import_headroom_per_tenant"]
                != super::super::measurement_plan::effective_headroom(workload)?
        {
            return Err("导入负载只能绑定独立副本的精确导入余量".into());
        }
    }
    json::exact(value, &fields, "身份环境清单")?;
    if value["format_version"] != 1
        || !identifier(text(value, "plan_id")?, 32)
        || !identifier(text(value, "scope_id")?, 64)
    {
        return Err("身份计划版本或 scope 无效".into());
    }
    for key in ["backend_dir", "frontend_dir"] {
        absolute(text(value, key)?)?;
    }
    for key in ["api_url", "frontend_url"] {
        endpoint(text(value, key)?)?;
    }
    json::exact(
        &value["environment_document"],
        &["path", "sha256"],
        "环境说明",
    )?;
    let runtime = &value["runtime"];
    if let Some(receipt) = runtime.get("restore_receipt") {
        json::exact(
            runtime,
            &["directory", "restore_receipt", "api_process_sha256"],
            "独立测量运行来源",
        )?;
        absolute(text(runtime, "directory")?)?;
        crate::recovery::inputs::document::binding_shape(receipt, "独立测量恢复运行收据")?;
    } else {
        json::exact(
            runtime,
            &["directory", "receipt_sha256", "api_process_sha256"],
            "运行来源",
        )?;
        if !sha256(&runtime["receipt_sha256"]) {
            return Err("身份来源必须绑定真实 SHA-256".into());
        }
    }
    if !sha256(&value["environment_document"]["sha256"]) || !sha256(&runtime["api_process_sha256"])
    {
        return Err("身份来源必须绑定真实 SHA-256".into());
    }
    database(&value["database"], private)?;
    credential(&value["system_admin"], "system", private)?;
    tenants(value, private)?;
    if private {
        json::exact(
            &value["passwords"],
            &["system", "tenant"],
            "普通用户密码引用",
        )?;
        for key in ["system", "tenant"] {
            password(text(&value["passwords"], key)?)?;
        }
    }
    json::exact(
        &value["quota"],
        &[
            "system_max_users",
            "tenant_max_users",
            "import_headroom_per_tenant",
        ],
        "预登记配额",
    )?;
    super::super::measurement_quota::validate_limits(value)?;
    pacing(&value["pacing"])
}

fn database(value: &Value, private: bool) -> Result<()> {
    json::exact(
        value,
        &["mysql_client", "server_uuid", "control", "targets"],
        "数据库来源",
    )?;
    absolute(text(value, "mysql_client")?)?;
    let uuid = text(value, "server_uuid")?;
    if uuid.len() != 36
        || !uuid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-')
    {
        return Err("数据库来源 UUID 无效".into());
    }
    connection(&value["control"], private)?;
    let mut keys = BTreeSet::new();
    for target in array(&value["targets"])? {
        json::exact(target, &["key", "mode", "connection"], "租户目标")?;
        if !identifier(text(target, "key")?, 32)
            || !keys.insert(text(target, "key")?)
            || !matches!(target["mode"].as_str(), Some("shared" | "dedicated"))
        {
            return Err("租户目标重复或无效".into());
        }
        connection(&target["connection"], private)?;
    }
    Ok(())
}

fn connection(value: &Value, private: bool) -> Result<()> {
    let mut fields = vec!["host", "port", "database", "username", "tls_mode"];
    if private {
        fields.push("password");
    }
    json::exact(value, &fields, "数据库绑定")?;
    let name = text(value, "database")?;
    if !matches!(value["host"].as_str(), Some("127.0.0.1" | "localhost"))
        || !value["port"]
            .as_u64()
            .is_some_and(|port| (1..=65535).contains(&port))
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        || !matches!(value["tls_mode"].as_str(), Some("required" | "disabled"))
    {
        return Err("数据库必须是明确的本机隔离目标".into());
    }
    text(value, "username")?;
    if private {
        password(text(value, "password")?)?;
    }
    Ok(())
}

fn tenants(value: &Value, private: bool) -> Result<()> {
    let tenants = array(&value["tenants"])?;
    if tenants.len() != 10 {
        return Err("必须登记十个普通租户".into());
    }
    let targets = array(&value["database"]["targets"])?;
    let mut ids = BTreeSet::new();
    let mut addresses = BTreeSet::from([text(&value["system_admin"], "client_address")?]);
    for (index, tenant) in tenants.iter().enumerate() {
        json::exact(
            tenant,
            &["slot", "tenant_id", "target_key", "admin"],
            "普通租户",
        )?;
        let id = text(tenant, "tenant_id")?;
        if tenant["slot"] != format!("tenant-{:02}", index + 1)
            || id == "system"
            || id.len() > 64
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !ids.insert(id)
            || !targets
                .iter()
                .any(|target| target["key"] == tenant["target_key"])
        {
            return Err("实际十租户映射无效".into());
        }
        credential(&tenant["admin"], id, private)?;
        if !addresses.insert(text(&tenant["admin"], "client_address")?) {
            return Err("准备管理员客户地址必须独立".into());
        }
    }
    let mut physical = BTreeSet::new();
    for target in targets {
        let count = tenants
            .iter()
            .filter(|tenant| tenant["target_key"] == target["key"])
            .count();
        let connection = &target["connection"];
        if count == 0
            || (target["mode"] == "dedicated" && count != 1)
            || !physical.insert((
                connection["port"].as_u64(),
                text(connection, "database")?.to_lowercase(),
            ))
        {
            return Err("目标必须明确使用，不能重复物理库或共享独立库".into());
        }
    }
    Ok(())
}

fn credential(value: &Value, tenant: &str, private: bool) -> Result<()> {
    let mut fields = vec!["tenant_id", "username", "client_address"];
    if private {
        fields.push("password");
    }
    json::exact(value, &fields, "准备管理员")?;
    let address = text(value, "client_address")?;
    if value["tenant_id"] != tenant
        || text(value, "username")?.trim().is_empty()
        || !address.parse::<Ipv4Addr>().is_ok_and(|parsed| {
            parsed.to_string() == address
                && parsed.octets()[0] == 198
                && matches!(parsed.octets()[1], 18 | 19)
        })
    {
        return Err("准备管理员身份或固定地址无效".into());
    }
    if private {
        password(text(value, "password")?)?;
    }
    Ok(())
}

fn pacing(value: &Value) -> Result<()> {
    json::exact(value, &["contract", "bindings"], "请求节奏")?;
    let contract = &value["contract"];
    json::exact(
        contract,
        &[
            "authority_sha256",
            "request_interval_ms",
            "operation_intervals_ms",
            "sample_prepare_wait_ms",
        ],
        "节奏契约",
    )?;
    json::exact(&value["bindings"], &["login_budget_state"], "节奏绑定")?;
    let interval = |value: &Value, minimum| {
        value
            .as_u64()
            .is_some_and(|number| (minimum..=9_007_199_254_740_991).contains(&number))
    };
    if !sha256(&contract["authority_sha256"])
        || !interval(&contract["request_interval_ms"], 1)
        || !interval(&contract["sample_prepare_wait_ms"], 0)
    {
        return Err("节奏契约摘要或参数无效".into());
    }
    for (operation, milliseconds) in json::object(&contract["operation_intervals_ms"], "操作节奏")?
    {
        if operation.is_empty()
            || !operation.as_bytes()[0].is_ascii_lowercase()
            || !operation
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            || !interval(milliseconds, 1)
        {
            return Err("操作节奏参数无效".into());
        }
    }
    absolute(text(&value["bindings"], "login_budget_state")?)
}

fn identifier(value: &str, maximum: usize) -> bool {
    (3..=maximum).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn password(value: &str) -> Result<()> {
    if value.is_empty() || value.contains('\0') {
        return Err("文件配置密码不能为空或包含 NUL".into());
    }
    Ok(())
}

fn absolute(value: &str) -> Result<()> {
    if !Path::new(value).is_absolute() || value.contains(['\r', '\n', '\0']) {
        return Err("身份来源必须使用绝对路径".into());
    }
    Ok(())
}

fn endpoint(value: &str) -> Result<()> {
    let url = url::Url::parse(value)?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("身份准备入口必须是无凭据的 loopback 根地址".into());
    }
    Ok(())
}

fn sha256(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() == 64
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}
