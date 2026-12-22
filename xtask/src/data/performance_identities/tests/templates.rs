use super::super::{evidence, plan, receipt};
use super::{Fixture, apply, execute};
use crate::{
    Result,
    recovery::{
        clone::native::{resources::common, target_verify::input::request_review::Kind},
        inputs::document,
        runtime::performance::{MEASUREMENT_RUNTIME, MEASUREMENT_SOURCE},
    },
};
use serde_json::{Value, json};
use std::fs;

fn runtime_plan(fixture: &Fixture, kind: &str, case: &str) -> Result<Value> {
    let backend = crate::workspace::root_dir();
    let mut environment = plan::load(&fixture.plan, &backend)?;
    let directory = fixture.directory.join(format!("{kind}-{case}"));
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
    bind_source(&directory, &environment, &mut runtime, case)?;
    let path = fixture.directory.join(format!("{kind}-{case}.json"));
    evidence::new(&path, &runtime)?;
    environment["runtime"] = json!({"directory":directory,"restore_receipt":common::binding(&path)?,
        "api_process_sha256":processes["api"]["receipt_sha256"]});
    let private = directory.join("private.json");
    evidence::new(&private, &environment)?;
    plan::create(&environment, &backend, &private)
}

fn review(root: &std::path::Path, env: &Value) -> Value {
    let sha = "a".repeat(64);
    let tool = json!({"path":"tool","sha256":sha});
    let scope = env["scope_id"].as_str().unwrap();
    let ns = format!("ryframe:{{{scope}}}:");
    let dbs = ["shared-control", "shared", "dedicated-a", "dedicated-b"].map(|key| {
        let name = if key == "shared-control" {
            "control".to_owned()
        } else {
            key.replace('-', "_")
        };
        json!({"key":key,"database":format!("identity_{name}"),"host":"127.0.0.1","port":3306,
            "expected_server_uuid":env["database"]["server_uuid"]})
    });
    json!({"format_version":1,"kind":Kind::MEASUREMENT,"ready_for_execution":true,"future_root":root,
      "reference":{"source":{"scope_id":"seed","databases":[]},"protected_target":{"scope_id":"protected","databases":[]}},
      "tools":{"mysql":tool,"mysqldump":tool,"rustfs":tool,"redis_server":{
           "platform":"windows","path":"D:/Redis/redis-server.exe","sha256":sha,
           "version":"Redis server v=7.4.11 sha=00000000:0 malloc=libc bits=64 build=5bd2587910691cb8","dlls":{"msys-2.0.dll":sha}}},
      "services":{"rustfs":{"data_dir":root.join("rustfs"),"api":"http://127.0.0.1:32010","console":"http://127.0.0.1:32011"},
          "redis":{"directory":root.join("redis"),"endpoint":"127.0.0.1:32012"}},
      "scopes":{"candidate":{"scope_id":scope,"databases":dbs,
          "objects":{"endpoint":"http://127.0.0.1:32010","region":"test"},
          "redis":{"url":"redis://127.0.0.1:32012/0","namespace":ns,"ownership_key":format!("{ns}.ryframe-owner"),
          "ownership_value":format!("ryframe-owner:v1:{scope}:redis")},
          "runtime_dir":root.join("runtime-candidate"),"identity_ledger":root.join("identities-candidate"),
          "api_url":env["api_url"],"worker_ready_url":"http://127.0.0.1:19000/readyz","frontend_url":env["frontend_url"]}}})
}

