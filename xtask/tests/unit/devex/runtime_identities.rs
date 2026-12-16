use super::{bind, load};
use crate::{
    data::performance_identities::{
        plan, seed_evidence, seed_evidence_tests::verify_fixture, test_fixture::Fixture,
    },
    recovery::clone::native::{json as document, resources::common},
};
use serde_json::{Value, json};
use std::fs;

fn prepared() -> Fixture {
    let mut fixture = Fixture::new();
    let backend = crate::workspace::root_dir();
    let mut private = plan::load(&fixture.plan, &backend).unwrap();
    for (index, tenant) in private["tenants"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        let id = format!("fixture-{:02}", index + 1);
        tenant["tenant_id"] = json!(id);
        tenant["admin"]["tenant_id"] = json!(id);
    }
    let path = fixture.directory.join("measurement.json");
    document::write_new(&path, &private).unwrap();
    fixture.plan = plan::create(&private, &backend, &path).unwrap();
    fixture.context.plan = fixture.plan.clone();
    verify_fixture(fixture)
}

fn projection(runtime: &Value) -> Value {
    let (specification, paths) = super::import_templates(&runtime["templates"]).unwrap();
    json!({
        "contract":{
            "identity_pools":runtime["contract"],
            "homepage":{"identity_pool":"tenants"},
            "workloads":crate::devex::runtime_workloads::render("case", &runtime["message_audience"]).unwrap(),
            "import_samples":specification
        },
        "bindings":{
            "identity_source":{"proof":runtime["proof"]},
            "identity_pools":runtime["bindings"],
            "import_samples":paths
        }
    })
}

fn check_projection(runtime: &Value) {
    let config = projection(runtime);
    super::verify_projection(&config, runtime, "case").unwrap();
    for path in [
        "/bindings/identity_source/proof/verified/sha256",
        "/bindings/identity_pools/system/99/password",
        "/bindings/import_samples/templates/tenant-09",
        "/contract/identity_pools/tenants/slots/0/user_slot",
        "/contract/homepage/identity_pool",
        "/contract/import_samples/model_sha256",
        "/contract/import_samples/template_sha256",
        "/contract/workloads/api/1/steps/0/query/code",
        "/contract/workloads/jobs/2/steps/0/body/audiences/9/target_id",
        "/contract/workloads/tenants/0/name",
    ] {
        let mut changed = config.clone();
        *changed.pointer_mut(path).unwrap() = json!("drift-marker");
        let error = super::verify_projection(&changed, runtime, "case").unwrap_err();
        assert!(!error.to_string().contains("drift-marker"));
    }
    let mut changed = runtime.clone();
    changed["templates"][9]["template_sha256"] = json!("b".repeat(64));
    let mut distinct = projection(&changed);
    super::verify_projection(&distinct, &changed, "case").unwrap();
    for branch in [
        "/bindings/import_samples/templates",
        "/contract/import_samples/template_sha256",
    ] {
        let map = distinct.pointer_mut(branch).unwrap();
        let first = map["tenant-01"].take();
        map["tenant-01"] = map["tenant-10"].take();
        map["tenant-10"] = first;
    }
    assert!(super::verify_projection(&distinct, &changed, "case").is_err());
    let mut missing = config.clone();
    missing["bindings"]["import_samples"]["templates"]
        .as_object_mut()
        .unwrap()
        .remove("tenant-10");
    assert!(super::verify_projection(&missing, runtime, "case").is_err());
    assert!(super::verify_projection(&config, &changed, "case").is_err());
}

fn dataset() -> Value {
    let tenants = (0..=10)
        .map(|index| {
            let id = if index == 0 {
                "system".to_string()
            } else {
                format!("fixture-{index:02}")
            };
            json!({"tenant_id": id,"posts":[{"code":"case-0"},{"code":"case-1"},{"code":"case-9"}]})
        })
        .collect::<Vec<_>>();
    json!({"format_version":1,"source_scope_id":"fixture","tenants":tenants})
}

