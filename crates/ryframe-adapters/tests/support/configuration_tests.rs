use super::configuration::{Captured, Configuration, OwnedConfiguration, files};
use std::{fs, path::Path};

#[path = "../../../../xtask/src/ci/integration_configuration/test_fixture.rs"]
mod fixture;
use fixture::{BASE, SECRET, fixture, source};

fn safe(error: &str, path: &Path) {
    assert!(
        error.contains(path.to_string_lossy().as_ref()),
        "诊断缺少相关路径：{error}"
    );
    assert!(!error.contains(SECRET), "诊断泄露凭据");
    assert!(error.contains("请") || error.contains("处理="), "{error}");
}

#[test]
fn missing_directory_skips_but_existing_invalid_input_fails() {
    let scope = fixture();
    let missing = scope.path().join("missing");
    assert!(!files::directory_available(&missing).unwrap());
    fs::create_dir(&missing).unwrap();
    let error = Configuration::from_directory(scope.path(), &missing, "missing", false)
        .err()
        .unwrap();
    safe(&error, &missing.join("app.toml"));
    fs::write(
        missing.join("app.toml"),
        format!("password = '{SECRET}'\n[broken"),
    )
    .unwrap();
    let error = Configuration::from_directory(scope.path(), &missing, "invalid", false)
        .err()
        .unwrap();
    safe(&error, &missing.join("app.toml"));
    assert!(
        error.contains("TOML") && error.contains("byte/span="),
        "{error}"
    );
    fs::remove_file(missing.join("app.toml")).unwrap();
    fs::create_dir(missing.join("app.toml")).unwrap();
    assert!(Captured::load(&missing, false).is_err());
}

#[test]
fn typed_fields_size_limit_and_io_diagnostics_fail_without_secret_values() {
    let scope = fixture();
    let source = source(scope.path(), true);
    let selected = source.join("app.toml");
    fs::write(
        &selected,
        BASE.replace("port = 16379", &format!("port = '{SECRET}'")),
    )
    .unwrap();
    let error = Captured::load(&source, false).err().unwrap();
    safe(&error, &selected);
    assert!(error.contains("port"), "{error}");

    fs::write(&selected, BASE).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&selected).unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    drop(file);
    let error = Captured::load(&source, false).err().unwrap();
    safe(&error, &selected);
    assert!(error.contains("16MiB"), "{error}");
    let error = files::io_error(
        &selected,
        "离线权限诊断",
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, SECRET),
    );
    safe(&error, &selected);
    assert!(error.contains("PermissionDenied") && error.contains("rawcode=None"));
}

#[test]
fn derived_single_file_changes_only_scope_and_preserves_redis_and_tls() {
    let scope = fixture();
    let source = source(scope.path(), true);
    let mut table: toml::Table = toml::from_str(BASE).unwrap();
    let mut redis = toml::Table::new();
    redis.insert("tls".into(), true.into());
    for field in ["tls_ca", "tls_client_cert", "tls_client_key"] {
        let path = scope.path().join(format!("{field}.pem"));
        fs::write(&path, format!("isolated-{field}-bytes")).unwrap();
        redis.insert(field.into(), path.to_string_lossy().into_owned().into());
    }
    let section = table
        .get_mut("redis")
        .and_then(toml::Value::as_table_mut)
        .unwrap();
    section.extend(redis);
    fs::write(source.join("app.toml"), toml::to_string(&table).unwrap()).unwrap();

    let captured = Captured::load(&source, false).unwrap();
    let mut selected = captured.selected.clone();
    selected.insert("scope_id".into(), "derived-scope".into());
    captured.derived_files(&selected).unwrap();
    let first = Configuration::from_directory(scope.path(), &source, "parallel", false).unwrap();
    let second = Configuration::from_directory(scope.path(), &source, "parallel", false).unwrap();
    let left = first.app.redis.as_ref().unwrap();
    let right = captured.app.redis.as_ref().unwrap();
    assert_ne!(
        left.namespace(),
        second.app.redis.as_ref().unwrap().namespace()
    );
    assert_ne!(left.namespace(), right.namespace());
    assert!(left.password == right.password && left.host == right.host && left.port == right.port);
    assert!(
        left.tls_ca == right.tls_ca
            && left.tls_client_cert == right.tls_client_cert
            && left.tls_client_key == right.tls_client_key
    );
    let target = &first.owned.as_ref().unwrap().directory;
    let target_bytes = files::read_required(&target.join("app.toml"))
        .unwrap()
        .bytes;
    let mut derived: toml::Table = files::parse(&target_bytes, target).unwrap();
    assert_eq!(
        derived.remove("scope_id").unwrap().as_str(),
        Some(first.app.scope_id.as_str())
    );
    assert_eq!(derived["redis"], captured.selected["redis"]);
    assert_eq!(derived["database"], captured.selected["database"]);
    assert_eq!(derived["environment"], captured.selected["environment"]);
    captured.verify().unwrap();
    let first_container = first.container.as_ref().unwrap().path().to_owned();
    drop((first, second));
    assert!(!first_container.exists());
    captured.verify().unwrap();
}

