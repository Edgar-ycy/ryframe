use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement, TryGetable};

use crate::migration::m20260820_000000_control_baseline::{
    ddl_statements, post_table_statements, seed_statements,
};

use super::access_catalog::{
    access_menus, access_permission_codes, access_permission_names, seed_access_catalog,
};

/// 插入规范的引导记录，而不覆盖运行中的变更。
///
/// 重复键使用显式的无操作 upsert，写入后核验种子标识和现存关系。
/// 用户角色和角色权限只在首次初始化时授予，升级时保留管理员的撤权。
pub async fn seed<C>(db: &C, bootstrap: Option<&super::BootstrapHashes>) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    if db.get_database_backend() != DbBackend::MySql {
        return Err(DbErr::Custom("RyFrame v0.5 only supports MySQL".into()));
    }
    // 在同一迁移会话的第一条种子写入前判定，不能把已清空的授权表当作首次安装。
    let grant_defaults = bootstrap.is_some() && authorization_tables_empty(db).await?;
    let mut identities = Vec::new();
    for statement in seed_statements() {
        let insert = parse_seed_insert(statement)?;
        if !grant_defaults
            && matches!(
                insert.table.as_str(),
                "sys_user_role" | "sys_role_permission"
            )
        {
            continue;
        }
        let sql = parsed_upsert(statement, &insert)?;
        if insert.table == "sys_user" {
            if let Some(bootstrap) = bootstrap {
                db.execute_unprepared(&bootstrap.render(&sql)).await?;
            }
        } else {
            db.execute_unprepared(&sql).await?;
        }
        identities.push(insert);
    }
    seed_access_catalog(db).await?;
    seed_product_baseline(db).await?;
    seed_tenant_data_placements(db).await?;
    seed_data_scope_projection_events(db).await?;
    seed_retention_schedule(db).await?;
    verify_seed_identities(db, &identities).await?;
    verify_seed_relationships(db).await
}

async fn authorization_tables_empty<C: ConnectionTrait + ?Sized>(db: &C) -> Result<bool, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SELECT CAST(NOT EXISTS (SELECT 1 FROM sys_tenant) \
             AND NOT EXISTS (SELECT 1 FROM sys_user) \
             AND NOT EXISTS (SELECT 1 FROM sys_role) \
             AND NOT EXISTS (SELECT 1 FROM sys_user_role) \
             AND NOT EXISTS (SELECT 1 FROM sys_role_permission) AS SIGNED)",
        ))
        .await?
        .ok_or_else(|| DbErr::Custom("无法确认初始授权表状态".into()))?;
    Ok(i64::try_get_by_index(&row, 0)? == 1)
}

async fn seed_product_baseline<C>(db: &C) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    for statement in PRODUCT_SEED_STATEMENTS {
        db.execute_unprepared(statement).await?;
    }
    Ok(())
}

const PRODUCT_SEED_STATEMENTS: &[&str] = &[
    "INSERT INTO `sys_product_plan` \
         (`id`, `plan_key`, `name`, `description`, `status`, `created_by`, `created_at`, `updated_at`) VALUES \
         (1, 'standard', '标准版', '普通租户的默认产品套餐', '1', 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)), \
         (2, 'platform', '平台版', '系统租户的平台控制面套餐', '1', 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)) \
         ON DUPLICATE KEY UPDATE `id` = `id`",
    "INSERT INTO `sys_product_plan_version` \
         (`id`, `plan_id`, `version`, `name`, `description`, `status`, `created_by`, `published_by`, `published_at`, `created_at`, `updated_at`) VALUES \
         (1, 1, 1, '标准版 v1', '标准版初始能力集合', 'published', 1, 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)), \
         (2, 2, 1, '平台版 v1', '平台控制面初始能力集合', 'published', 1, 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)) \
         ON DUPLICATE KEY UPDATE `id` = `id`",
    "INSERT INTO `sys_tenant_product_plan` \
         (`tenant_id`, `plan_version_id`, `changed_by`, `change_reason`, `created_at`, `updated_at`) \
         SELECT `tenant_id`, IF(`tenant_id` = 'system', 2, 1), NULL, 'fresh_baseline', UTC_TIMESTAMP(6), UTC_TIMESTAMP(6) \
         FROM `sys_tenant` ON DUPLICATE KEY UPDATE \
         `tenant_id` = `sys_tenant_product_plan`.`tenant_id`",
];

