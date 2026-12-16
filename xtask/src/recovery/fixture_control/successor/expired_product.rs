//! 同一条只读语句取得原登记库归属、恢复记录和产品时钟。调用方负责固定连接与原件。
use crate::{
    Result,
    recovery::inputs::{document, domain},
};
use serde_json::Value;

pub(super) fn select(running: &Value) -> Result<String> {
    let id = document::text(&running["plan"]["id"], "原恢复 ID")?;
    domain::identifier(id)?;
    Ok(format!(
        "SELECT JSON_OBJECT(
            'server_uuid',@@server_uuid,'database',DATABASE(),
            'owner_scope',o.scope_id,'marker',o.marker,
            'product_now',DATE_FORMAT(UTC_TIMESTAMP(6),'%Y-%m-%dT%H:%i:%s.%fZ'),
            'id',r.id,'backup_id',r.backup_id,'scope_id',r.scope_id,'status',r.status,
            'started_at',DATE_FORMAT(r.started_at,'%Y-%m-%dT%H:%i:%s.%fZ'),
            'completed_at',DATE_FORMAT(r.completed_at,'%Y-%m-%dT%H:%i:%s.%fZ'),
            'recovered_at',DATE_FORMAT(r.recovered_at,'%Y-%m-%dT%H:%i:%s.%fZ'),
            'payload',r.payload)
         FROM sys_restore_run r
         JOIN ryframe_resource_ownership o ON o.resource_kind='control'
         WHERE r.id='{id}'"
    ))
}

/// source 来自原参考计划；running 必须是通过完成收据与原产品计划核验的原件。
pub(super) fn verify(rows: &[Value], source: &Value, running: &Value) -> Result<Value> {
    let row = registry_row(rows, source, running)?;
    if row["payload"] != *running
        || row["status"] != "running"
        || row["status"] != running["status"]
        || !row["completed_at"].is_null()
        || running["completed_at"] != Value::Null
    {
        return Err("原登记库恢复记录或关系投影与原 Running 不同".into());
    }
    Ok(row["product_now"].clone())
}

fn registry_row<'a>(rows: &'a [Value], source: &Value, running: &Value) -> Result<&'a Value> {
    let [row] = rows else {
        return Err("原登记库必须返回唯一的恢复记录和控制库归属".into());
    };
    document::exact(
        row,
        &[
            "server_uuid",
            "database",
            "owner_scope",
            "marker",
            "product_now",
            "id",
            "backup_id",
            "scope_id",
            "status",
            "started_at",
            "completed_at",
            "recovered_at",
            "payload",
        ],
        "原登记库恢复记录观察",
    )?;
    verify_registry(row, source, &running["plan"])?;
    if ["id", "backup_id", "scope_id"]
        .iter()
        .any(|key| row[*key] != running["plan"][*key])
    {
        return Err("原登记库恢复记录或关系投影与原 Running 不同".into());
    }
    for key in ["started_at", "recovered_at"] {
        if sql_time(&row[key])? != domain::timestamp(&running[key], "原恢复记录时间")? {
            return Err("原登记库恢复时间与原 Running 不同".into());
        }
    }
    sql_time(&row["product_now"])?;
    Ok(row)
}

pub(super) fn failed(rows: &[Value], source: &Value, running: &Value) -> Result<(Value, Value)> {
    let row = registry_row(rows, source, running)?;
    let record = &row["payload"];
    let now = &row["product_now"];
    if row["status"] != "failed"
        || sql_time(&row["completed_at"])?
            != domain::timestamp(&record["completed_at"], "产品终态时间")?
    {
        return Err("测量副本产品终态或关系时间不一致".into());
    }
    verify_timeout(running, record, now)?;
    Ok((record.clone(), now.clone()))
}

pub(in crate::recovery) fn verify_timeout(
    running: &Value,
    failed: &Value,
    now: &Value,
) -> Result<()> {
    let mut expected = running.clone();
    expected["status"] = Value::from("failed");
    expected["failure"] = Value::from("参数校验失败: 恢复演练超过 60 分钟或时钟发生回退");
    expected["completed_at"] = failed["completed_at"].clone();
    let started = domain::timestamp(&running["started_at"], "原 Running 开始时间")?;
    let end = domain::timestamp(&failed["completed_at"], "产品超时终态时间")?;
    if running["status"] != "running"
        || !running["data_verified_at"].is_null()
        || expected != *failed
        || !end.1.is_multiple_of(1000)
        || domain::elapsed_nanos(started, end) <= 3_600_000_000_000
        || sql_time(now)? < end
    {
        return Err("测量副本要求同一原始运行的真实超时失败终态".into());
    }
    Ok(())
}

fn verify_registry(row: &Value, source: &Value, plan: &Value) -> Result<()> {
    let owner = document::text(&source["scope_id"], "原登记库 scope")?;
    domain::scope_identifier(owner)?;
    let mut controls = document::array(&source["databases"], "原登记数据库")?
        .iter()
        .filter(|db| db["kind"] == "combined");
    let control = controls.next().ok_or("原登记库缺少控制目标")?;
    let uuid = document::text(&control["server_uuid"], "原登记库服务器")?;
    let database = document::text(&control["database"], "原登记库名")?;
    domain::identifier(database)?;
    if controls.next().is_some()
        || control["key"] != "shared-control"
        || control["mode"] != "shared"
        || uuid::Uuid::parse_str(uuid).is_err()
        || row["server_uuid"] != uuid
        || row["database"] != database
        || row["owner_scope"] != owner
        || row["marker"] != format!("ryframe-owner:v1:{owner}:control")
        || plan["scope_id"] == owner
        || document::array(&plan["databases"], "恢复目标数据库")?
            .iter()
            .any(|db| {
                db["server_uuid"] == uuid
                    && db["database"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(database))
            })
    {
        return Err("原登记库身份、控制归属或恢复隔离不符".into());
    }
    Ok(())
}

