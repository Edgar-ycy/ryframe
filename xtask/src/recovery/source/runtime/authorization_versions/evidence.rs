//! 将 h 重启后接续代次的只读查询绑定到同一账本、完整前像和数据血缘。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    super::{
        reboot_interruption::is_continuation_runtime,
        resources::{Resources, mysql_command},
        session::policy,
    },
    Captured, Query,
};
use crate::{
    Result,
    contract::sha256_hex,
    recovery::clone::native::{export::transport::Transport, json as document, resources::common},
};

const FILE: &str = "authorization-versions.json";

pub(in crate::recovery::source::evidence) fn capture<T: Transport>(
    resources: &Resources<'_, T>,
    facts: &Value,
    before: &Value,
) -> Result<Option<Captured>> {
    if !is_continuation_runtime(facts) {
        return Ok(None);
    }
    capture_candidate(resources, facts, before).map(Some)
}

pub(in crate::recovery::source::evidence) fn capture_candidate<T: Transport>(
    resources: &Resources<'_, T>,
    facts: &Value,
    before: &Value,
) -> Result<Captured> {
    let database = database(facts)?;
    let query = query(facts, &database)?;
    let (stdout, command) = resources.mysql(&database, query.sql(), true)?;
    let proof = receipt(
        facts,
        before,
        common::binding(&command)?,
        query.rows(&stdout)?,
    );
    let path = resources.output.join(FILE);
    document::write_new(&path, &proof)?;
    let binding = common::binding(&path)?;
    read_candidate(resources.backend, resources.output, facts, before, &binding)
}

pub(in crate::recovery::source::evidence) fn read(
    backend: &Path,
    audit: &Path,
    facts: &Value,
    before: &Value,
    binding: Option<&Value>,
) -> Result<Option<Captured>> {
    if !is_continuation_runtime(facts) {
        return if binding.is_none() {
            Ok(None)
        } else {
            Err("其他来源代次不能引用 h 重启接续的授权版本收据".into())
        };
    }
    let binding = binding.ok_or("h 重启接续缺少同次业务前像的原控制库授权版本收据")?;
    read_candidate(backend, audit, facts, before, binding).map(Some)
}

pub(in crate::recovery::source::evidence) fn read_candidate(
    backend: &Path,
    audit: &Path,
    facts: &Value,
    before: &Value,
    binding: &Value,
) -> Result<Captured> {
    if common::bound_file(backend, binding, "来源授权版本收据")? != audit.join(FILE) {
        return Err("来源授权版本收据必须属于同次审计目录".into());
    }
    let saved = common::read_bound(backend, binding, "来源授权版本收据")?;
    let database = database(facts)?;
    let query = query(facts, &database)?;
    let command = &saved["command"];
    let command_path = common::bound_file(backend, command, "来源授权版本查询结果")?;
    let key = document::text(&database["key"], "来源控制库标识")?;
    if command_path.parent() != Some(audit)
        || !command_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.strip_prefix(&format!("mysql-{key}-"))
                    .and_then(|name| name.strip_suffix(".command.json"))
                    .is_some_and(|id| {
                        id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
            })
    {
        return Err("来源授权查询必须是同次控制库命令收据".into());
    }
    let recorded = common::read_bound(backend, command, "来源授权版本查询结果")?;
    let tool = Path::new(document::text(
        &facts["request"]["tools"]["mysql"]["path"],
        "来源 MySQL 客户端",
    )?);
    let rows = command_rows(
        &recorded,
        &query,
        &mysql_command(tool, &database)?,
        &saved["rows"],
    )?;
    if saved != receipt(facts, before, command.clone(), rows.clone()) {
        return Err("来源授权版本收据脱离原 START、血缘、完整前像或实际查询结果".into());
    }
    Ok(Captured {
        binding: binding.clone(),
        rows,
    })
}

fn command_rows(
    command: &Value,
    query: &Query,
    expected: &[String],
    saved: &Value,
) -> Result<Value> {
    document::exact(
        command,
        &[
            "command",
            "returncode",
            "error_type",
            "stdout",
            "stderr",
            "stdin_sha256",
        ],
        "来源授权版本查询结果",
    )?;
    if command["command"] != json!(expected)
        || command["returncode"] != 0
        || !command["error_type"].is_null()
        || command["stdin_sha256"] != sha256_hex(query.sql().as_bytes())
    {
        return Err("来源授权版本查询未按登记的控制库、客户端和只读语句完成".into());
    }
    document::text(&command["stderr"], "来源授权版本查询诊断")?;
    if command["stdout"].is_object() {
        return verified_digest_rows(query, &command["stdout"], saved);
    }
    query.rows(document::text(&command["stdout"], "来源授权版本查询结果")?.trim())
}