#[test]
fn dataset_binds_every_tenant_and_all_sample_prefixes() {
    let original = dataset();
    let bindings = json!({"tenants": &original["tenants"].as_array().unwrap()[1..]});
    assert_eq!(super::dataset_prefix(&original, &bindings).unwrap(), "case");
    for (path, value) in [
        ("/source_scope_id", json!("other")),
        ("/tenants/10/tenant_id", json!("fixture-09")),
        ("/tenants/1/posts", json!([])),
        ("/tenants/0/posts/0/code", json!("case-1")),
        ("/tenants/10/posts/2/code", json!("case-other-9")),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(
            super::dataset_prefix(&changed, &bindings).is_err(),
            "{path}"
        );
    }
    let mut other = bindings;
    other["tenants"][9]["tenant_id"] = json!("other-10");
    assert!(super::dataset_prefix(&original, &other).is_err());
}

fn check_source(fixture: &Fixture, runtime: &Value) {
    let plan = fixture.directory.join("plan.json");
    let sample = fixture.directory.join("dataset.json");
    document::write_new(&plan, &fixture.plan).unwrap();
    document::write_new(&sample, &dataset()).unwrap();
    let mut config = projection(runtime);
    let source = &mut config["bindings"]["identity_source"];
    source["backend"] = json!(crate::workspace::root_dir());
    source["identity_state"] = json!(fixture.root());
    source["plan"] = common::binding(&plan).unwrap();
    source["dataset"] = common::binding(&sample).unwrap();
    let digest = source["dataset"]["sha256"].clone();
    config["contract"]["dataset_sha256"] = digest;
    let driver = crate::workspace::root_dir();
    let check = |value: &Value| -> crate::Result<()> {
        let (plan, dataset) = super::sources(&driver, &value["bindings"]["identity_source"])?;
        super::verify_source(&driver, value, &plan, &dataset)
    };
    check(&config).unwrap();
    assert!(super::verify(&driver, &config).is_err());
    let mut changed = config.clone();
    changed["bindings"]["identity_source"]["backend"] = json!(fixture.directory);
    assert!(check(&changed).is_err());
    let mut changed = config.clone();
    changed["contract"]["dataset_sha256"] = json!("a".repeat(64));
    assert!(check(&changed).is_err());
    fs::write(&sample, b"{}").unwrap();
    assert!(check(&config).is_err());
}

#[test]
fn measurement_plan_requires_independent_scope_actual_api_and_bound_restore_generation() {
    let fixture = Fixture::new();
    let driver = crate::workspace::root_dir();
    let sample = dataset();
    let path = fixture.directory.join("restore.json");
    let runtime = json!({"format_version":3,"kind":"restore-runtime",
        "restore":{"scope_id":"measurement"},"endpoints":{"api":"http://127.0.0.1:18999/readyz"}});
    document::write_new(&path, &runtime).unwrap();
    let receipt = common::binding(&path).unwrap();
    let bindings = json!({"scope_id":"measurement","api_url":"http://127.0.0.1:18999",
        "provenance":{"runtime_receipt":receipt}});
    let plan = json!({"environment":{"scope_id":"measurement","api_url":"http://127.0.0.1:18999/",
        "runtime":{"restore_receipt":receipt}}});
    let check = |b: &Value, p: &Value| super::target(&driver, b, p, &sample);
    assert_eq!(check(&bindings, &plan).unwrap(), "fixture");
    for (pointer, replacement) in [
        ("/environment/scope_id", json!("fixture")),
        ("/environment/scope_id", json!("other")),
        ("/environment/api_url", json!("http://127.0.0.1:19000")),
        ("/environment/runtime/restore_receipt", Value::Null),
        ("/environment/runtime/restore_receipt/bytes", json!(1)),
        (
            "/environment/runtime/restore_receipt/sha256",
            json!("a".repeat(64)),
        ),
        (
            "/environment/runtime/restore_receipt/path",
            json!(fixture.directory.join("other.json")),
        ),
    ] {
        let mut other = plan.clone();
        *other.pointer_mut(pointer).unwrap() = replacement;
        assert!(check(&bindings, &other).is_err(), "{pointer}");
    }
    let mut same = sample.clone();
    same["source_scope_id"] = json!("measurement");
    assert!(super::target(&driver, &bindings, &plan, &same).is_err());
    for (pointer, replacement) in [
        ("/format_version", json!(1)),
        ("/kind", json!("other")),
        ("/kind", json!("b1-measurement-runtime")),
        ("/restore/scope_id", json!("other")),
        ("/endpoints/api", json!("http://127.0.0.1:19000/readyz")),
    ] {
        let mut changed = runtime.clone();
        *changed.pointer_mut(pointer).unwrap() = replacement;
        fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(check(&bindings, &plan).is_err());
        let updated = common::binding(&path).unwrap();
        let mut b = bindings.clone();
        let mut p = plan.clone();
        b["provenance"]["runtime_receipt"] = updated.clone();
        p["environment"]["runtime"]["restore_receipt"] = updated;
        assert!(check(&b, &p).is_err(), "{pointer}");
    }
}

