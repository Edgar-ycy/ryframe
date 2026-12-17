#[test]
fn prepare_requires_explicit_write_and_refuses_derived_fields() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut args = vec![
        "prepare".to_string(),
        "--request".into(),
        root.join("request.json").display().to_string(),
        "--write".into(),
    ];
    let parse = crate::devex::parse_command;
    assert!(matches!(
        parse(&args),
        Ok(crate::devex::DevexCommand::Prepare { .. })
    ));
    assert!(parse(&args[..3]).is_err());
    args.push("--write".into());
    assert!(parse(&args).is_err());
    args[2] = "relative.json".into();
    assert!(parse(&args[..4]).is_err());
    let (_, settings, mut bindings) = fixture();
    let fields = bindings.as_object_mut().unwrap();
    for key in [
        "metrics_token",
        "job_timings",
        "app_config_dir",
        "source_fingerprints",
    ] {
        fields.remove(key);
    }
    let request =
        json!({"schema_version":1,"settings":settings,"source_backend":root,"bindings":bindings});
    super::command::check_request(&request).unwrap();
    for key in [
        "metrics_token",
        "job_timings",
        "app_config_dir",
        "source_fingerprints",
        "identity_pools",
        "workloads",
        "import_samples",
    ] {
        let mut forged = request.clone();
        forged["bindings"][key] = json!("private-marker");
        let error = super::command::check_request(&forged).unwrap_err();
        assert!(!error.to_string().contains("private-marker"));
    }
}

#[test]
fn private_publication_is_exclusive_and_never_replaces_the_original() -> crate::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let directory = root.join(".local-tests/devex");
    std::fs::create_dir_all(&directory)?;
    let publish = super::publish::exclusive;
    let file = directory.join("runtime.json");
    let first = json!({"test":"private-marker"});
    publish(root, || {
        assert!(super::publish::exclusive(root, || panic!("并发入口不得构造配置")).is_err());
        Ok(first.clone())
    })?;
    let before = std::fs::read(&file)?;
    assert!(serde_json::from_slice::<Value>(&before)? == first);
    assert!(super::publish::exclusive(root, || panic!("不得覆盖已有配置")).is_err());
    assert!(std::fs::read(&file)? == before);
    assert_eq!(std::fs::read_dir(&directory)?.count(), 2);
    Ok(())
}

#[test]
fn private_publication_bootstraps_only_the_exact_directory_after_validation() -> crate::Result<()> {
    use super::publish::exclusive;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let boundary = root.join(".local-tests");
    let parent = boundary.join("devex");
    assert!(exclusive(root, || panic!("禁止创建上级目录")).is_err());
    assert!(!boundary.try_exists()?);
    std::fs::create_dir(&boundary)?;
    assert!(exclusive(root, || Err("输入未通过".into())).is_err());
    assert_eq!(std::fs::read_dir(&boundary)?.count(), 0);
    let first = json!({"test":"private-marker"});
    exclusive(root, || {
        assert!(!parent.try_exists()?);
        Ok(first.clone())
    })?;
    let file = parent.join("runtime.json");
    let original = std::fs::read(&file)?;
    assert!(serde_json::from_slice::<Value>(&original)? == first);
    assert!(exclusive(root, || panic!("禁止覆盖首份配置")).is_err());
    assert!(std::fs::read(file)? == original);
    Ok(())
}

