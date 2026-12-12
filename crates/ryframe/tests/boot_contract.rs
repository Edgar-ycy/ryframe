use ryframe_api::session_security::SessionRevocation;
use ryframe_application::ports::auth::RefreshSessionRevocation as ApplicationSessionRevocation;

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