#[test]
fn verified_runtime_pools_preserve_order_and_reject_template_and_configuration_drift() {
    let fixture = prepared();
    let backend = crate::workspace::root_dir();
    let root = fixture.root();
    let read = || load(&backend, &fixture.plan, &root);
    let proof = seed_evidence::verify(&backend, &fixture.plan, &root).unwrap();
    let receipt = common::read_bound(&backend, &proof["verified"], "测试身份收据").unwrap();
    let runtime = read().unwrap();
    check_projection(&runtime);
    check_source(&fixture, &runtime);
    assert_eq!(runtime["proof"], proof);
    assert_eq!(runtime["contract"], receipt["identity_pools"]["contract"]);
    for field in ["templates", "message_audience", "homepage_user_slots"] {
        assert_eq!(runtime[field], receipt[field]);
    }
    let source = &receipt["identity_pools"]["bindings"];
    for pool in ["system", "tenants"] {
        let users = runtime["bindings"][pool].as_array().unwrap();
        assert_eq!(users.len(), 100);
        for (index, user) in users.iter().enumerate() {
            assert_eq!(user["tenant_id"], source[pool][index]["tenant_id"]);
            assert_eq!(user["username"], source[pool][index]["username"]);
            assert!(user.get("credential_slot").is_none());
            assert!(user["password"] == "Fixture-User!123");
        }
    }

    let template = runtime["templates"][0]["path"].as_str().unwrap();
    let original = fs::read(template).unwrap();
    fs::write(template, b"changed").unwrap();
    assert!(read().is_err());
    fs::write(template, original).unwrap();
    assert!(read().is_ok());

    let configuration = fixture.plan["configuration"]["path"].as_str().unwrap();
    fs::write(configuration, b"private-replacement").unwrap();
    let Err(error) = read() else {
        panic!("应拒绝配置漂移");
    };
    let error = error.to_string();
    assert!(!error.contains("private-replacement"));
    assert!(!error.contains("Fixture-User!123"));
}

#[test]
fn credentials_are_pool_specific_and_cannot_come_from_receipt() {
    let mut source = json!({
        "system":vec![json!({"credential_slot":"system"});100],
        "tenants":vec![json!({"credential_slot":"tenant"});100]
    });
    let mut passwords = json!({"system":"test-a","tenant":"test-b"});
    let result = bind(&source, &passwords).unwrap();
    assert!(result["system"][0]["password"] == "test-a");
    assert!(result["tenants"][99]["password"] == "test-b");
    for missing in [Value::Null, json!(""), json!(" ")] {
        passwords["tenant"] = missing;
        assert!(bind(&source, &passwords).is_err());
    }
    passwords["tenant"] = json!("test-b");
    source["tenants"][99]["credential_slot"] = json!("system");
    assert!(bind(&source, &passwords).is_err());
    source["tenants"][99]["credential_slot"] = json!("tenant");
    source["system"][0]["password"] = json!("untrusted");
    assert!(bind(&source, &passwords).is_err());
}