#[test]
fn private_publication_rejects_active_bootstrap_and_late_directory() -> crate::Result<()> {
    use super::publish::exclusive;
    use crate::recovery::clone::native::lifecycle::lock::ProcessGuard;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let boundary = root.join(".local-tests");
    let parent = boundary.join("devex");
    std::fs::create_dir(&boundary)?;
    let guard = ProcessGuard::acquire_named(&boundary, "runtime-prepare.guard")?;
    assert!(exclusive(root, || panic!("不得进入并发准备")).is_err());
    assert!(!parent.try_exists()?);
    drop(guard);
    assert!(
        exclusive(root, || {
            std::fs::create_dir(&parent)?;
            std::fs::write(parent.join("existing"), b"keep")?;
            Ok(json!({}))
        })
        .is_err()
    );
    assert_eq!(std::fs::read_dir(&parent)?.count(), 1);
    assert_eq!(std::fs::read(parent.join("existing"))?, b"keep");
    let other = parent.join("existing");
    std::fs::hard_link(&other, parent.join("runtime-prepare.lock"))?;
    assert!(exclusive(root, || panic!("锁不得有额外硬链接")).is_err());
    assert_eq!(std::fs::read(other)?, b"keep");
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn private_publication_rejects_linked_devex() -> crate::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let boundary = root.join(".local-tests");
    let link = boundary.join("devex");
    let outside = root.join("outside");
    std::fs::create_dir(&boundary)?;
    std::fs::create_dir(&outside)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link)?;
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()?
            .success()
    );
    let result = super::publish::exclusive(root, || panic!("不得跟随目录链接"));
    #[cfg(windows)]
    std::fs::remove_dir(&link)?;
    assert!(result.is_err());
    assert_eq!(std::fs::read_dir(&outside)?.count(), 0);
    Ok(())
}

use super::project;
use serde_json::{Value, json};
use std::path::Path;

fn fixture() -> (Value, Value, Value) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("private-test");
    let proof = json!({"verified":{"sha256":"d".repeat(64)}});
    let mut identities = json!({
        "templates":(1..=10).map(|i|json!({
            "tenant_slot":format!("tenant-{i:02}"),
            "path":root.join(format!("template-tenant-{i:02}-test.xlsx")),
            "template_sha256":format!("{i:064x}")
        })).collect::<Vec<_>>(),
        "message_audience":(1..=10).map(|i|json!({"kind":"user","target_id":i.to_string()})).collect::<Vec<_>>(),
        "proof":proof
    });
    for name in ["tenants", "system"] {
        let mut slots = Vec::new();
        let mut users = Vec::new();
        let mut counts = json!({});
        let mut selections = json!({});
        for i in 1..=100 {
            let slot = if name == "system" {
                "system".to_owned()
            } else {
                format!("tenant-{:02}", (i - 1) % 10 + 1)
            };
            let count = counts[&slot].as_u64().unwrap_or(0) + 1;
            counts[&slot] = json!(count);
            if matches!(i, 10 | 50 | 100) {
                selections[i.to_string()] = counts.clone();
            }
            slots.push(json!({"tenant_slot":slot,"user_slot":format!("user-{i}"),"client_address":format!("198.18.1.{i}")}));
            users.push(json!({"tenant_id":slot,"username":format!("user-{i}"),"password":"private-marker"}));
        }
        identities["contract"][name] = json!({"slots":slots,"selections":selections,"roles_sha256":"b".repeat(64),
            "permissions_sha256":"c".repeat(64),"client_address_model":"fixed-benchmark-per-user"});
        identities["bindings"][name] = json!(users);
    }
    let settings = json!({
        "cycles":10,"timeout_ms":45678,"visitor_interval_ms":321,
        "environment_sha256":"b".repeat(64),
        "pacing":{"authority_sha256":"c".repeat(64),"operation_intervals_ms":{"post_auth_login":12250},
            "request_interval_ms":1000,"sample_prepare_wait_ms":60250}
    });
    let bindings = json!({
        "scope_id":"runtime-test","frontend_url":"http://127.0.0.1:4100/","api_url":"http://127.0.0.1:4101/",
        "metrics_urls":{"api":"http://127.0.0.1:4102/","worker":"http://127.0.0.1:4103/"},
        "database_metrics_urls":["http://127.0.0.1:4104/"],"metrics_token":"private-marker",
        "identity_source":{"backend":root,"plan":{"path":root.join("plan.json")},"proof":proof,
            "identity_state":root.join("state"),"dataset":{"sha256":"a".repeat(64)}},
        "app_config_dir":root,"pacing":{"login_budget_state":root.join("budget.json")},
        "job_timings":{"control":{"password":"private-marker"},"mysql_client":root.join("client"),"server_uuid":"test"},
        "provenance":{"environment_document":root.join("environment.md")},"source_fingerprints":{"backend":"test"}
    });
    (identities, settings, bindings)
}