fn bind_source(root: &std::path::Path, env: &Value, runtime: &mut Value, case: &str) -> Result<()> {
    let save = |name: &str, value: &Value| -> Result<Value> {
        let path = root.join(format!("{name}.json"));
        evidence::new(&path, value)?;
        common::binding(&path)
    };
    let selected = &env["scope_id"];
    let scope = if case == "scope" {
        selected.clone()
    } else {
        json!("seed")
    };
    let manifest = json!({"scope_id":scope,"id":"backup-fixture"});
    let manifest_file = save("manifest", &manifest)?;
    let dataset = save("dataset", &json!({"source_scope_id":scope}))?;
    let lineage = save("lineage", &json!({"dataset":dataset}))?;
    let stop = save("stop", &json!({"dataset_lineage":lineage}))?;
    let backup = save(
        "backup",
        &json!({"result":{"manifest":manifest_file,"source_generation":stop}}),
    )?;
    let review = review(root, env);
    let mut descriptor = save("review", &review)?;
    descriptor["canonical_sha256"] = json!(document::hash(&review)?);
    if case == "review" {
        descriptor["canonical_sha256"] = json!("0".repeat(64));
    }
    let mut databases=review["scopes"]["candidate"]["databases"].as_array().unwrap().iter()
       .map(|db|json!({"key":db["key"],"database":db["database"],"server_uuid":db["expected_server_uuid"]})).collect::<Vec<_>>();
    if case == "instance" {
        databases[2]["server_uuid"] = json!("other");
    }
    let mut input = json!({"side":"candidate","review":descriptor,"target":{"scope_id":selected,"databases":databases}});
    if case == "paired" {
        input["candidate_relationship"] = json!({});
    }
    let request = save("request", &input)?;
    let fresh = save("fresh", &json!({"request":request}))?;
    let arm = save("arm", &json!({"scope_id":selected}))?;
    let reference = json!({"kind":"restore-reference-independent-b1-plan","format_version":1,"arm_input":arm,
        "reference_plan":{"source":{"scope_id":scope},"target":{"scope_id":selected}}});
    let reference_file = save("reference", &reference)?;
    let product = json!({"id":"restore-fixture","backup_id":"backup-fixture","scope_id":selected});
    let target = save(
        "target",
        &json!({"kind":"restore-reference-target-plan","format_version":2,"arm_input":arm,
        "reference_plan_sha256":document::hash(&reference)?,"target_side":"candidate","fresh_target":{"registration":fresh},
        "backup_receipt":backup,"product_plan":product,"product_plan_sha256":document::hash(&product)?,
        "product_execution":{"roots":{"execution_backend":env["backend_dir"]}}}),
    )?;
    let private = save("environment", &json!({"scope_id":selected}))?;
    let registration = save(
        "registration",
        &json!({"format_version":2,"kind":"restore-runtime-registration",
          "remote_writes":0,"target_plan":target,"reference_plan":reference_file,"runtime_environment":private}),
    )?;
    let mut launch = json!({"request":{"registration":{"registration":registration,"target_plan":target},
        "environment":{"document":private}}});
    if case == "registration" {
        launch["request"]["environment"]["document"] = target.clone();
    }
    runtime["digests"]["launch"] = save("runtime-launch", &launch)?["sha256"].clone();
    let mut proof = if runtime["kind"] == MEASUREMENT_RUNTIME {
        let mut source = json!({"format_version":1,"kind":MEASUREMENT_SOURCE,"restore_qualified":false,"remote_writes":0,
             "reference_plan":reference_file,"scope_id":selected,"target_plan":target,"dataset":dataset,"manifest":manifest_file,
             "backup_receipt":backup,"runtime_registration":registration,
             "product_failure":{"status":"failed","plan":product,"plan_hash":runtime["restore"]["plan_hash"]}});
        source["measurement_sha256"] = json!(document::hash(&source)?);
        runtime["restore"]["measurement_sha256"] = source["measurement_sha256"].clone();
        if case == "unsigned" {
            source["remote_writes"] = json!(1);
        }
        source
    } else {
        json!({"record":{"status":if case=="unsigned"{"running"}else{"data_verified"},"plan":product,
           "plan_hash":runtime["restore"]["plan_hash"],"data_verified_at":runtime["restore"]["data_verified_at"]},"manifest":manifest})
    };
    if case == "source" {
        proof["manifest"] = json!({});
    }
    runtime["digests"]["bindings"] = save("bindings", &proof)?["sha256"].clone();
    Ok(())
}

#[test]
fn template_department_mismatch_prevents_verification_publication() -> Result<()> {
    let mut fixture = Fixture::new();
    let restored = runtime_plan(&fixture, "restore-runtime", "verified")?;
    let measurement = runtime_plan(&fixture, MEASUREMENT_RUNTIME, "measured")?;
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
    let normal = receipt::build(&restored, &state, templates.to_vec())?;
    receipt::validate(&normal, &restored, &state, &root)?;
    let other = receipt::build(&seed, &state, templates.to_vec())?;
    let error = receipt::validate(&other, &seed, &state, &root).unwrap_err();
    assert!(error.to_string().contains("十租户模板的完整部门路径不同"));
    for kind in ["restore-runtime", MEASUREMENT_RUNTIME] {
        for case in [
            "paired",
            "scope",
            "instance",
            "registration",
            "source",
            "unsigned",
            "review",
        ] {
            let changed = runtime_plan(&fixture, kind, case)?;
            let receipt = receipt::build(&changed, &state, templates.to_vec())?;
            assert!(
                receipt::validate(&receipt, &changed, &state, &root).is_err(),
                "{kind} {case}"
            );
        }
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
