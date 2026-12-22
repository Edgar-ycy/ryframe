use super::*;

fn preview() -> (Value, Value, Value) {
    let client = json!({"path":"test-client.cnf"});
    let databases = KEYS
        .iter()
        .map(|(key, _, mode)| {
            json!({
                "key":key, "mode":mode, "host":"127.0.0.1", "port":PORT,
                "database":format!("ryframe_fx_v1p16r5_candidate_{}",key.replace('-', "_")),
                "connection_file":client["path"], "expected_server_uuid":UUID,
            })
        })
        .collect::<Vec<_>>();
    let review = json!({
        "kind":Kind::MEASUREMENT, "id":"fixture-v1p16r5", "future_root":"new",
        "measurement_secret_set":"current", "services":{
            "rustfs":{"api":"http://127.0.0.1:34724","console":"http://127.0.0.1:34725"},
            "redis":{"endpoint":"127.0.0.1:34726"}
        },
        "scopes":{"candidate":{
            "scope_id":SCOPE, "databases":databases,
            "api_url":"http://127.0.0.1:34721",
            "worker_ready_url":"http://127.0.0.1:34722/readyz",
            "frontend_url":"http://127.0.0.1:34723"
        }}
    });
    let old = json!({"future_root":"previous","measurement_secret_set":"previous"});
    (review, old, json!({"receipt":"current","client":client}))
}

#[test]
fn exact_projection_keeps_database_roles_and_rejects_missing_authority() -> Result<()> {
    let (mut review, old, secrets) = preview();
    let initial = review.clone();
    isolated(&review, &old, &secrets)?;
    verify(Path::new("."), &review, &secrets)?;
    assign(&mut review, json!("sealed"))?;
    isolated(&review, &old, &secrets)?;
    let rows = &review["scopes"]["candidate"]["databases"];
    for (slot, name) in NAMES.iter().enumerate() {
        let mut expected = initial["scopes"]["candidate"]["databases"][slot].clone();
        expected["database"] = json!(name);
        assert_eq!(rows[slot], expected);
    }
    let mut reversed = review.clone();
    reversed["scopes"]["candidate"]["databases"]
        .as_array_mut()
        .unwrap()
        .swap(2, 3);
    assert!(isolated(&reversed, &old, &secrets).is_err());
    for (field, value) in [
        ("/kind", json!(Kind::CANDIDATE)),
        ("/id", json!("fixture-v1p16r4")),
        (
            "/scopes/candidate/scope_id",
            json!("fixture-candidate-v1p14r4next"),
        ),
        ("/scopes/candidate/databases/0/database", json!(NAMES[1])),
        (
            "/scopes/candidate/databases/0/database",
            json!(NAMES[0].to_ascii_uppercase()),
        ),
        (
            "/scopes/candidate/databases/0/database",
            json!("ryframe_fx_v1p16r4_candidate_shared_control"),
        ),
        (
            "/scopes/candidate/databases/0/expected_server_uuid",
            json!("other"),
        ),
        (
            "/scopes/candidate/databases/1/connection_file",
            json!("other.cnf"),
        ),
        ("/scopes/candidate/api_url", json!("http://127.0.0.1:34666")),
        ("/services/redis/endpoint", json!("127.0.0.1:34416")),
        ("/services/rustfs/api", json!("http://127.0.0.1:34536")),
        ("/future_root", json!("previous/nested")),
    ] {
        let mut changed = review.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(isolated(&changed, &old, &secrets).is_err(), "{field}");
    }
    review
        .as_object_mut()
        .unwrap()
        .remove("registered_databases");
    assert!(verify(Path::new("."), &review, &secrets).is_err());
    Ok(())
}

