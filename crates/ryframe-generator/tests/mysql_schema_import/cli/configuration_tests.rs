use super::*;
use ryframe_config::{AppConfig, DbConnection};

const SECRET: &str = "offline-shared-password-do-not-echo";
const BASE: &str = r#"environment = "test"
snowflake_worker_id = 1
scope_id = "mysql-cli-shared"
[app]
name = "mysql-cli-offline"
host = "127.0.0.1"
port = 8080
[database.primary]
host = "localhost"
port = 13306
database = "original_schema"
username = "shared_user"
password = "offline-shared-password-do-not-echo"
max_connections = 7
min_connections = 1
acquire_timeout_secs = 11
idle_timeout_secs = 12
max_lifetime_secs = 13
connect_timeout_secs = 14
tls_mode = "verify_identity"
tls_ca = "shared-ca.pem"
tls_client_cert = "shared-cert.pem"
tls_client_key = "shared-key.pem"
[auth]
jwt_secret = "mysql-cli-offline-jwt-secret-long-enough"
access_token_expire = "1h"
refresh_token_expire = "168h"
[logger]
level = "info"
format = "text"
output = "stdout"
retention_days = 7
[jobs]
mode = "external"
health_port = 9091
[object_storage]
backend = "local"
local_base_dir = "must-not-create-storage"
"#;

fn fixture() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|root| root.join("architecture/crate-boundaries.toml").is_file())
        .unwrap()
        .join(".local-tests/mysql-cli-configuration-offline");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn write_source(parent: &Path, base: &str) -> PathBuf {
    let directory = parent.join("shared");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("app.toml"), base).unwrap();
    directory
}

fn equal_connection_except_schema(left: &DbConnection, right: &DbConnection) -> bool {
    left.host == right.host
        && left.port == right.port
        && left.username == right.username
        && left.password == right.password
        && left.max_connections == right.max_connections
        && left.min_connections == right.min_connections
        && left.acquire_timeout_secs == right.acquire_timeout_secs
        && left.idle_timeout_secs == right.idle_timeout_secs
        && left.max_lifetime_secs == right.max_lifetime_secs
        && left.connect_timeout_secs == right.connect_timeout_secs
        && left.tls_mode == right.tls_mode
        && left.tls_ca == right.tls_ca
        && left.tls_client_cert == right.tls_client_cert
        && left.tls_client_key == right.tls_client_key
}

fn require_diagnostic(error: &str, path: &Path, stage: &str) {
    assert!(error.contains(stage), "{error}");
    assert!(error.contains(path.to_string_lossy().as_ref()), "{error}");
    assert!(
        error.contains("阶段=")
            && error.contains("路径=")
            && error.contains("原因=")
            && error.contains("处理="),
        "{error}"
    );
    assert!(!error.contains(SECRET), "{error}");
}

#[test]
fn single_source_is_prepared_in_workspace_config_and_only_changes_schema() {
    let scope = fixture();
    let shared = write_source(scope.path(), BASE);
    let original = fs::read(shared.join("app.toml")).unwrap();
    let root = scope.path().join("workspace");
    fs::create_dir(&root).unwrap();

    let captured = CapturedConfiguration::capture(&shared).unwrap();
    captured.verify().unwrap();
    let prepared = captured.prepare(&root, "actual_fixture_schema").unwrap();

    assert_eq!(prepared.directory, root.join("config"));
    assert_eq!(
        fs::read(shared.join("app.toml")).unwrap(),
        original,
        "共享源不得被派生配置修改"
    );
    assert_eq!(fs::read_dir(&prepared.directory).unwrap().count(), 1);
    let loaded = AppConfig::load_default(prepared.directory().unwrap()).unwrap();
    let expected = AppConfig::load_default(&shared).unwrap();
    assert_eq!(loaded.database.primary.database, "actual_fixture_schema");
    assert!(equal_connection_except_schema(
        &loaded.database.primary,
        &expected.database.primary
    ));
    prepared.verify().unwrap();

    fs::write(prepared.directory.join("app.toml"), "changed").unwrap();
    let error = prepared.verify().unwrap_err();
    require_diagnostic(
        &error,
        &prepared.directory.join("app.toml"),
        "复核私有配置文件",
    );
}

#[test]
fn missing_non_file_malformed_and_drifted_sources_are_rejected_safely() {
    let scope = fixture();
    let source = scope.path().join("shared");
    fs::create_dir(&source).unwrap();
    let path = source.join("app.toml");
    let error = CapturedConfiguration::capture(&source).err().unwrap();
    require_diagnostic(&error, &path, "捕获共享源/app.toml/读取前元数据");

    fs::create_dir(&path).unwrap();
    let error = CapturedConfiguration::capture(&source).err().unwrap();
    require_diagnostic(&error, &path, "捕获共享源/app.toml");
    fs::remove_dir(&path).unwrap();

    fs::write(&path, format!("password = \"{SECRET}\"\n[broken")).unwrap();
    let error = CapturedConfiguration::capture(&source).err().unwrap();
    require_diagnostic(&error, &path, "解析共享配置/TOML");

    fs::write(&path, BASE).unwrap();
    let captured = CapturedConfiguration::capture(&source).unwrap();
    fs::write(&path, BASE.replace("mysql-cli-shared", "mysql-cli-drifted")).unwrap();
    let error = captured.verify().unwrap_err();
    require_diagnostic(&error, &path, "复核共享源文件");
}

#[test]
fn schema_derivation_reports_malformed_sections_without_echoing_values() {
    let scope = fixture();
    let shared = scope.path().join("shared");
    fs::create_dir(&shared).unwrap();
    let mut invalid: toml::Table = toml::from_str(BASE).unwrap();
    invalid.insert(
        "database".into(),
        toml::Value::String("private-not-a-table".into()),
    );
    fs::write(shared.join("app.toml"), toml::to_string(&invalid).unwrap()).unwrap();
    let root = scope.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let error = CapturedConfiguration::capture(&shared)
        .unwrap()
        .prepare(&root, "fixture_schema")
        .err()
        .unwrap();
    assert!(error.contains("database"), "{error}");
    assert!(error.contains("TOML 表"), "{error}");
    assert!(!error.contains("private-not-a-table"), "{error}");
    assert!(!error.contains(SECRET), "{error}");
}
