use std::fs;

use super::*;
use crate::data::performance_identities::test_fixture::Fixture;

fn register(path: &Path, receipt: &Value, environment: &mut Value) -> Result<()> {
    fs::write(path, serde_json::to_vec(receipt)?)?;
    let actual = digest::file(path)?;
    environment["runtime"]["restore_receipt"] =
        json!({"path":path,"bytes":actual.bytes,"sha256":actual.sha256});
    Ok(())
}

fn independent_fixture() -> Result<Fixture> {
    let mut fixture = Fixture::new();
    let backend = crate::workspace::root_dir();
    let mut environment = document::read(&fixture.directory.join("private.json"))?;
    let directory = fixture.directory.join("independent");
    fs::create_dir(&directory)?;
    let frontend = fixture.directory.join("frontend");
    fs::create_dir(&frontend)?;
    environment["frontend_dir"] = json!(frontend);
    environment["api_url"] = json!("http://127.0.0.1:18999");
    environment["frontend_url"] = json!("http://127.0.0.1:4199");
    let api = directory.join("api.json");
    let identity = json!({"pid":51,"started":"310","executable":backend.join("api")});
    let process = json!({"format_version":1,"role":"api","scope_id":environment["scope_id"],"identity":identity});
    document::write_new(&api, &process)?;
    let hash = digest::file(&api)?.sha256;
    let receipt = fixture.directory.join("restore-runtime.json");
    let sha = "a".repeat(64);
    let commit = "b".repeat(40);
    let role = |name: &str| {
        json!({"receipt_path":directory.join(format!("{name}.json")),
        "receipt_sha256":hash,"identity":identity})
    };
    let runtime = json!({
        "format_version":3,"kind":"restore-runtime",
        "restore":{"id":"test-restore","backup_id":"test-backup","scope_id":environment["scope_id"],
            "plan_hash":sha,"data_verified_at":"2026-12-01T00:00:00Z"},
        "paths":{"runtime_dir":directory,"backend_product_root":backend,"backend_execution_root":backend,
            "frontend_root":environment["frontend_dir"],"bindings":directory.join("bindings.json"),
            "backend_build":directory.join("backend.json"),"frontend_build":directory.join("frontend.json"),
            "launch":directory.join("launch.json")},
        "digests":{"bindings":sha,"backend_build":sha,"frontend_build":sha,"launch":sha},
        "source":{"backup_source_sha":commit,"backend_product_sha":commit,"backend_execution_sha":commit,
            "backend_adapter_contract":null,"frontend_sha":commit},
        "endpoints":{"api":"http://127.0.0.1:18999/readyz","worker":"http://127.0.0.1:18998/readyz",
            "frontend":"http://127.0.0.1:4199"},
        "backend":{"artifacts":{"api":{"executable":identity["executable"]}}},"frontend":{},
        "processes":{"api":role("api"),"worker":role("worker"),"frontend":role("frontend")}
    });
    environment["runtime"] = json!({"directory":directory,"api_process_sha256":hash});
    register(&receipt, &runtime, &mut environment)?;
    let private = fixture.directory.join("independent-private.json");
    document::write_new(&private, &environment)?;
    let plan = create(&environment, &backend, &private)?;
    assert_eq!(load(&plan, &backend)?, environment);
    assert!(!directory.join("runtime.json").try_exists()?);
    fixture.context.plan = plan.clone();
    fixture.plan = plan;
    Ok(fixture)
}