#[test]
fn descriptor_cannot_choose_another_database_or_proof() -> Result<()> {
    let input = json!({
        "format_version":1, "kind":"p16-registered-databases", "plan_id":"v1p16r5",
        "scope_id":SCOPE, "server_uuid":UUID, "port":PORT,
        "allocation":"allocation", "verified":"verified", "client":"client",
        "databases":{"shared-control":"ryframe_b1dx61124_ctl","shared":"ryframe_b1dx61124_shr",
            "dedicated-a":"ryframe_b1dx61124_da","dedicated-b":"ryframe_b1dx61124_db"}
    });
    let check = |value: &Value| {
        check_descriptor(
            value,
            &input["allocation"],
            &input["verified"],
            &input["client"],
        )
    };
    check(&input)?;
    for field in [
        "/allocation",
        "/verified",
        "/client",
        "/server_uuid",
        "/port",
        "/databases/shared",
        "/plan_id",
    ] {
        let mut changed = input.clone();
        *changed.pointer_mut(field).unwrap() = json!("replacement");
        assert!(check(&changed).is_err(), "{field}");
    }
    let mut changed = input.clone();
    changed["allow_write"] = json!(true);
    assert!(check(&changed).is_err());
    Ok(())
}

fn material(seed: usize) -> Value {
    let path = std::env::temp_dir().join(format!("test-{seed}"));
    let client = json!({"path":path.join("mysql-client.cnf"),"sha256":"1".repeat(64),"bytes":160});
    let mut files = json!({"mysql-client.cnf":client});
    for i in 0..6 {
        files[format!("file-{i}")] =
            json!({"path":path.join(format!("{i}")),"bytes":1,"sha256":format!("{:064x}",seed+i)});
    }
    json!({"source":{"mysql_client":client},"files":files})
}

#[test]
fn only_the_original_client_can_be_shared() -> Result<()> {
    let old = material(10);
    let current = material(20);
    let frozen = &current["files"]["mysql-client.cnf"];
    credentials(&old, &current, frozen)?;
    let mut wrong = current.clone();
    wrong["source"]["mysql_client"]["sha256"] = json!("2".repeat(64));
    assert!(credentials(&old, &wrong, frozen).is_err());
    let mut reused = current.clone();
    reused["files"]["file-1"] = old["files"]["file-5"].clone();
    assert!(credentials(&old, &reused, frozen).is_err());
    Ok(())
}

#[test]
fn original_exact_grants_and_empty_target_must_both_match() -> Result<()> {
    let original = json!({"stage":"completed","scope":"candidate-b1dx61124-r1",
        "authority":{"endpoint":"127.0.0.1:34410"},"uuid":UUID,"four_exact_schema_grants_verified":true,
        "business_schema_count":0,"schema_names":NAMES,"graceful_shutdown":true,"job_empty":true,"remaining_listeners":0});
    let mut grants = vec!["*.*".to_owned()];
    for key in ["ctl", "da", "db", "shr"] {
        grants.push(format!(r"`ryframe\_b1dx61124\_{key}`.*"));
    }
    let mut existing = Vec::new();
    for key in ["dedicated_a", "dedicated_b", "shared", "shared_control"] {
        grants.push(format!(
            r"`ryframe\_fx\_v1p16r4\_candidate\_{}`.*",
            key.replace('_', r"\_")
        ));
        existing.push(format!("existing ryframe_fx_v1p16r4_candidate_{key}"));
    }
    let current = json!({"instance":UUID,"ssl_mode":"VERIFY_CA","tls":"TLS_AES_256_GCM_SHA384",
        "global":"USAGE","recorded_at":"2026-12-22T12:29:51.8154974+08:00",
        "grants":grants,"existing":existing});
    receipts(&original, &current)?;
    for (key, value) in [
        ("/existing/0", json!("existing ryframe_b1dx61124_ctl")),
        ("/instance", json!("other")),
        ("/ssl_mode", json!("DISABLED")),
        ("/grants/1", json!("`ryframe_b1dx61124_ctl`.*")),
        ("/global", json!("ALL")),
    ] {
        let mut changed = current.clone();
        *changed.pointer_mut(key).unwrap() = value;
        assert!(receipts(&original, &changed).is_err(), "{key}");
    }
    Ok(())
}
