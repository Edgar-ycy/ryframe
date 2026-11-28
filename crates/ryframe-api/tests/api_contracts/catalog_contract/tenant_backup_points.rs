use ryframe_application::ports::tenant_data::TenantDataBackupPointRecord;
use time::OffsetDateTime;

fn record(epoch: OffsetDateTime) -> TenantDataBackupPointRecord {
    TenantDataBackupPointRecord {
        id: 42,
        scope: "tenant".into(),
        tenant_id: Some("tenant-a".into()),
        target_key: "target-a".into(),
        placement_generation: Some(9),
        schema_fingerprint: "schema-a".into(),
        provider_ref: "private-provider-reference".into(),
        captured_at: epoch,
        checksum: Some("checksum-a".into()),
        validation_status: "valid".into(),
        validation_detail: Some("private-validation-detail".into()),
        retention_until: epoch,
        expires_at: None,
        last_restore_drill_at: None,
        created_by: Some(7),
        created_at: epoch,
        updated_at: epoch,
    }
}

#[test]
fn tenant_backup_points_preserve_utc_precision_nullability_and_schema() {
    use ryframe_api::dto::tenant_data_dto::BackupPointView;
    use ryframe_application::system::platform::BackupPointView as ServiceBackupPoint;
    use ryframe_kernel::AppError;
    use serde_json::{Value, from_str, json, to_string, to_value};
    use time::{
        OffsetDateTime, PrimitiveDateTime, UtcOffset,
        macros::{datetime, offset},
    };

    let epoch = OffsetDateTime::UNIX_EPOCH;
    let mut record = record(epoch);
    for (nanoseconds, fraction) in [
        (0, ""),
        (120_000_000, ".120"),
        (123_400_000, ".123400"),
        (123_456_700, ".123456700"),
    ] {
        let with_fraction = |value: OffsetDateTime| {
            value
                .replace_nanosecond(nanoseconds)
                .unwrap()
                .to_offset(offset!(+05:30))
        };
        record.captured_at = with_fraction(datetime!(1969-12-31 23:59:59 UTC));
        record.retention_until = with_fraction(datetime!(1970-01-01 00:00:02 UTC));
        record.expires_at = Some(with_fraction(datetime!(1970-01-01 00:00:03 UTC)));
        record.last_restore_drill_at = Some(with_fraction(epoch));
        let expected = json!({
            "id": "42",
            "scope": "tenant",
            "tenant_id": "tenant-a",
            "target_key": "target-a",
            "placement_generation": "9",
            "schema_fingerprint": "schema-a",
            "captured_at": format!("1969-12-31T23:59:59{fraction}Z"),
            "checksum": "checksum-a",
            "validation_status": "valid",
            "retention_until": format!("1970-01-01T00:00:02{fraction}Z"),
            "expires_at": format!("1970-01-01T00:00:03{fraction}Z"),
            "last_restore_drill_at": format!("1970-01-01T00:00:00{fraction}Z"),
        });
        let service = ServiceBackupPoint::try_from(record.clone()).unwrap();
        assert!(
            [service.captured_at, service.retention_until]
                .into_iter()
                .chain(service.expires_at)
                .chain(service.last_restore_drill_at)
                .all(|timestamp| timestamp.offset() == UtcOffset::UTC)
        );
        for payload in [
            to_string(&service).unwrap(),
            to_string(&BackupPointView::try_from(service).unwrap()).unwrap(),
        ] {
            let response: Value = from_str(&payload).unwrap();
            assert_eq!(response, expected);
            assert!(response.get("provider_ref").is_none());
            assert!(response.get("validation_detail").is_none());
        }
    }

    record.expires_at = None;
    record.last_restore_drill_at = None;
    let service = ServiceBackupPoint::try_from(record.clone()).unwrap();
    for response in [
        to_value(&service).unwrap(),
        to_value(BackupPointView::try_from(service).unwrap()).unwrap(),
    ] {
        assert_eq!(response.get("expires_at"), Some(&Value::Null));
        assert_eq!(response.get("last_restore_drill_at"), Some(&Value::Null));
    }

    super::assert_backup_point_time_schema();

    // 本地最大时间带负偏移时，换算 UTC 会超出可表示范围。
    record.last_restore_drill_at = Some(PrimitiveDateTime::MAX.assume_offset(offset!(-01:00)));
    assert!(matches!(
        ServiceBackupPoint::try_from(record),
        Err(AppError::Internal(message)) if message.contains("last_restore_drill_at")
    ));
}