#[test]
fn independent_verify_returns_the_complete_proof_after_ledger_close_under_the_outer_lock()
-> Result<()> {
    use crate::data::performance_identities::{
        execution_tests::execute, run_lock::RunLock, seed_evidence,
    };

    let mut fixture = independent_fixture()?;
    let backend = crate::workspace::root_dir();
    let outer = fixture.directory.join("measurement");
    fs::create_dir(&outer)?;
    let lock = RunLock::acquire(&outer, &fixture.plan, &uuid::Uuid::new_v4().to_string())?;
    let applied = execute(&mut fixture, "apply", &mut |_| Ok(()))?;
    assert!(applied.get("proof").is_none());
    let summary = execute(&mut fixture, "verify", &mut |_| Ok(()))?;
    assert!(!fixture.root().join("lock").try_exists()?);
    assert!(outer.join("lock").is_file());
    let proof = seed_evidence::verify(&backend, &fixture.plan, &fixture.root())?;
    assert_eq!(proof["templates"].as_array().unwrap().len(), 10);
    assert_eq!(
        summary,
        json!({"status":"verified","plan_sha256":fixture.plan["plan_sha256"],
        "users":200,"tenants":10,"message_audience":10,"proof":proof})
    );
    let sessions = fixture.context.data.borrow().sessions;
    assert_eq!(execute(&mut fixture, "verify", &mut |_| Ok(()))?, summary);
    fs::write(fixture.directory.join("restore-runtime.json"), b"{}")?;
    assert!(execute(&mut fixture, "verify", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.context.data.borrow().sessions, sessions);
    assert_eq!(fixture.context.data.borrow().writes, 622);
    assert!(!fixture.root().join("lock").try_exists()?);
    lock.release()
}

#[test]
fn independent_identities_bind_the_original_restore_and_api_receipts() -> Result<()> {
    let fixture = independent_fixture()?;
    let backend = crate::workspace::root_dir();
    let directory = fixture.directory.join("independent");
    let api = directory.join("api.json");
    let receipt = fixture.directory.join("restore-runtime.json");
    let process = document::read(&api)?;
    let runtime = document::read(&receipt)?;
    let environment = load(&fixture.plan, &backend)?;
    let sha = "a".repeat(64);

    let check = |value: &Value| -> Result<()> {
        validation::environment(value, true)?;
        validate_sources(value, &backend)
    };
    for path in [&receipt, &api] {
        let alias = fixture.directory.join("extra-link.json");
        fs::hard_link(path, &alias)?;
        assert!(check(&environment).is_err());
        fs::remove_file(alias)?;
    }
    for (key, value) in [
        ("receipt_sha256", json!(sha)),
        ("api_process_sha256", json!(sha)),
        ("restore_receipt", Value::Null),
    ] {
        let mut invalid = environment.clone();
        invalid["runtime"][key] = value;
        assert!(check(&invalid).is_err(), "{key}");
    }
    for (key, value) in [
        ("bytes", json!(1)),
        ("sha256", json!("A".repeat(64))),
        ("sha256", json!(sha)),
        ("extra", json!(true)),
    ] {
        let mut invalid = environment.clone();
        invalid["runtime"]["restore_receipt"][key] = value;
        assert!(check(&invalid).is_err(), "{key}");
    }
    let mut invalid = environment.clone();
    let outside = tempfile::tempdir()?;
    register(&outside.path().join("outside.json"), &runtime, &mut invalid)?;
    assert!(check(&invalid).is_err());
    register(&directory.join("inside.json"), &runtime, &mut invalid)?;
    assert!(check(&invalid).is_err());
    for (pointer, value) in [
        ("/format_version", json!(1)),
        ("/kind", json!("seed-runtime")),
        ("/restore/scope_id", json!("other")),
        ("/endpoints/api", json!("http://127.0.0.1:18997/readyz")),
        ("/endpoints/frontend", json!("http://127.0.0.1:4200")),
        ("/paths/frontend_root", json!(directory)),
        ("/paths/runtime_dir", json!(fixture.directory)),
        (
            "/processes/api/receipt_path",
            json!(fixture.directory.join("api.json")),
        ),
        ("/processes/api/receipt_sha256", json!(sha)),
        ("/processes/api/identity/started", json!("311")),
    ] {
        let mut replaced = runtime.clone();
        *replaced.pointer_mut(pointer).unwrap() = value;
        register(&receipt, &replaced, &mut invalid)?;
        assert!(check(&invalid).is_err(), "{pointer}");
    }
    for (key, value) in [("scope_id", json!("other")), ("role", json!("worker"))] {
        let mut changed = process.clone();
        changed[key] = value;
        fs::write(&api, serde_json::to_vec(&changed)?)?;
        let mut replaced = runtime.clone();
        let hash = json!(digest::file(&api)?.sha256);
        replaced["processes"]["api"]["receipt_sha256"] = hash.clone();
        invalid["runtime"]["api_process_sha256"] = hash;
        register(&receipt, &replaced, &mut invalid)?;
        assert!(check(&invalid).is_err(), "{key}");
    }
    Ok(())
}
