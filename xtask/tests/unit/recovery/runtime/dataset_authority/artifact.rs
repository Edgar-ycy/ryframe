use super::environment::tests::Fixture;
use super::*;
use std::fs;

fn doc(value: Value) -> Document {
    Document {
        path: "fixture.json".into(),
        raw: format!(" {value}\n").into_bytes(),
        value,
    }
}

#[test]
fn artifact_uses_registered_api_table_and_rejects_drift_of_either_role() -> Result<()> {
    let fixture = Fixture::with_ports([12341, 12342, 12343]);
    let mut request = fixture.request();
    let root = path(&request["tools"]["coordinator_root"])?;
    request["environment"] = environment::capture(&mut Inputs::new(&root), &request)?;
    let read = |request: &Value| {
        let window = Window::begin()?;
        let mut inputs = Inputs::new(&root);
        let result = api_table(&mut inputs, request);
        window.finish(inputs.finish(result))
    };
    let table = read(&request)?;
    assert_eq!(table["app"]["port"].as_integer(), Some(12341));
    for role in ["api", "worker"] {
        let mut altered = request.clone();
        altered["environment"]["configurations"][role]["files"]["app.test.toml"]["sha256"] =
            json!("0".repeat(64));
        assert!(read(&altered).is_err());
    }
    let api = path(&request["environment"]["configurations"]["api"]["directory"])?;
    fs::write(
        api.join("app.test.toml"),
        "snowflake_worker_id = 4\n[app]\nport = 12341\n",
    )?;
    assert!(read(&request).is_err());
    Ok(())
}

#[test]
fn artifact_binds_exact_receipts_and_rejects_other_control_scope_or_storage() -> Result<()> {
    let runtime = doc(json!({"restore":{"scope_id":"fixture"}}));
    let control = json!({"source_key":"shared-control","target_key":"shared-control","database":"primary_db","server_uuid":"server"});
    let target = doc(json!({"product_plan":{
        "scope_id":"fixture","object_endpoint":"http://127.0.0.1:9000","object_prefix":"fixture/",
        "databases":[{"target_key":"shared","database":"tenant_db"},control]
    }}));
    let table = toml::from_str::<toml::Table>(
        "scope_id='fixture'\n[database.primary]\ndatabase='primary_db'\npassword='fixture-only'\n[object_storage]\nbackend='rustfs'\nendpoint='http://127.0.0.1:9000'\n",
    )?;
    assert_eq!(
        projection(&runtime, &target, &table)?,
        json!({
            "scope_id":"fixture","database":"primary_db","server_uuid":"server",
            "runtime_sha256":runtime.sha256(),"target_plan_sha256":target.sha256()
        })
    );
    for (field, replacement) in [
        ("/scope_id", json!("other")),
        ("/object_prefix", json!("other/")),
        ("/object_endpoint", json!("http://127.0.0.1:9001")),
        ("/databases/1/database", json!("tenant_db")),
        ("/databases/1/source_key", json!("shared")),
        ("/databases/1/server_uuid", Value::Null),
        ("/databases", json!([])),
        ("/databases", json!([control, control])),
    ] {
        let mut changed = target.value.clone();
        *changed["product_plan"].pointer_mut(field).unwrap() = replacement;
        assert!(
            projection(&runtime, &doc(changed), &table).is_err(),
            "{field}"
        );
    }
    let mut local = table;
    local["object_storage"]["backend"] = toml::Value::String("local".into());
    assert!(projection(&runtime, &target, &local).is_err());
    Ok(())
}
