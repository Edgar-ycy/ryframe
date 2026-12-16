use super::*;
use serde_json::json;

#[test]
fn registered_environment_retains_recorded_names_and_rejects_invalid_values() {
    let path = if cfg!(windows) { "Path" } else { "PATH" };
    let values = environment_values(&json!({
        (path): "recorded search path",
        "CARGO_ENCODED_RUSTFLAGS": "-C\u{1f}opt-level=2",
    }))
    .unwrap();
    assert_eq!(entry(&values, "PATH"), Some("recorded search path"));
    assert!(values.contains_key(path));
    for invalid in [
        json!({"APP_SECRET": "private"}),
        json!({"CC_=bad": "private"}),
        json!({"RUSTC": true}),
        json!({"PATH": "\0private"}),
    ] {
        let error = environment_values(&invalid).unwrap_err();
        assert!(!error.to_string().contains("private"));
    }
}

#[cfg(windows)]
#[test]
fn case_aliases_are_rejected_before_windows_tool_lookup() {
    assert!(environment_values(&json!({"PATH": "first", "Path": "second"})).is_err());
    assert!(environment_values(&json!({"RUSTC": "first", "rustc": "second"})).is_err());
}

#[test]
fn first_path_executable_cannot_be_replaced_by_later_matching_bytes() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let name = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    let first_cargo = first.join(name);
    let second_cargo = second.join(name);
    for path in [&first_cargo, &second_cargo] {
        fs::write(path, b"same executable bytes").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let path = env::join_paths([root.path().join("absent"), first, second]).unwrap();
    let selected = first_executable(root.path(), path.to_str().unwrap(), "cargo").unwrap();
    assert_eq!(selected, first_cargo);
    assert!(same_executable(&selected, &first_cargo).is_ok());
    assert!(same_executable(&selected, &second_cargo).is_err());
}

#[test]
fn malformed_private_document_fails_without_echoing_duplicate_variable_name() {
    let root = tempfile::tempdir().unwrap();
    let local = root.path().join(".local-tests");
    fs::create_dir(&local).unwrap();
    let path = local.join("build-environment.json");
    fs::write(
        &path,
        br#"{"private-name":"private-value","private-name":1}"#,
    )
    .unwrap();
    let error = verify_registered(root.path(), &path, "fixture", &Value::Null, &Value::Null)
        .unwrap_err()
        .to_string();
    assert!(error.contains("严格 UTF-8 JSON"));
    assert!(!error.contains("private"));
}

#[cfg(windows)]
#[test]
fn held_environment_rechecks_tools_versions_and_configuration() -> Result<()> {
    use crate::recovery::clone::native::resources::common;
    use std::cell::Cell;

    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let local = root.join(".local-tests");
    let first = root.join("first");
    let bin = root.join("bin");
    let config = root.join("config");
    for path in [&local, &first, &bin, &config] {
        fs::create_dir(path)?;
    }
    let settings = config.join("tools.toml");
    fs::write(&settings, "[verification]\nbuild_jobs=2\n")?;
    let cargo = bin.join("cargo.exe");
    let rustc = bin.join("rustc.exe");
    fs::write(&cargo, b"cargo")?;
    fs::write(&rustc, b"rustc")?;
    let receipt = local.join("receipt.json");
    let environment = local.join("environment.json");
    let search = env::join_paths([&first, &bin])?.into_string().unwrap();
    let head = "1".repeat(40);
    let compiler = "rustc fixture\nhost: fixture";
    for override_enabled in [false, true] {
        let mut values = BTreeMap::from([("PATH".to_owned(), search.clone())]);
        let override_binding = if override_enabled {
            values.insert("RUSTC".to_owned(), "rustc".to_owned());
            common::binding(&rustc)?
        } else {
            Value::Null
        };
        let context = from_inputs("cargo fixture", compiler, &values, 2)?;
        fs::write(&receipt, serde_json::to_vec(&json!({"build": context}))?)?;
        let build = common::binding(&receipt)?;
        let mut registration = json!({
            "format_version":1, "kind":"restore-backend-build-environment",
            "execution_root":root, "execution_commit":head, "backend_build":build,
            "environment":values, "cargo":common::binding(&cargo)?,
            "path_rustc":common::binding(&rustc)?, "override_rustc":override_binding
        });
        fs::write(&environment, serde_json::to_vec(&registration)?)?;
        let binding = common::binding(&environment)?;
        assert!(HeldEnvironment::bind(root, &binding, "other", &build).is_err());
        let held = HeldEnvironment::bind(root, &binding, &head, &build)?;
        for file in [&environment, &receipt, &cargo, &rustc, &settings] {
            assert!(fs::OpenOptions::new().write(true).open(file).is_err());
        }
        for _ in 0..2 {
            let calls = Cell::new(0);
            held.registered
                .verify_live(root, &held.context, |cwd, tool, env, name, flag| {
                    assert_eq!(cwd, root);
                    assert_eq!(env, &values);
                    let index = calls.get();
                    calls.set(index + 1);
                    if index == 0 {
                        assert_eq!((name, flag), ("cargo", "-V"));
                        assert_eq!(tool.path, cargo);
                        Ok("cargo fixture".into())
                    } else {
                        assert_eq!((name, flag), ("rustc", "-vV"));
                        assert_eq!(tool.path, rustc);
                        Ok(compiler.into())
                    }
                })?;
            assert_eq!(calls.get(), if override_enabled { 3 } else { 2 });
        }
        let drift = held
            .registered
            .verify_live(root, &held.context, |_, _, _, _, _| Ok("changed".into()));
        assert!(drift.is_err());
        let shadow = first.join("cargo.exe");
        fs::copy(&cargo, &shadow)?;
        let error = held.checkpoint().unwrap_err();
        assert!(error.to_string().contains("选择的工具"));
        fs::remove_file(shadow)?;
        let overlay = local.join("tools.toml");
        fs::write(&overlay, "[verification]\nbuild_jobs=3\n")?;
        assert!(held.checkpoint().unwrap_err().to_string().contains("缺省"));
        fs::remove_file(overlay)?;
        held.check()?;
        drop(held);
        let key = if override_enabled {
            "override_rustc"
        } else {
            "cargo"
        };
        registration[key]["sha256"] = json!("0".repeat(64));
        fs::write(&environment, serde_json::to_vec(&registration)?)?;
        assert!(HeldEnvironment::bind(root, &binding, &head, &build).is_err());
        let changed = common::binding(&environment)?;
        assert!(HeldEnvironment::bind(root, &changed, &head, &build).is_err());
    }
    Ok(())
}