// SQL 按租户和用户的 HEX 排序，且每个租户仅一个主体。重建原输出后仍执行全部行校验。
fn verified_digest_rows(query: &Query, digest: &Value, saved: &Value) -> Result<Value> {
    let mut lines = Vec::new();
    for row in document::array(saved, "已登记授权版本行")? {
        let tenant = hex::encode_upper(document::text(&row["tenant_id"], "授权租户")?);
        let user = hex::encode_upper(document::text(&row["username"], "授权用户")?);
        let id = document::text(&row["user_id"], "授权用户 ID")?;
        let epoch = &row["tenant_authorization_epoch"];
        let version = &row["user_authorization_version"];
        lines.push(format!("{tenant}\t{user}\t{id}\t{epoch}\t{version}"));
    }
    lines.sort_unstable();
    let raw = lines.join("\n");
    if digest != &json!({"sha256":sha256_hex(raw.as_bytes())}) {
        return Err("授权版本行与原始只读查询输出摘要不同".into());
    }
    let rows = query.rows(&raw)?;
    if rows != *saved {
        return Err("授权版本行与登记主体顺序或字段不同".into());
    }
    Ok(rows)
}

fn database(facts: &Value) -> Result<Value> {
    policy(
        "control-database",
        json!({"databases":facts["request"]["target"]["databases"]}),
    )
}

fn query(facts: &Value, database: &Value) -> Result<Query> {
    Query::new(
        document::text(&database["database"], "来源控制库名")?,
        &facts["lineage"]["tenants"],
    )
}

fn receipt(facts: &Value, before: &Value, command: Value, rows: Value) -> Value {
    json!({"format_version":1,"kind":"restore-source-authorization-versions",
        "source_generation":facts["start_descriptor"],"dataset_lineage":facts["receipt"]["dataset_lineage"],
        "before":before,"command":command,"rows":rows})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_versions_reparse_only_the_exact_successful_command() {
        let subjects: Vec<_> = (1..=11).map(|id| {
            json!({"tenant_id":format!("tenant-{id:02}"),"username":format!("operator-{id:02}")})
        }).collect();
        let query = Query::new("control", &json!(subjects)).unwrap();
        let database = json!({"defaults_file":"fixture.cnf"});
        let expected = mysql_command(Path::new("mysql.exe"), &database).unwrap();
        let stdout = (1..=11)
            .map(|id| {
                let tenant = hex::encode_upper(format!("tenant-{id:02}"));
                let user = hex::encode_upper(format!("operator-{id:02}"));
                format!("{tenant}\t{user}\t{id}\t1\t2\n")
            })
            .collect::<String>();
        let recorded = json!({"command":expected,"returncode":0,"error_type":null,
            "stdout":stdout,"stderr":"","stdin_sha256":sha256_hex(query.sql().as_bytes())});
        assert_eq!(
            command_rows(&recorded, &query, &expected, &Value::Null).unwrap()[10]["user_id"],
            "11"
        );
        let rows = query.rows(&stdout).unwrap();
        let mut protected = recorded.clone();
        protected["stdout"] = json!({"sha256":sha256_hex(stdout.trim().as_bytes())});
        assert_eq!(
            command_rows(&protected, &query, &expected, &rows).unwrap(),
            rows
        );
        let mut drift = rows.clone();
        drift[0]["user_authorization_version"] = json!(3);
        assert!(command_rows(&protected, &query, &expected, &drift).is_err());
        let invalid = stdout.replace("\t1\t2\n", "\t0\t2\n");
        protected["stdout"] = json!({"sha256":sha256_hex(invalid.trim().as_bytes())});
        let mut invalid_rows = rows.clone();
        for row in invalid_rows.as_array_mut().unwrap() {
            row["tenant_authorization_epoch"] = json!(0);
        }
        assert!(command_rows(&protected, &query, &expected, &invalid_rows).is_err());
        for (field, changed) in [
            ("returncode", json!(1)),
            ("error_type", json!("TransportError")),
            ("stdin_sha256", json!("0".repeat(64))),
            ("command", json!(["mysql.exe", "--defaults-file=other.cnf"])),
            ("stdout", json!("truncated")),
        ] {
            let mut drift = recorded.clone();
            drift[field] = changed;
            assert!(
                command_rows(&drift, &query, &expected, &Value::Null).is_err(),
                "{field}"
            );
        }
    }
}
