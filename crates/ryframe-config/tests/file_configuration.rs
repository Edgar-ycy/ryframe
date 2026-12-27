mod support;

use ryframe_config::{AppConfig, Environment, JobWorkerMode, PasswordPolicyConfig};
use support::{Fixture, PRODUCTION};

#[test]
fn checked_in_single_configuration_is_directly_runnable() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    let config = AppConfig::load_default(&root).expect("仓库配置应可直接加载");
    assert_eq!(config.environment, Environment::Dev);
    assert_eq!(config.bootstrap.admin_password.as_deref(), Some("admin123"));
    assert_eq!(config.auth.password_policy, PasswordPolicyConfig::default());
    assert_eq!(config.database.primary.password, "123456");
    assert_eq!(config.object_storage.backend.as_str(), "local");
    assert_eq!(config.jobs.mode, JobWorkerMode::Embedded);
}

#[test]
fn ci_fixture_is_also_a_complete_single_file() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/fixtures/integration/app.toml");
    let table: toml::Table = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(table["scope_id"].as_str(), Some("ci-integration"));
    assert!(table.contains_key("database"));
    assert!(table.contains_key("redis"));
    assert!(table.contains_key("bootstrap"));
}

#[test]
fn production_uses_the_same_file_and_enforces_security_checks() {
    let fixture = Fixture::new();
    fixture.write(Environment::Prod, PRODUCTION);
    let config = fixture.load(Environment::Prod);
    assert_eq!(config.jobs.mode, JobWorkerMode::External);
    assert_eq!(
        config.redis.as_ref().unwrap().password,
        "production-redis-private"
    );
    let debug = format!("{config:?}");
    assert!(!debug.contains("private"));
    let fixture = Fixture::new();
    fixture.write(
        Environment::Prod,
        &PRODUCTION.replace(
            "production-jwt-secret-must-remain-private-123456789",
            "short-private",
        ),
    );
    assert!(fixture.error(Environment::Prod).contains("auth.jwt_secret"));
}

#[test]
fn bootstrap_admin_accepts_simple_password_while_new_passwords_are_configurable() {
    let fixture = Fixture::new();
    fixture.write(
        Environment::Dev,
        "[bootstrap]\nadmin_password = 'x'\n[auth.password_policy]\nmin_length = 1\nrequire_digit = true\n",
    );
    let config = fixture.load(Environment::Dev);
    assert_eq!(config.bootstrap.admin_password.as_deref(), Some("x"));
    assert_eq!(config.auth.password_policy.min_length, 1);
    assert!(config.auth.password_policy.require_digit);
}

#[test]
fn invalid_password_policy_is_rejected() {
    let fixture = Fixture::new();
    fixture.write(
        Environment::Dev,
        "[auth.password_policy]\nmin_length = 80\nmax_length = 72\n",
    );
    assert!(
        fixture
            .error(Environment::Dev)
            .contains("auth.password_policy")
    );
}

#[test]
fn isolated_callers_read_only_the_single_file_and_enforce_its_environment() {
    let fixture = Fixture::new();
    fixture.write(
        Environment::Test,
        "[bootstrap]\nadmin_password = 'single-file-password'",
    );
    std::fs::write(
        fixture.directory.join("app.test.toml"),
        "[bootstrap]\nadmin_password = 'overlay-must-not-be-read'\n",
    )
    .unwrap();

    let config = AppConfig::load(&fixture.directory, Environment::Test).unwrap();
    assert_eq!(config.environment, Environment::Test);
    assert_eq!(
        config.bootstrap.admin_password.as_deref(),
        Some("single-file-password")
    );
    assert!(
        AppConfig::load(&fixture.directory, Environment::Dev)
            .unwrap_err()
            .to_string()
            .contains("environment 与所选运行模式不一致")
    );
}

#[test]
fn environment_is_required_in_the_single_file() {
    let fixture = Fixture::new();
    let mut table: toml::Table = toml::from_str(include_str!("../../../config/app.toml")).unwrap();
    table.remove("environment");
    std::fs::write(
        fixture.directory.join("app.toml"),
        toml::to_string(&table).unwrap(),
    )
    .unwrap();

    assert!(
        AppConfig::load_default(&fixture.directory)
            .unwrap_err()
            .to_string()
            .contains("缺少根字段 environment")
    );
}

#[test]
fn environment_specific_file_is_not_a_configuration_source() {
    let fixture = Fixture::new();
    let source = std::fs::read_to_string(fixture.directory.join("app.toml")).unwrap();
    std::fs::remove_file(fixture.directory.join("app.toml")).unwrap();
    std::fs::write(fixture.directory.join("app.test.toml"), source).unwrap();

    assert!(
        AppConfig::load_default(&fixture.directory)
            .unwrap_err()
            .to_string()
            .contains("app.toml")
    );
}
