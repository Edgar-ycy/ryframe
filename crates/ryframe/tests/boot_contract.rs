use std::io::{Cursor, Write};

use ryframe_adapters::storage::StorageError;
use ryframe_api::session_security::SessionRevocation;
use ryframe_application::ports::{
    auth::RefreshSessionRevocation as ApplicationSessionRevocation, files::ArtifactStoreErrorKind,
    spreadsheet::SpreadsheetRow,
};
use ryframe_kernel::AppError;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[path = "boot_contract/access_catalog_contract.rs"]
mod access_catalog_contract;
#[path = "boot_contract/configuration_fixture.rs"]
mod configuration_fixture;
#[path = "boot_contract/healthcheck_contract.rs"]
mod healthcheck_contract;
#[path = "boot_contract/logging_file_contract.rs"]
mod logging_file_contract;
#[path = "boot_contract/probe_startup_contract.rs"]
mod probe_startup_contract;

mod file_content {
    use ryframe::boot::file_content::*;

    use ryframe_kernel::AppError;

    #[tokio::test]
    async fn preserves_valid_text_without_compression() {
        let processed = processor()
            .process("note.txt".into(), b"hello".to_vec(), false)
            .await
            .expect("合法文本应完成处理");

        assert_eq!(processed.original_name, "note.txt");
        assert_eq!(processed.file_name, "note.txt");
        assert_eq!(processed.data, b"hello");
        assert_eq!(processed.content_type, "text/plain");
    }

    #[tokio::test]
    async fn rejects_content_that_does_not_match_extension() {
        let result = processor()
            .process("image.png".into(), b"not-a-png".to_vec(), false)
            .await;

        assert!(matches!(result, Err(AppError::Validation(_))));
    }
}

mod artifact_store {
    use super::*;
    use ryframe::boot::artifact_store::*;

    #[test]
    fn storage_errors_are_mapped_to_stable_application_kinds() {
        let not_found = map_storage_error(StorageError::Service {
            operation: "GET",
            status: 404,
            message: "missing".into(),
        });
        let unavailable = map_storage_error(StorageError::Service {
            operation: "PUT",
            status: 503,
            message: "busy".into(),
        });
        let misconfigured = map_storage_error(StorageError::Unsupported("operation".into()));

        assert_eq!(not_found.kind(), ArtifactStoreErrorKind::NotFound);
        assert_eq!(unavailable.kind(), ArtifactStoreErrorKind::Unavailable);
        assert_eq!(misconfigured.kind(), ArtifactStoreErrorKind::Misconfigured);
    }
}

mod message_listener {
    use ryframe::boot::message_listener::*;

    #[test]
    fn scoped_channels_are_classified_by_their_physical_names() {
        let authorization = "ryframe:test:authorization";
        let message = "ryframe:test:message";

        assert_eq!(
            classify_channel(authorization, authorization, message),
            Some(WakeupKind::AuthorizationChanged)
        );
        assert_eq!(
            classify_channel(message, authorization, message),
            Some(WakeupKind::Message)
        );
        assert_eq!(
            classify_channel("ryframe:other", authorization, message),
            None
        );
    }
}

mod session_security {
    use super::*;
    use ryframe::boot::session_security::*;

    #[test]
    fn session_revocation_mapping_is_complete() {
        assert_eq!(
            map_session_revocation(ApplicationSessionRevocation::Revoked),
            SessionRevocation::Revoked
        );
        assert_eq!(
            map_session_revocation(ApplicationSessionRevocation::AlreadyRevoked),
            SessionRevocation::AlreadyRevoked
        );
        assert_eq!(
            map_session_revocation(ApplicationSessionRevocation::NotFoundOrForeign),
            SessionRevocation::NotFoundOrForeign
        );
    }
}

mod spreadsheet {
    use super::*;
    use ryframe::boot::spreadsheet::*;

    use ryframe_kernel::AppError;

    #[test]
    fn creates_streaming_artifact_without_buffering_rows() {
        let mut writer = writer_factory()
            .create("测试", &[("id", "编号")])
            .expect("应创建表格写入器");
        let mut rows = std::iter::empty::<SpreadsheetRow>();
        let progress = writer.append_rows(&mut rows).expect("空批次应可写入");
        assert_eq!(progress.total_rows, 0);

        let artifact = writer.finish().expect("应生成表格制品");
        assert!(artifact.path().is_file());
        assert!(artifact.size() > 0);
        assert_eq!(artifact.sha256().len(), 64);
        assert_eq!(artifact.data_rows(), 0);
    }

