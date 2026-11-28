use super::{BackupRecord, check, health_observation};
use ryframe_application::ports::tenant_data::TenantDataBackupPointRecord;
use ryframe_db::{
    next_id,
    repositories::{
        RegisterTenantDataBackupPoint, TenantDataRepository, ValidatedTenantDataBackup,
    },
};
use sea_orm::DatabaseConnection;
use time::{Duration, OffsetDateTime, UtcOffset};

pub(super) async fn check_registration_readback(
    database: &DatabaseConnection,
    backup: &BackupRecord,
) -> Result<(), String> {
    let points = TenantDataRepository
        .backup_points_for_target(database, "shared-control", Some("tenant-a"), 10)
        .await
        .map_err(|error| error.to_string())?;
    let [point] = points.as_slice() else {
        return Err("备份点列表必须返回已登记的唯一共享备份点".into());
    };
    let record =
        TenantDataBackupPointRecord::try_from(point.clone()).map_err(|error| error.to_string())?;
    let captured_at = health_observation(backup.manifest.captured_at);
    let retention_until = health_observation(backup.manifest.retention_until);
    let checked_at = health_observation(backup.checked_at);
    check(
        point.captured_at.offset() == UtcOffset::UTC
            && point.captured_at.nanosecond() == 123_456_000
            && record.captured_at == captured_at
            && record.retention_until == retention_until
            && record.expires_at == Some(retention_until)
            && record.last_restore_drill_at.is_none()
            && record.created_at == checked_at
            && record.updated_at == checked_at
            && [
                record.captured_at,
                record.retention_until,
                record.created_at,
                record.updated_at,
            ]
            .into_iter()
            .chain(record.expires_at)
            .all(|timestamp| timestamp.offset() == UtcOffset::UTC),
        "已登记备份点的 UTC 微秒值或可空时间不一致",
    )?;
    check_qualification_boundaries(database, backup, point.id).await
}

async fn check_qualification_boundaries(
    database: &DatabaseConnection,
    backup: &BackupRecord,
    registered_id: i64,
) -> Result<(), String> {
    let captured_at = health_observation(backup.manifest.captured_at);
    let retention_until = health_observation(backup.manifest.retention_until);
    let tick = Duration::microseconds(1);
    let query = ValidatedTenantDataBackup {
        tenant_id: "tenant-a",
        target_key: "shared-control",
        target_mode: "shared",
        target_generation: 1,
        schema_fingerprint: &backup.manifest.tenant_schema_fingerprint,
        not_before: captured_at,
        now: retention_until - tick,
    };
    check_qualification(database, query, Some(registered_id), "采集下限等值应可用").await?;
    check_qualification(
        database,
        ValidatedTenantDataBackup {
            not_before: captured_at + tick,
            ..query
        },
        None,
        "备份采集时间早于下限一微秒应排除",
    )
    .await?;
    check_qualification(
        database,
        ValidatedTenantDataBackup {
            now: retention_until,
            ..query
        },
        None,
        "到达过期时间的备份点应排除",
    )
    .await?;

    let without_expiry = TenantDataRepository
        .insert_backup(
            database,
            RegisterTenantDataBackupPoint {
                id: next_id().map_err(|error| error.to_string())?,
                scope: "shard".into(),
                tenant_id: None,
                target_key: "backup-without-expiry".into(),
                placement_generation: None,
                schema_fingerprint: backup.manifest.tenant_schema_fingerprint.clone(),
                provider_ref: "backup-test:without-expiry".into(),
                captured_at,
                checksum: Some(backup.manifest_hash.clone()),
                validation_status: "valid".into(),
                validation_detail: None,
                retention_until,
                expires_at: None,
                created_by: None,
                now: health_observation(backup.checked_at),
            },
        )
        .await
        .map_err(|error| error.to_string())?;
    check(
        without_expiry.captured_at == captured_at
            && without_expiry.captured_at.offset() == UtcOffset::UTC
            && without_expiry.expires_at.is_none()
            && without_expiry.last_restore_drill_at.is_none(),
        "带非零偏移的备份点应读回原 UTC 瞬时且保留空值",
    )?;
    let query = ValidatedTenantDataBackup {
        target_key: &without_expiry.target_key,
        now: retention_until,
        ..query
    };
    check_qualification(database, query, Some(without_expiry.id), "保留期等值应可用").await?;
    check_qualification(
        database,
        ValidatedTenantDataBackup {
            now: retention_until + tick,
            ..query
        },
        None,
        "超过保留期一微秒的备份点应排除",
    )
    .await
}

async fn check_qualification(
    database: &DatabaseConnection,
    query: ValidatedTenantDataBackup<'_>,
    expected_id: Option<i64>,
    message: &str,
) -> Result<(), String> {
    let actual = TenantDataRepository
        .validated_backup_for_destination(database, query)
        .await
        .map_err(|error| error.to_string())?;
    check(actual.map(|point| point.id) == expected_id, message)
}

pub(super) async fn check_drill_readback(
    database: &DatabaseConnection,
    expected: OffsetDateTime,
) -> Result<(), String> {
    let point = TenantDataRepository
        .backup_by_provider_ref(database, "backup-set:backup-integration:shared-control")
        .await
        .map_err(|error| error.to_string())?
        .ok_or("恢复演练的备份点不可读")?;
    let utc = point.last_restore_drill_at.ok_or("缺少演练完成时间")?;
    let record = TenantDataBackupPointRecord::try_from(point).map_err(|error| error.to_string())?;
    let expected = health_observation(expected);
    check(
        utc.offset() == UtcOffset::UTC
            && record.last_restore_drill_at.is_some_and(|timestamp| {
                timestamp.offset() == UtcOffset::UTC && timestamp == expected
            }),
        "演练时间通过备份点实体读回时发生变化",
    )
}
