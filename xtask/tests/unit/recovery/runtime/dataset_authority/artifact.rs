use super::environment::tests::Fixture;
use super::*;
use std::fs;

#[cfg(windows)]
#[test]
fn artifact_retains_large_inputs_between_two_separate_owner_checks() -> Result<()> {
    use crate::recovery::{
        fixture_control::portable_path,
        runtime::{
            REGISTRATION_LOCK,
            bind::{
                control::Operation,
                ownership::{Owner, control_root},
            },
            dataset_authority::reads,
        },
    };
    let root = tempfile::tempdir()?;
    let backend = portable_path(&root.path().canonicalize()?);
    fs::create_dir(backend.join(".local-tests"))?;
    let control = control_root(&backend)?;
    let manifest = control.join("candidate.json");
    fs::write(
        &manifest,
        serde_json::to_vec(&json!({"source":"z".repeat(1024*1024)}))?,
    )?;
    let file = control.join("payload.bin");
    fs::write(&file, vec![7_u8; 1024 * 1024])?;
    let operation = Operation::Verify.describe(&"a".repeat(64), &"b".repeat(64), 1);
    let mut held = None;
    let mut visit = |expected| {
        observe(&mut held, |window, first| {
            assert_eq!(first, expected);
            if first {
                reads::enable_restore_digests()?;
            } else {
                assert!(window.recorded_files().contains(&file));
            }
            assert!(reads::candidate::read(&manifest)?.is_none());
            let source = document::read(&manifest, &backend, "原候选清单")?;
            reads::candidate::bind_completed(&source, &document::binding(&source))?;
            assert!(reads::candidate::read(&manifest)?.is_some());
            let digest = reads::restore_digest(&file)?.ok_or("大文件未保护")?;
            reads::directory(&control)?;
            Owner::with(&control, &operation, |owner| {
                window.finish_runtime_owner(owner, Ok(()))
            })?;
            assert!(reads::candidate::read(&manifest)?.is_none());
            Ok((digest, first))
        })
    };
    let before = visit(true)?;
    assert!(!control.join(REGISTRATION_LOCK).try_exists()?);
    assert!(fs::OpenOptions::new().write(true).open(&file).is_err());
    assert_eq!(before, visit(false)?);
    assert!(held.is_none());
    assert!(!control.join(REGISTRATION_LOCK).try_exists()?);
    fs::OpenOptions::new().write(true).open(&file)?;
    Ok(())
}

#[test]
fn artifact_window_rejects_new_members_and_preserves_observation_failure() -> Result<()> {
    use crate::recovery::runtime::dataset_authority::reads;
    let root = tempfile::tempdir()?;
    let mut held = None;
    observe(&mut held, |_, first| {
        reads::directory(root.path())?;
        Ok(((), first))
    })?;
    fs::write(root.path().join("foreign"), b"unexpected")?;
    let error = observe::<()>(&mut held, |_, _| Err("后验失败".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("后验失败") && error.contains("目录成员漂移"));
    assert!(!reads::is_active());
    Ok(())
}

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