#[test]
fn source_drift_is_rejected_without_recapture() {
    let scope = fixture();
    let source = source(scope.path(), true);
    let captured = Captured::load(&source, false).unwrap();
    fs::write(
        source.join("app.toml"),
        BASE.replace("service-fixture", "service-changed"),
    )
    .unwrap();
    let error = captured.verify().unwrap_err();
    safe(&error, &source.join("app.toml"));
    assert!(error.contains("漂移"));
}

#[test]
fn owned_directory_never_overwrites_or_deletes_foreign_or_changed_files() {
    let scope = fixture();
    let destination = scope.path().join("owned");
    fs::create_dir(&destination).unwrap();
    let foreign = destination.join("app.toml");
    fs::write(&foreign, SECRET).unwrap();
    let files =
        std::collections::BTreeMap::from([("app.toml".into(), b"scope_id='test'".to_vec())]);
    let error = OwnedConfiguration::create(&destination, &files)
        .err()
        .unwrap();
    safe(&error, &destination);
    assert!(fs::read(&foreign).unwrap() == SECRET.as_bytes());
    fs::remove_file(&foreign).unwrap();
    fs::remove_dir(&destination).unwrap();
    let owned = OwnedConfiguration::create(&destination, &files).unwrap();
    let foreign = destination.join("foreign.txt");
    fs::write(&foreign, SECRET).unwrap();
    assert!(owned.remove().is_err());
    assert!(foreign.exists() && destination.join("app.toml").exists());
    fs::remove_file(&foreign).unwrap();
    let changed = scope.path().join("changed");
    let owned = OwnedConfiguration::create(&changed, &files).unwrap();
    fs::write(changed.join("app.toml"), SECRET).unwrap();
    assert!(owned.remove().is_err());
    assert!(fs::read(changed.join("app.toml")).unwrap() == SECRET.as_bytes());
}

#[test]
fn https_metadata_is_strict_and_ca_is_captured_with_identity() {
    let scope = fixture();
    let source = source(scope.path(), true);
    let path = source.join("test.toml");
    fs::write(&path, format!("unknown='{SECRET}'")).unwrap();
    let error = Captured::load(&source, true).err().unwrap();
    safe(&error, &path);
    let ca = scope.path().join("ca.pem");
    fs::write(&ca, b"ca-fixture").unwrap();
    fs::write(
        &path,
        format!("ca_certificate={}\n", serde_json::to_string(&ca).unwrap()),
    )
    .unwrap();
    let snapshot = Configuration::from_directory(scope.path(), &source, "https", true).unwrap();
    assert_eq!(snapshot.ca().unwrap(), b"ca-fixture");
    drop(snapshot);
    let captured = Captured::load(&source, true).unwrap();
    fs::write(&ca, b"different-ca").unwrap();
    let error = captured.verify().unwrap_err();
    safe(&error, &ca);
}

#[cfg(any(unix, windows))]
#[test]
fn linked_sources_and_files_are_rejected() {
    let scope = fixture();
    let source = source(scope.path(), true);
    let alias = scope.path().join("alias");
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(&source, &alias);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_dir(&source, &alias);
    result.expect("必须启用本地符号链接权限，链接场景不能静默跳过");
    assert!(Captured::load(&alias, false).is_err());

    let selected = source.join("app.toml");
    let backup = scope.path().join("backup.toml");
    fs::rename(&selected, &backup).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&backup, &selected).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&backup, &selected).unwrap();
    assert!(Captured::load(&source, false).is_err());
}