    #[tokio::test]
    async fn rejects_invalid_xlsx_source() {
        let error = document_processor()
            .validate_source(b"not-an-xlsx".to_vec(), &[("username", "用户名")])
            .await
            .expect_err("无效 XLSX 必须在上传前被拒绝");
        assert!(matches!(error, AppError::Validation(_)));
    }

    #[tokio::test]
    async fn exports_and_reads_typed_rows_through_document_port() {
        let mut row = SpreadsheetRow::Object(Default::default());
        let SpreadsheetRow::Object(fields) = &mut row else {
            unreachable!("测试行必须是对象")
        };
        fields.insert("id".into(), SpreadsheetRow::String("42".into()));
        let processor = document_processor();
        let bytes = processor
            .export_rows(vec![row], "测试", &[("id", "编号")])
            .await
            .expect("应生成测试表格");
        let rows = processor
            .read_rows(bytes, &[("id", "编号")])
            .await
            .expect("应读回测试表格");

        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]
                .value
                .as_ref()
                .expect("测试行应有效")
                .get("编号")
                .and_then(SpreadsheetRow::as_str),
            Some("42")
        );
    }
}

mod tenant_config_archive {
    use super::*;
    use ryframe::boot::tenant_config_archive::*;

    #[test]
    fn controlled_archive_round_trip() {
        let codec = codec();
        let data = codec
            .build(
                "manifest.json",
                br#"{"schema":"v1"}"#,
                "resources.json",
                br#"{"items":[]}"#,
                4096,
            )
            .expect("受控归档应可生成");

        let contents = codec
            .parse(&data, "manifest.json", "resources.json", 4096, 100)
            .expect("受控归档应可解析");

        assert_eq!(contents.manifest, br#"{"schema":"v1"}"#);
        assert_eq!(contents.resources, br#"{"items":[]}"#);
    }

    #[test]
    fn archive_with_unexpected_entry_is_rejected() {
        for (entries, expected_reason) in [
            (
                &["manifest.json", "resources.json", "unexpected.json"][..],
                "配置包只能包含 manifest.json 和 resources.json",
            ),
            (
                &["manifest.json", "unexpected.json"][..],
                "配置包包含未允许的文件或非法文件名",
            ),
        ] {
            let cursor = Cursor::new(Vec::new());
            let mut archive = ZipWriter::new(cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for entry in entries {
                archive.start_file(*entry, options).unwrap();
                archive.write_all(b"{}").unwrap();
            }
            let data = archive.finish().unwrap().into_inner();

            let error = codec()
                .parse(&data, "manifest.json", "resources.json", 4096, 100)
                .expect_err("额外文件必须被拒绝");
            match error {
                AppError::Validation(reason) => assert_eq!(reason, expected_reason),
                other => panic!("归档约束必须返回校验错误：{other}"),
            }
        }
    }
}

mod service_domains {
    fn service_fields<'a>(source: &'a str, name: &str) -> Vec<&'a str> {
        let marker = format!("pub struct {name} {{");
        let body = source
            .split_once(&marker)
            .unwrap_or_else(|| panic!("应声明 {name}"))
            .1
            .split_once('}')
            .expect("服务分组结构应闭合")
            .0;
        body.lines()
            .filter_map(|line| line.trim().strip_prefix("pub "))
            .filter_map(|line| line.split_once(':').map(|(field, _)| field))
            .collect()
    }

    #[test]
    fn api_services_follow_application_domains() {
        let source = include_str!("../../ryframe-api/src/state.rs");
        assert_eq!(
            service_fields(source, "IdentityServices"),
            [
                "auth",
                "user",
                "role",
                "permission",
                "menu",
                "dept",
                "user_import",
                "profile",
                "captcha",
                "websocket_ticket",
            ]
        );
        assert_eq!(
            service_fields(source, "PlatformServices"),
            [
                "tenant",
                "product",
                "tenant_data",
                "tenant_usage",
                "tenant_config_transfer",
                "tenant_data_migration",
                "authorization_diagnostic",
            ]
        );
        assert_eq!(
            service_fields(source, "ContentServices"),
            ["generated", "config", "dict", "file"]
        );
        assert_eq!(
            service_fields(source, "OperationsServices"),
            [
                "message",
                "online_user",
                "export",
                "oper_log",
                "audit_outbox",
                "job_queue",
                "job_schedules",
                "data_retention",
                "overview",
                "login_info",
            ]
        );
    }
}
