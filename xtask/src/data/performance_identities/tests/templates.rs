use super::super::{evidence, plan, receipt};
use super::{Fixture, apply, execute};
use crate::{
    Result,
    recovery::{clone::native::resources::common, runtime::performance::MEASUREMENT_RUNTIME},
};
use serde_json::{Value, json};
use std::fs;

fn runtime_plan(fixture: &Fixture, kind: &str) -> Result<Value> {
    let backend = crate::workspace::root_dir();
    let mut environment = plan::load(&fixture.plan, &backend)?;
    let directory = fixture.directory.join(kind);
    fs::create_dir(&directory)?;
    let mut processes = json!({});
    for (index, role) in ["api", "worker", "frontend"].into_iter().enumerate() {
        let identity =
            json!({"pid":100 + index,"started":"123456","executable":directory.join(role)});
        let path = directory.join(format!("{role}.json"));
        evidence::new(
            &path,
            &json!({"format_version":1,"role":role,"scope_id":environment["scope_id"],"identity":identity}),
        )?;
        processes[role] = json!({"receipt_path":path,"receipt_sha256":common::binding(&path)?["sha256"],
            "identity":identity});
    }
    environment["api_url"] = json!("http://127.0.0.1:18999");
    environment["frontend_url"] = json!("http://127.0.0.1:4199");
    let sha = "a".repeat(64);
    let commit = "b".repeat(40);
    let mut runtime = json!({
        "format_version":3,"kind":kind,"processes":processes,
        "restore":{"id":"restore-fixture","backup_id":"backup-fixture",
            "scope_id":environment["scope_id"],"plan_hash":sha},
        "endpoints":{"api":"http://127.0.0.1:18999/readyz","worker":"http://127.0.0.1:19000/readyz",
            "frontend":environment["frontend_url"]},
        "paths":{"backend_product_root":backend,"backend_execution_root":backend,
            "frontend_root":environment["frontend_dir"],"runtime_dir":directory,
            "bindings":directory.join("bindings.json"),"backend_build":directory.join("backend.json"),
            "frontend_build":directory.join("frontend.json"),"launch":directory.join("runtime-launch.json")},
        "digests":{"bindings":sha,"backend_build":sha,"frontend_build":sha,"launch":sha},
        "source":{"backup_source_sha":commit,"backend_product_sha":commit,"backend_execution_sha":commit,
            "frontend_sha":commit,"backend_adapter_contract":null},
        "backend":{},"frontend":{}
    });
    if kind == MEASUREMENT_RUNTIME {
        runtime["restore_qualified"] = json!(false);
        runtime["restore"]["measurement_sha256"] = json!(sha);
    } else {
        runtime["restore"]["data_verified_at"] = json!("2026-12-17T00:00:00Z");
    }
    let path = fixture.directory.join(format!("{kind}.json"));
    evidence::new(&path, &runtime)?;
    environment["runtime"] = json!({"directory":directory,"restore_receipt":common::binding(&path)?,
        "api_process_sha256":processes["api"]["receipt_sha256"]});
    let private = directory.join("private.json");
    evidence::new(&private, &environment)?;
    plan::create(&environment, &backend, &private)
}

#[test]
fn template_department_mismatch_prevents_verification_publication() -> Result<()> {
    let mut fixture = Fixture::new();
    let paired = runtime_plan(&fixture, "restore-runtime")?;
    let measurement = runtime_plan(&fixture, MEASUREMENT_RUNTIME)?;
    let seed = std::mem::replace(&mut fixture.plan, measurement);
    fixture.context.plan.clone_from(&fixture.plan);
    apply(&mut fixture);
    fixture.context.data.borrow_mut().misreport_department = true;
    let failure = execute(&mut fixture, "verify", &mut |_| Ok(())).unwrap_err();
    assert!(failure.to_string().contains("真实部门路径"));
    assert_eq!(fixture.ledger()["status"], "verifying");
    fixture.context.data.borrow_mut().misreport_department = false;
    fixture.context.data.borrow_mut().tenant_templates = true;
    let published = execute(&mut fixture, "verify", &mut |_| Ok(()))?;
    assert_eq!(published["status"], "verified");
    let root = fixture.root();
    let state = fixture.ledger();
    let value = evidence::parse(&fs::read(
        root.join(plan::text(&state, "verified_receipt")?),
    )?)?;
    let templates = plan::array(&value["templates"])?;
    assert_eq!(templates.len(), 10);
    for (index, item) in templates.iter().enumerate() {
        assert_eq!(
            item["department_path"],
            format!("总部/tenant-{:02}", index + 1)
        );
    }
    for original in [&seed, &paired] {
        let other = receipt::build(original, &state, templates.to_vec())?;
        let error = receipt::validate(&other, original, &state, &root).unwrap_err();
        assert!(error.to_string().contains("十租户模板的完整部门路径不同"));
    }
    let check = |changed: &Value| receipt::validate(changed, &fixture.plan, &state, &root);
    check(&value)?;
    let mut unbound = fixture.plan.clone();
    unbound["environment"]["runtime"]["restore_receipt"]["sha256"] = json!("0".repeat(64));
    assert!(receipt::validate(&value, &unbound, &state, &root).is_err());
    let mut swapped = value.clone();
    swapped["templates"].as_array_mut().unwrap().swap(0, 1);
    assert!(check(&swapped).is_err());
    let mut forged = value.clone();
    for field in ["department_path", "department_sha256"] {
        forged["templates"][0][field] = templates[1][field].clone();
    }
    assert!(check(&forged).is_err());
    let path = plan::text(&templates[0], "path")?;
    fs::write(path, b"invalid-workbook")?;
    let mut invalid = value;
    invalid["templates"][0]["template_sha256"] = json!(evidence::hash("invalid-workbook"));
    assert!(check(&invalid).is_err());
    Ok(())
}
