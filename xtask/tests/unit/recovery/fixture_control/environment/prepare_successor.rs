use super::*;

#[test]
fn successor_secrets_keep_the_registered_application_and_execution_client() {
    let mut input = json!({"mysql-client.cnf":{"path":"source","bytes":43,"sha256":"original"}});
    for name in [
        "redis-password.txt",
        "jwt-secret.txt",
        "metrics-token.txt",
        "rustfs-access-key.txt",
        "rustfs-secret-key.txt",
        "reset-admin-password.txt",
    ] {
        input[name] = json!({"path":name,"bytes":20,"sha256":"original"});
    }
    let mut expected = input.clone();
    expected["mysql-client.cnf"]["path"] = json!("execution");
    let client = &expected["mysql-client.cnf"];
    verify_secrets(&input, client, &expected).unwrap();
    for name in input.as_object().unwrap().keys() {
        for field in ["bytes", "sha256"] {
            let mut changed = input.clone();
            changed[name][field] = Value::Null;
            assert!(verify_secrets(&changed, client, &expected).is_err());
        }
    }
    assert!(verify_secrets(&input, &input["mysql-client.cnf"], &expected).is_err());
    input["jwt-secret.txt"]["path"] = json!("other");
    assert!(verify_secrets(&input, client, &expected).is_err());
}

#[test]
fn successor_readback_checks_the_entire_private_configuration_without_echoing_it() {
    let settings = json!({"settings":{"scope_id":"next","database.primary":{"database":"next_control"},"jobs":{"scheduler_enabled":false}},
        "targets":[{"key":"shared","kind":"mysql","mode":"shared","host":"localhost","port":3306,"database":"next_shared","tls_mode":"required"}]});
    let client = json!({"username":"fixture","password":"private-placeholder"});
    let mut actual = parsed(
        configuration::text(&settings).unwrap()["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    for path in ["/database/primary", "/tenant_data/targets/0"] {
        for key in ["username", "password"] {
            actual.pointer_mut(path).unwrap()[key] = client[key].clone();
        }
    }
    verify_render(&settings, &client, &actual).unwrap();
    for path in [
        "/scope_id",
        "/jobs/scheduler_enabled",
        "/database/primary/username",
        "/tenant_data/targets/0/password",
        "/tenant_data/targets/0/database",
    ] {
        let mut changed = actual.clone();
        *changed.pointer_mut(path).unwrap() = json!("private-placeholder-changed");
        assert!(
            !verify_render(&settings, &client, &changed)
                .unwrap_err()
                .to_string()
                .contains("private-placeholder")
        );
    }
}