fn sql_time(value: &Value) -> Result<crate::utc_timestamp::UtcOrderKey> {
    let stamp = document::text(value, "产品库 UTC 时间")?;
    if stamp.len() != 27 || stamp.as_bytes()[19] != b'.' || !stamp.ends_with('Z') {
        return Err("产品库时间必须为 UTC 微秒值".into());
    }
    domain::timestamp(value, "产品库 UTC 时间")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fixed_product_query_rejects_untrusted_restore_ids() -> Result<()> {
        for id in ["", "r4' OR 1=1 --", "x; SELECT 1", "x\n", "X"] {
            assert!(select(&json!({"plan":{"id":id}})).is_err());
        }
        let sql = select(&json!({"plan":{"id":"restore-1"}}))?;
        assert_eq!(sql.matches("SELECT").count(), 1);
        assert!(sql.ends_with("WHERE r.id='restore-1'"));
        assert!(sql.contains("UTC_TIMESTAMP(6)"));
        Ok(())
    }

    #[test]
    fn product_clock_requires_one_complete_matching_registry_row() -> Result<()> {
        let server = "a1234567-1234-1234-1234-123456789abc";
        let source = json!({"scope_id":"seed","databases":[{"kind":"combined","mode":"shared",
            "key":"shared-control","server_uuid":server,"database":"source_control"}]});
        let running = json!({
            "plan":{"id":"restore-1","scope_id":"candidate","backup_id":"backup-1",
                "fault_at":"2026-11-24T00:05:00Z","databases":[{"server_uuid":server,"database":"target_control"}]},
            "plan_hash":"a".repeat(64),"status":"running","started_at":"2026-11-24T08:30:00+08:00",
            "recovered_at":"2026-11-24T00:00:00Z","completed_at":null,"data_verified_at":null,"failure":null
        });
        let row = json!({"server_uuid":server,"database":"source_control","owner_scope":"seed",
            "marker":"ryframe-owner:v1:seed:control","product_now":"2026-11-24T01:30:00.000001Z",
            "id":"restore-1","backup_id":"backup-1","scope_id":"candidate","status":"running",
            "started_at":"2026-11-24T00:30:00.000000Z","completed_at":null,
            "recovered_at":"2026-11-24T00:00:00.000000Z","payload":running});
        let check = |rows: &[Value]| verify(rows, &source, &running);
        assert_eq!(check(std::slice::from_ref(&row))?, row["product_now"]);
        let mut timeout = row.clone();
        timeout["status"] = json!("failed");
        timeout["completed_at"] = timeout["product_now"].clone();
        timeout["payload"]["completed_at"] = timeout["completed_at"].clone();
        timeout["payload"]["status"] = json!("failed");
        timeout["payload"]["failure"] = json!("参数校验失败: 恢复演练超过 60 分钟或时钟发生回退");
        let measured = |row: &Value| failed(std::slice::from_ref(row), &source, &running);
        assert_eq!(measured(&timeout)?.0, timeout["payload"]);
        assert!(check(std::slice::from_ref(&timeout)).is_err());
        assert!(measured(&row).is_err());
        let mut boundary = timeout.clone();
        boundary["completed_at"] = json!("2026-11-24T01:30:00.000000Z");
        boundary["payload"]["completed_at"] = boundary["completed_at"].clone();
        assert!(measured(&boundary).is_err());
        for (field, replacement) in [
            ("/payload/started_at", json!("2026-11-23T00:30:00.000000Z")),
            ("/payload/failure", json!("其他失败")),
            ("/payload/status", json!("data_verified")),
            ("/payload/data_verified_at", timeout["product_now"].clone()),
            ("/payload/plan/id", json!("replaced")),
            ("/completed_at", Value::Null),
            ("/product_now", json!("2026-11-24T01:30:00.000000Z")),
        ] {
            let mut changed = timeout.clone();
            *changed.pointer_mut(field).unwrap() = replacement;
            assert!(measured(&changed).is_err(), "{field}");
        }
        assert!(check(&[]).is_err());
        assert!(check(&[row.clone(), row.clone()]).is_err());
        for (field, replacement) in [
            (
                "/server_uuid",
                json!("b1234567-1234-1234-1234-123456789abc"),
            ),
            ("/database", json!("target_control")),
            ("/owner_scope", json!("candidate")),
            ("/marker", json!("ryframe-owner:v1:candidate:control")),
            ("/payload/plan/fault_at", json!("2026-11-24T00:05:01Z")),
            ("/payload/plan_hash", json!("b".repeat(64))),
            ("/id", json!("other")),
            ("/scope_id", json!("seed")),
            ("/backup_id", json!("other")),
            ("/status", json!("data_verified")),
            ("/completed_at", json!("2026-11-24T01:30:00.000000Z")),
            ("/started_at", json!("2026-11-24T00:30:00.000001Z")),
            ("/recovered_at", json!("2026-11-24T00:00:00.000001Z")),
            ("/product_now", json!("2026-11-24T01:30:00Z")),
            ("/product_now", json!(123)),
        ] {
            let mut changed = row.clone();
            *changed.pointer_mut(field).unwrap() = replacement;
            assert!(check(&[changed]).is_err(), "{field}");
        }
        Ok(())
    }
}
