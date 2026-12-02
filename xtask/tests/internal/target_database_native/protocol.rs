use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, ExitStatus, Stdio},
};

use serde_json::{Value, json};

use crate::{
    recovery::clone::native::{
        digest, json as json_io,
        lifecycle::manifest,
        s3::app_configuration,
        target_verify::{
            database::{self, model},
            input::{TargetContext, request_configuration},
        },
    },
    target_database_native::{Fake, Fixture, KEYS, SCOPE, bound},
};

fn native_inventory_request(
    backend: &Path,
    operation: &str,
    arguments: &Value,
) -> (ExitStatus, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg(crate::recovery::source::evidence::MARKER)
        .current_dir(backend)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"operation": operation, "arguments": arguments, "write": false});
    serde_json::to_writer(child.stdin.take().unwrap(), &request).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.stderr.is_empty());
    let response = serde_json::from_slice(&output.stdout).unwrap();
    (output.status, response)
}

#[test]
fn native_observation_protocol_preserves_all_four_target_results() {
    let fixture = Fixture::new();
    let execution = fixture.context.execution_backend().unwrap();
    for key in KEYS {
        let db = fixture.database(key);
        let raw = fixture.raw(key);
        let owners = model::expected_owners(SCOPE, key == "shared-control");
        let native = model::observation(&execution, &raw, &db, SCOPE, &owners).unwrap();
        let arguments = json!({"backend": execution, "value": raw, "declared": db,
            "scope": SCOPE, "ownership": owners});
        let (status, actual) = native_inventory_request(
            &fixture.context.backend,
            "copy-database-observation",
            &arguments,
        );
        assert!(status.success(), "{key}: {actual}");
        assert_eq!(actual, json!({"ok": true, "result": {"value": native}}));
    }
}

#[test]
fn native_saved_inventory_reverifies_all_eight_raw_files() {
    let fixture = Fixture::new();
    let captured =
        database::capture_with(&fixture.context, &Fake::new(&fixture, "none"), &|| Ok(())).unwrap();
    let context = &fixture.context;
    let receipt_path = Path::new(captured.receipt["path"].as_str().unwrap());
    let directory = receipt_path.parent().unwrap();
    assert_eq!(
        captured.inventory["inventories"].as_object().unwrap().len(),
        8
    );
    assert_eq!(captured.receipt, bound(receipt_path));
    let raw = BTreeMap::from(KEYS.map(|key| (key, fixture.raw(key))));
    let binding = expected_inventory_binding(context);
    assert_eq!(captured.binding, binding);
    let arguments = json!({"backend": context.backend, "descriptor": captured.receipt,
        "selected": {"scope_id": SCOPE, "databases": context.target()["databases"]},
        "execution": context.execution_backend().unwrap()});
    let mut snapshot = crate::clone_native_fixture::snapshot(directory);
    let invoke =
        || native_inventory_request(&context.backend, "copy-side-inventory-verify", &arguments);
    let (status, actual) = invoke();
    assert!(status.success(), "{actual}");
    assert_eq!(
        actual,
        json!({"ok":true,"result":{"value":{"receipt":json_io::read(receipt_path).unwrap(),
            "binding":binding,"databases":raw}}})
    );
    assert_eq!(snapshot, crate::clone_native_fixture::snapshot(directory));
    let tampered = directory.join("after-target-shared.json");
    let bytes = snapshot.get_mut(&tampered).unwrap();
    assert_eq!(bytes.pop(), Some(b'\n'));
    bytes.push(b' ');
    fs::write(&tampered, bytes.as_slice()).unwrap();
    assert_eq!(json_io::read(&tampered).unwrap(), raw["shared"]);
    let (status, rejected) = invoke();
    assert_eq!(status.code(), Some(1), "{rejected}");
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["error"]["category"], "SourceEvidenceRejected");
    let message = rejected["error"]["message"].as_str().unwrap();
    assert!(message.contains("原始输出摘要变化"), "{message}");
    assert_eq!(snapshot, crate::clone_native_fixture::snapshot(directory));
}

fn expected_inventory_binding(context: &TargetContext) -> Value {
    let execution = context.execution_backend().unwrap();
    let (directory, files) =
        request_configuration::fresh_files(&execution, &context.environment, &context.request)
            .unwrap();
    let load = |name: &str| {
        json_io::read(Path::new(context.request[name]["path"].as_str().unwrap())).unwrap()
    };
    let mut selected = context.target().clone();
    let review = load("review");
    let review_side = context.request["side"].as_str().unwrap();
    for name in ["runtime_dir", "api_url"] {
        selected[name] = review["scopes"][review_side][name].clone();
    }
    selected["s3"] = json!({"configuration": app_configuration::configuration_value(&execution, &directory, "test").unwrap()});
    let physical = crate::recovery::source::evidence::binding::physical(&json!({
        "backend":execution,"evidence_root":context.backend,"source":selected,"app_env":"test","config_dir":directory
    })).unwrap();
    let maintenance = digest::file(Path::new(
        context.request["maintenance_build"]["path"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    json!({"side":"target",
        "tools_plan_sha256":digest::plan_hash(&json!({"target":selected,"tools":context.request["tools"]})).unwrap(),
        "configuration":{"directory":manifest::path_text(&directory,"测试配置目录").unwrap(),"files":files,
            "environment_sha256":digest::plan_hash(&json!({"APP_ENV":"test"})).unwrap()},
        "physical":physical,"maintenance":{"bytes":maintenance.bytes,"sha256":maintenance.sha256},
        "source":load("maintenance_build")["source"]})
}