const TENANT_PLACEMENT_SEED_STATEMENT: &str = "INSERT INTO `sys_tenant_data_placement` \
    (`tenant_id`, `current_target_key`, `placement_generation`, `state`, `switch_token`, `created_at`, `updated_at`) \
    SELECT `tenant_id`, 'shared-control', 1, 'active', \
           SHA2(CONCAT('ryframe:tenant-data:shared-control:v1:', `tenant_id`), 256), \
           UTC_TIMESTAMP(6), UTC_TIMESTAMP(6) FROM `sys_tenant` \
    ON DUPLICATE KEY UPDATE \
    `tenant_id` = `sys_tenant_data_placement`.`tenant_id`";

const RETENTION_SCHEDULE_SEED_STATEMENT: &str = "INSERT INTO `sys_job_schedule` \
    (`id`, `tenant_id`, `name`, `handler_key`, `cron_expression`, `timezone`, `enabled`, `misfire_policy`, `concurrency_policy`, `max_runtime_seconds`, `next_run_at`, `last_run_at`, `version`, `del_flag`, `created_at`, `updated_at`) VALUES \
    (3, 'system', '数据保留清理', 'system.data_retention_cleanup', '0 30 3 * * * *', 'UTC', 1, 'fire_once', 'forbid', 900, UTC_TIMESTAMP(6), NULL, 1, '0', UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)) \
    ON DUPLICATE KEY UPDATE `id` = `id`";

async fn seed_tenant_data_placements<C>(db: &C) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    db.execute_unprepared(TENANT_PLACEMENT_SEED_STATEMENT)
        .await?;
    Ok(())
}

async fn seed_data_scope_projection_events<C>(db: &C) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    db.execute_unprepared(&data_scope_projection_event_statement())
        .await?;
    Ok(())
}

fn data_scope_projection_event_statement() -> String {
    format!(
        "INSERT IGNORE INTO `sys_outbox_event` \
         (`id`, `tenant_id`, `event_type`, `aggregate_type`, `aggregate_id`, `payload`, \
          `status`, `available_at`, `attempts`, `max_attempts`, `dedupe_key`, \
          `created_at`, `updated_at`) \
         SELECT UUID_SHORT(), `tenant_id`, '{}', 'tenant_data_scope', `tenant_id`, \
                JSON_OBJECT('tenant_id', `tenant_id`, 'source_version', `data_scope_version`), \
                'pending', UTC_TIMESTAMP(), 0, 20, \
                CONCAT('bootstrap:', `tenant_id`, ':', `data_scope_version`), \
                UTC_TIMESTAMP(), UTC_TIMESTAMP() \
         FROM `sys_tenant`",
        ryframe_kernel::DATA_SCOPE_PROJECTION_OUTBOX_EVENT_TYPE
    )
}

async fn seed_retention_schedule<C>(db: &C) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    db.execute_unprepared(RETENTION_SCHEDULE_SEED_STATEMENT)
        .await?;
    Ok(())
}

mod snapshot;
pub use snapshot::{
    mysql_initialization_sql, mysql_initialization_sql_with_business, mysql_snapshot_sql,
};

#[derive(Debug)]
struct SeedInsert {
    table: String,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn idempotent_upsert(statement: &str) -> Result<String, DbErr> {
    parsed_upsert(statement, &parse_seed_insert(statement)?)
}

fn parsed_upsert(statement: &str, parsed: &SeedInsert) -> Result<String, DbErr> {
    let no_op_column = parsed.columns.first().ok_or_else(|| {
        DbErr::Custom(format!(
            "canonical seed for {} has no columns",
            parsed.table
        ))
    })?;
    Ok(format!(
        "{} ON DUPLICATE KEY UPDATE `{no_op_column}` = `{no_op_column}`",
        statement.trim()
    ))
}

async fn verify_seed_identities<C>(db: &C, identities: &[SeedInsert]) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    for insert in identities {
        let identity_columns = seed_identity_columns(&insert.table).ok_or_else(|| {
            DbErr::Custom(format!(
                "canonical seed table {} has no identity verification specification",
                insert.table
            ))
        })?;

        for row in &insert.rows {
            let mut predicates = Vec::with_capacity(identity_columns.len() + 1);
            for identity_column in identity_columns {
                let position = insert
                    .columns
                    .iter()
                    .position(|column| column == identity_column)
                    .ok_or_else(|| {
                        DbErr::Custom(format!(
                            "canonical seed for {} omits identity column {}",
                            insert.table, identity_column
                        ))
                    })?;
                predicates.push(format!(
                    "`{identity_column}` <=> {}",
                    row.get(position).ok_or_else(|| {
                        DbErr::Custom(format!(
                            "canonical seed for {} has a malformed value tuple",
                            insert.table
                        ))
                    })?
                ));
            }
            if insert.table != "sys_tenant" && !identity_columns.contains(&"tenant_id") {
                predicates.push("`tenant_id` <=> 'system'".into());
            }
            let sql = format!(
                "SELECT COUNT(*) FROM `{}` WHERE {}",
                insert.table,
                predicates.join(" AND ")
            );
            let row = db
                .query_one_raw(Statement::from_string(DbBackend::MySql, sql))
                .await?
                .ok_or_else(|| {
                    DbErr::Custom(format!(
                        "seed identity verification returned no row for {}",
                        insert.table
                    ))
                })?;
            let count = i64::try_get_by_index(&row, 0)?;
            if count != 1 {
                return Err(DbErr::Custom(format!(
                    "canonical seed identity is missing or conflicting in {}: expected one row matching {}; refusing startup",
                    insert.table,
                    predicates.join(" AND ")
                )));
            }
        }
    }
    Ok(())
}