#[test]
fn projection_checks_the_largest_import_before_publication() {
    let (identities, mut settings, bindings) = fixture();
    for cycles in [9_u64, 10, 100, 101, 65_546] {
        settings["cycles"] = json!(cycles);
        assert_eq!(
            project(&identities, "case-test", &settings, &bindings).is_ok(),
            (10..=100).contains(&cycles)
        );
    }
}

#[test]
fn projection_keeps_explicit_values_and_separates_private_bindings() {
    let (identities, settings, bindings) = fixture();
    let config = project(&identities, "case-test", &settings, &bindings).unwrap();
    let contract = &config["contract"];
    for field in ["cycles", "timeout_ms", "environment_sha256", "pacing"] {
        assert_eq!(contract[field], settings[field]);
    }
    assert_eq!(contract["homepage"]["visitor_interval_ms"], 321);
    assert_eq!(
        contract["dataset_sha256"],
        bindings["identity_source"]["dataset"]["sha256"]
    );
    for (key, value) in bindings.as_object().unwrap() {
        assert!(config["bindings"][key] == *value);
    }
    assert!(config["bindings"]["identity_pools"] == identities["bindings"]);
    assert_eq!(contract["identity_pools"], identities["contract"]);
    for marker in [
        "private-marker",
        "private-test",
        "template-tenant-",
        "127.0.0.1",
    ] {
        assert!(!contract.to_string().contains(marker));
    }
    for suite in ["api", "jobs", "tenants"] {
        for count in [10, 50, 100] {
            crate::devex::runtime_selection::validate_suite(&config, suite, count).unwrap();
        }
    }
    crate::devex::runtime_selection::validate_suite(&config, "homepage", 0).unwrap();
    crate::devex::runtime_workloads::verify(
        &contract["workloads"],
        "case-test",
        &identities["message_audience"],
    )
    .unwrap();
    for row in identities["templates"].as_array().unwrap() {
        let slot = row["tenant_slot"].as_str().unwrap();
        assert_eq!(
            contract["import_samples"]["template_sha256"][slot],
            row["template_sha256"]
        );
        assert_eq!(
            config["bindings"]["import_samples"]["templates"][slot],
            row["path"]
        );
    }
}

#[test]
fn projection_rejects_missing_parameters_and_does_not_accept_derived_overrides() {
    let (identities, settings, bindings) = fixture();
    for key in [
        "cycles",
        "timeout_ms",
        "visitor_interval_ms",
        "pacing",
        "environment_sha256",
    ] {
        let mut changed = settings.clone();
        changed.as_object_mut().unwrap().remove(key);
        assert!(project(&identities, "case-test", &changed, &bindings).is_err());
    }
    for path in [
        "/identity_source/proof",
        "/identity_source/dataset/sha256",
        "/job_timings",
        "/provenance",
        "/pacing",
    ] {
        let mut changed = bindings.clone();
        *changed.pointer_mut(path).unwrap() = Value::Null;
        assert!(project(&identities, "case-test", &settings, &changed).is_err());
    }
    for key in ["identity_pools", "import_samples", "metrics_token_env"] {
        let mut changed = bindings.clone();
        changed[key] = json!("private-marker");
        let Err(error) = project(&identities, "case-test", &settings, &changed) else {
            panic!("必须拒绝覆盖派生值")
        };
        assert!(!error.to_string().contains("private-marker"));
    }
}