async fn verify_seed_relationships<C>(db: &C) -> Result<(), DbErr>
where
    C: ConnectionTrait + ?Sized,
{
    const RELATIONSHIPS: &[(&str, &str)] = &[
        (
            "SELECT COUNT(*) FROM sys_user_role ur \
             LEFT JOIN sys_user u ON u.id = ur.user_id AND u.tenant_id = ur.tenant_id \
             LEFT JOIN sys_role r ON r.id = ur.role_id AND r.tenant_id = ur.tenant_id \
             WHERE ur.tenant_id = 'system' AND (u.id IS NULL OR r.id IS NULL)",
            "system user-role bindings",
        ),
        (
            "SELECT COUNT(*) FROM sys_role_permission rp \
             LEFT JOIN sys_role r ON r.id = rp.role_id AND r.tenant_id = rp.tenant_id \
             LEFT JOIN sys_permission p ON p.id = rp.perm_id AND p.tenant_id = rp.tenant_id \
             WHERE rp.tenant_id = 'system' AND (r.id IS NULL OR p.id IS NULL)",
            "system role-permission bindings",
        ),
        (
            "SELECT COUNT(*) FROM sys_menu m \
             LEFT JOIN sys_menu parent ON parent.id = m.parent_id AND parent.tenant_id = m.tenant_id \
             LEFT JOIN sys_permission p ON p.id = m.perm_id AND p.tenant_id = m.tenant_id \
             WHERE m.tenant_id = 'system' \
               AND ((m.parent_id IS NOT NULL AND parent.id IS NULL) \
                 OR (m.perm_id IS NOT NULL AND p.id IS NULL))",
            "system menu hierarchy and permissions",
        ),
        (
            "SELECT COUNT(*) FROM sys_permission p \
             LEFT JOIN sys_permission parent \
               ON parent.id = p.parent_id AND parent.tenant_id = p.tenant_id \
             WHERE p.tenant_id = 'system' \
               AND p.parent_id IS NOT NULL AND parent.id IS NULL",
            "system permission hierarchy",
        ),
        (
            "SELECT COUNT(*) FROM sys_dept d \
             LEFT JOIN sys_dept parent ON parent.id = d.parent_id AND parent.tenant_id = d.tenant_id \
             WHERE d.tenant_id = 'system' \
               AND d.parent_id IS NOT NULL AND parent.id IS NULL",
            "system department hierarchy",
        ),
    ];

    for (sql, label) in RELATIONSHIPS {
        let row = db
            .query_one_raw(Statement::from_string(DbBackend::MySql, (*sql).to_owned()))
            .await?
            .ok_or_else(|| {
                DbErr::Custom(format!(
                    "seed relationship verification returned no row for {label}"
                ))
            })?;
        let violations = i64::try_get_by_index(&row, 0)?;
        if violations != 0 {
            return Err(DbErr::Custom(format!(
                "seed relationship verification failed for {label}: found {violations} invalid rows; refusing startup"
            )));
        }
    }
    Ok(())
}

fn seed_identity_columns(table: &str) -> Option<&'static [&'static str]> {
    match table {
        "sys_tenant" => Some(&["id", "tenant_id"]),
        "sys_cache_namespace_version" => Some(&["tenant_id", "namespace"]),
        "sys_dept" => Some(&["id", "parent_id"]),
        "sys_role" => Some(&["id", "code"]),
        "sys_user" => Some(&["id", "username"]),
        "sys_permission" => Some(&["id", "code", "parent_id"]),
        "sys_menu" => Some(&["id", "parent_id", "menu_type", "perm_id", "route_key"]),
        "sys_post" => Some(&["id", "code"]),
        "sys_config" => Some(&["id", "key"]),
        "sys_dict_type" => Some(&["id", "code"]),
        "sys_dict_data" => Some(&["id", "type_code", "value"]),
        "sys_user_role" => Some(&["user_id", "role_id"]),
        "sys_role_permission" => Some(&["role_id", "perm_id"]),
        "sys_job_schedule" => Some(&["id"]),
        _ => None,
    }
}

fn parse_seed_insert(statement: &str) -> Result<SeedInsert, DbErr> {
    let statement = statement.trim();
    if !statement.to_ascii_uppercase().starts_with("INSERT INTO") {
        return Err(DbErr::Custom(
            "canonical seed contains a non-INSERT statement".into(),
        ));
    }
    let identifiers = backtick_identifiers(statement);
    let table = identifiers
        .first()
        .cloned()
        .ok_or_else(|| DbErr::Custom("canonical seed INSERT is missing a table name".into()))?;

    let open = statement.find('(').ok_or_else(|| {
        DbErr::Custom(format!(
            "canonical seed for {table} is missing a column list"
        ))
    })?;
    let close = statement[open + 1..]
        .find(')')
        .map(|index| open + index + 1)
        .ok_or_else(|| {
            DbErr::Custom(format!(
                "canonical seed for {table} has an unterminated column list"
            ))
        })?;
    let columns = backtick_identifiers(&statement[open..=close]);
    let after_columns = &statement[close + 1..];
    let values_at = after_columns
        .to_ascii_uppercase()
        .find("VALUES")
        .ok_or_else(|| DbErr::Custom(format!("canonical seed for {table} is missing VALUES")))?;
    let rows = split_value_rows(&after_columns[values_at + "VALUES".len()..])?;
    if columns.is_empty() || rows.is_empty() {
        return Err(DbErr::Custom(format!(
            "canonical seed for {table} has no columns or rows"
        )));
    }
    if rows.iter().any(|row| row.len() != columns.len()) {
        return Err(DbErr::Custom(format!(
            "canonical seed for {table} has a value count that does not match its columns"
        )));
    }
    Ok(SeedInsert {
        table,
        columns,
        rows,
    })
}

fn split_value_rows(value: &str) -> Result<Vec<Vec<String>>, DbErr> {
    let mut rows = Vec::new();
    let mut row_start = None;
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut characters = value.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if character == '\'' {
            if quoted && characters.peek().is_some_and(|(_, next)| *next == '\'') {
                characters.next();
                continue;
            }
            quoted = !quoted;
            continue;
        }
        if quoted {
            continue;
        }
        match character {
            '(' => {
                if depth == 0 {
                    row_start = Some(index + 1);
                }
                depth += 1;
            }
            ')' => {
                if depth == 0 {
                    return Err(DbErr::Custom(
                        "canonical seed has an unmatched closing parenthesis".into(),
                    ));
                }
                depth -= 1;
                if depth == 0 {
                    let start = row_start
                        .take()
                        .ok_or_else(|| DbErr::Custom("canonical seed row has no start".into()))?;
                    rows.push(split_row_values(&value[start..index])?);
                }
            }
            _ => {}
        }
    }
    if quoted || depth != 0 {
        return Err(DbErr::Custom(
            "canonical seed has an unterminated string or value tuple".into(),
        ));
    }
    Ok(rows)
}

fn split_row_values(row: &str) -> Result<Vec<String>, DbErr> {
    let mut values = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut characters = row.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if character == '\'' {
            if quoted && characters.peek().is_some_and(|(_, next)| *next == '\'') {
                characters.next();
                continue;
            }
            quoted = !quoted;
        } else if character == ',' && !quoted {
            values.push(row[start..index].trim().to_owned());
            start = index + 1;
        }
    }
    if quoted {
        return Err(DbErr::Custom(
            "canonical seed row has an unterminated string".into(),
        ));
    }
    values.push(row[start..].trim().to_owned());
    Ok(values)
}

fn backtick_identifiers(value: &str) -> Vec<String> {
    value
        .split('`')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, identifier)| identifier.to_owned())
        .collect()
}
