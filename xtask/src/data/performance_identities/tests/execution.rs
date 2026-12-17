use super::test_fixture::Fixture;
use super::{evidence, execution, ledger::Ledger, run_lock::RunLock};
use crate::Result;
use serde_json::json;
use std::fs;

pub(super) fn execute(
    fixture: &mut Fixture,
    mode: &str,
    checkpoint: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<serde_json::Value> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(execution::execute(
            &fixture.plan,
            &fixture.root(),
            mode,
            &uuid::Uuid::new_v4().to_string(),
            &mut fixture.context,
            checkpoint,
        ))
}
fn apply(fixture: &mut Fixture) {
    execute(fixture, "apply", &mut |_| Ok(())).unwrap();
}

#[test]
fn rejected_api_successor_leaves_the_prepared_identity_inventory_unchanged() {
    let mut fixture = Fixture::new();
    apply(&mut fixture);
    let state = fixture.root();
    let ledger = state.join("ledger.json");
    let before = fs::read(&ledger).unwrap();
    let files = || {
        fs::read_dir(&state)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let original_files = files();
    let plan = fixture.directory.join("verify-plan.json");
    evidence::new(&plan, &fixture.plan).unwrap();
    let digest = evidence::hash(fs::read(&plan).unwrap());
    let error = super::execute_at(
        &plan,
        &state,
        "verify",
        &uuid::Uuid::new_v4().to_string(),
        Some(&digest),
        |environment| {
            assert_eq!(
                environment["runtime"],
                fixture.plan["environment"]["runtime"]
            );
            Err("测试 API 后继身份未通过".into())
        },
        &mut |_| Ok(()),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(error, "测试 API 后继身份未通过");
    assert_eq!(fs::read(&ledger).unwrap(), before);
    assert_eq!(files(), original_files);
}

#[test]
fn native_apply_then_verify_keeps_all_writes_and_exact_ordinary_sessions() {
    let mut fixture = Fixture::new();
    apply(&mut fixture);
    assert_eq!(fixture.ledger()["status"], "prepared");
    assert_eq!(fixture.ledger()["entries"].as_array().unwrap().len(), 622);
    assert_eq!(fixture.context.data.borrow().writes, 622);
    assert!(!fs::read_dir(fixture.root()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("verified-")
    }));
    let value = execute(&mut fixture, "verify", &mut |_| Ok(())).unwrap();
    assert_eq!(value["status"], "verified");
    assert!(value.get("proof").is_none());
    let state = fixture.ledger();
    let receipt = evidence::parse(
        &fs::read(
            fixture
                .root()
                .join(state["verified_receipt"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["identities"].as_array().unwrap().len(), 200);
    assert_eq!(receipt["templates"].as_array().unwrap().len(), 10);
    assert_eq!(receipt["message_audience"].as_array().unwrap().len(), 10);
    assert!(
        !serde_json::to_string(&receipt)
            .unwrap()
            .contains("Fixture-User!123")
    );
    let data = fixture.context.data.borrow();
    assert_eq!(data.sessions, data.closed);
    assert_eq!(data.writes, 622);
    assert_eq!(data.created_observations, 200);
    assert_eq!(data.activated_observations, 200);
    for secret in [
        "Fixture-User!123",
        "Fixture-Admin!123",
        "Fixture-Database!123",
        "fixture-secret",
    ] {
        assert!(
            !serde_json::to_string(&fixture.plan)
                .unwrap()
                .contains(secret)
        );
        assert!(!serde_json::to_string(&state).unwrap().contains(secret));
        assert!(!serde_json::to_string(&receipt).unwrap().contains(secret));
        assert!(!serde_json::to_string(&value).unwrap().contains(secret));
        for entry in fs::read_dir(fixture.root()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                assert!(
                    !String::from_utf8_lossy(&fs::read(entry.path()).unwrap()).contains(secret)
                );
            }
        }
    }
}
#[test]
fn confirmed_group_prefix_resumes_without_repeating_remote_writes() {
    let mut fixture = Fixture::new();
    // 11 次预检关闭，再在 system 组的首个改密会话关闭后终止。
    fixture.context.data.borrow_mut().fail_close_at = Some(12);
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.context.data.borrow().writes, 5);
    assert_eq!(fixture.ledger()["status"], "applying");
    fixture.context.data.borrow_mut().fail_close_at = None;
    apply(&mut fixture);
    assert_eq!(fixture.context.data.borrow().writes, 622);
}
#[test]
fn committed_unknown_write_marks_reconciliation_and_never_replays() {
    let mut fixture = Fixture::new();
    fixture.context.data.borrow_mut().fail_operation = Some("post_system_users".into());
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.ledger()["status"], "needs-reconciliation");
    let before = fixture.context.data.borrow().writes;
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    assert!(execute(&mut fixture, "verify", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.context.data.borrow().writes, before);
}

#[test]
fn mismatched_creation_evidence_preserves_the_open_intent_without_replay() {
    for (bad_id, bad_flag, response_flag) in [
        (true, false, None),
        (false, true, None),
        (false, false, Some(false)),
    ] {
        let mut fixture = Fixture::new();
        {
            let mut data = fixture.context.data.borrow_mut();
            data.bad_created_id = bad_id;
            data.bad_created_password_flag = bad_flag;
            data.creation_response_password_flag = response_flag;
        }

        assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
        let ledger = fixture.ledger();
        assert_eq!(ledger["status"], "needs-reconciliation");
        assert_eq!(ledger["entries"].as_array().unwrap().len(), 3);
        assert_eq!(ledger["entries"][2]["operation"], "post_system_users");
        assert_eq!(ledger["entries"][2]["phase"], "started");
        assert_eq!(ledger["users"], json!({}));
        assert_eq!(
            fixture.context.data.borrow().created_observations,
            usize::from(response_flag.is_none())
        );
        assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
        let data = fixture.context.data.borrow();
        assert_eq!(data.writes, 3);
        assert_eq!(data.sessions, data.closed);
    }
}

#[test]
fn contradictory_activation_evidence_prevents_prepared_publication() {
    for (bad_database_flag, detail_flag) in [(true, None), (false, Some(true))] {
        let mut fixture = Fixture::new();
        {
            let mut data = fixture.context.data.borrow_mut();
            data.bad_activated_password_flag = bad_database_flag;
            data.detail_response_password_flag = detail_flag;
        }

        assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
        let ledger = fixture.ledger();
        assert_eq!(ledger["status"], "applying");
        assert_eq!(ledger["entries"].as_array().unwrap().len(), 5);
        assert_eq!(ledger["entries"][4]["phase"], "confirmed");
        let data = fixture.context.data.borrow();
        assert_eq!(data.writes, 5);
        assert_eq!(
            data.activated_observations,
            usize::from(detail_flag.is_none())
        );
        assert_eq!(data.sessions, data.closed);
    }
}
#[test]
fn ownership_and_process_drift_fail_before_first_mutation() {
    for drift in [false, true] {
        let mut fixture = Fixture::new();
        if drift {
            fixture.context.data.borrow_mut().drift_inspection = Some(2);
        } else {
            fixture.context.data.borrow_mut().fail_inspection = Some(1);
        }
        assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
        assert_eq!(fixture.context.data.borrow().writes, 0);
        if !drift {
            assert_eq!(fixture.context.data.borrow().sessions, 0);
        }
    }
}
#[test]
fn invalid_activation_is_unknown_and_ordinary_authority_cannot_publish() {
    let mut fixture = Fixture::new();
    fixture.context.data.borrow_mut().bad_fragment = true;
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.ledger()["status"], "needs-reconciliation");
    let mut fixture = Fixture::new();
    apply(&mut fixture);
    fixture.context.data.borrow_mut().bad_ordinary = true;
    assert!(execute(&mut fixture, "verify", &mut |_| Ok(())).is_err());
    assert_eq!(fixture.ledger()["status"], "verifying");
    fixture.context.data.borrow_mut().bad_ordinary = false;
    execute(&mut fixture, "verify", &mut |_| Ok(())).unwrap();
}
#[path = "templates.rs"]
mod templates;
#[test]
fn every_publication_boundary_recovers_without_remote_sessions() {
    for boundary in [
        "receipt-boundary",
        "ledger-boundary",
        "outer-result-boundary",
    ] {
        let mut fixture = Fixture::new();
        apply(&mut fixture);
        assert!(
            execute(&mut fixture, "verify", &mut |stage| if stage == boundary {
                Err("模拟崩溃".into())
            } else {
                Ok(())
            })
            .is_err()
        );
        let before = (
            fixture.context.data.borrow().sessions,
            fixture.context.data.borrow().inspections,
        );
        assert_eq!(
            execute(&mut fixture, "verify", &mut |_| Ok(())).unwrap()["status"],
            "verified"
        );
        assert_eq!(
            before,
            (
                fixture.context.data.borrow().sessions,
                fixture.context.data.borrow().inspections
            )
        );
    }
}
#[test]
fn resume_rechecks_template_and_rejects_receipt_tampering_or_another_root() {
    for case in ["template", "receipt", "root"] {
        let mut fixture = Fixture::new();
        apply(&mut fixture);
        assert!(execute(&mut fixture, "verify", &mut |_| Err("模拟崩溃".into())).is_err());
        let token = uuid::Uuid::new_v4().to_string();
        let mut ledger = Ledger::open(&fixture.plan, &fixture.root(), "verify", &token).unwrap();
        let (intent, _) = ledger.names();
        ledger.close().unwrap();
        let path = fixture.root().join(intent);
        let mut value = evidence::parse(&fs::read(&path).unwrap()).unwrap();
        match case {
            "template" => fs::write(
                value["receipt"]["templates"][0]["path"].as_str().unwrap(),
                "changed",
            )
            .unwrap(),
            "receipt" => {
                value["receipt"]["identities"][0]["user_id"] = json!("999999");
                fs::write(&path, evidence::encode(&value).unwrap()).unwrap();
            }
            _ => {
                value["identity_state"] = json!(fixture.directory.join("another-root"));
                fs::write(&path, evidence::encode(&value).unwrap()).unwrap();
            }
        }
        let before = fixture.context.data.borrow().sessions;
        assert!(execute(&mut fixture, "verify", &mut |_| Ok(())).is_err());
        assert_eq!(before, fixture.context.data.borrow().sessions);
    }
}
#[test]
fn unexpected_publication_blocks_both_operations_and_remains_untouched() {
    let mut fixture = Fixture::new();
    apply(&mut fixture);
    let path = fixture.root().join("verified-unexpected.json");
    fs::write(&path, "evidence").unwrap();
    for mode in ["apply", "verify"] {
        assert!(execute(&mut fixture, mode, &mut |_| Ok(())).is_err());
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "evidence");
}
#[test]
fn lock_replacement_and_incomplete_release_remain_closed() {
    for boundary in ["before-claim", "claimed"] {
        let fixture = Fixture::new();
        fs::create_dir(fixture.root()).unwrap();
        let lock = RunLock::acquire(
            &fixture.root(),
            &fixture.plan,
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        assert!(
            lock.release_with(&mut |stage, path| {
                if stage == boundary {
                    fs::rename(path, path.with_extension("displaced")).unwrap();
                    fs::write(path, "replacement").unwrap();
                }
                Ok(())
            })
            .is_err()
        );
        assert!(
            RunLock::acquire(
                &fixture.root(),
                &fixture.plan,
                &uuid::Uuid::new_v4().to_string()
            )
            .is_err()
        );
    }
}
#[test]
fn old_owner_preserves_new_lock_and_complete_release_can_reacquire() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root()).unwrap();
    let lock = RunLock::acquire(
        &fixture.root(),
        &fixture.plan,
        &uuid::Uuid::new_v4().to_string(),
    )
    .unwrap();
    lock.release_with(&mut |stage, _| {
        if stage == "claimed" {
            fs::write(fixture.root().join("lock"), "next-owner").unwrap();
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(fixture.root().join("lock")).unwrap(),
        "next-owner"
    );
    fs::remove_file(fixture.root().join("lock")).unwrap();
    RunLock::acquire(
        &fixture.root(),
        &fixture.plan,
        &uuid::Uuid::new_v4().to_string(),
    )
    .unwrap()
    .release()
    .unwrap();
}

#[test]
fn private_configuration_drift_and_connection_target_changes_fail_closed() {
    let fixture = Fixture::new();
    let private = super::plan::load(&fixture.plan, &crate::workspace::root_dir()).unwrap();
    let connection = &private["database"]["targets"][0]["connection"];
    let mut target = connection.clone();
    target["key"] = json!("shared");
    target["kind"] = json!("mysql");
    target["mode"] = json!("shared");
    let table = json!({"scope_id":private["scope_id"],"cors":{"allow_origins":["http://127.0.0.1:4199"]},"database":{"primary":private["database"]["control"]},"tenant_data":{"targets":[target]}});
    super::inspection::bindings(&private, &table).unwrap();
    for (key, value) in [
        ("database", json!("other")),
        ("username", json!("other")),
        ("password", json!("changed-secret")),
        ("port", json!(3307)),
        ("host", json!("localhost")),
        ("tls_mode", json!("disabled")),
        ("mode", json!("dedicated")),
        ("kind", json!("control")),
        ("key", json!("other")),
    ] {
        let mut changed = table.clone();
        changed["tenant_data"]["targets"][0][key] = value;
        let failure = super::inspection::bindings(&private, &changed)
            .unwrap_err()
            .to_string();
        assert!(!failure.contains("changed-secret"));
    }
    let path = fixture.plan["configuration"]["path"].as_str().unwrap();
    fs::write(path, "changed-secret").unwrap();
    let failure = super::plan::load(&fixture.plan, &crate::workspace::root_dir())
        .unwrap_err()
        .to_string();
    assert!(!failure.contains("changed-secret"));
}

#[test]
fn quota_requires_active_exact_limits_placement_and_current_capacity() {
    let fixture = Fixture::new();
    let environment = &fixture.plan["environment"];
    let group = &fixture.plan["groups"][1];
    let row = json!({"tenant_id":group["tenant_id"],"status":"enabled","max_users":1000,"users":1,"roles":1,"max_roles":10,"target_key":"shared","placement_state":"active"});
    super::inspection::quota(&row, group, environment, "apply").unwrap();
    for (key, value) in [
        ("max_users", json!(1001)),
        ("users", json!(891)),
        ("target_key", json!("other")),
        ("placement_state", json!("maintenance")),
        ("status", json!("disabled")),
        ("roles", json!(10)),
    ] {
        let mut changed = row.clone();
        changed[key] = value;
        assert!(super::inspection::quota(&changed, group, environment, "apply").is_err());
    }
    let mut verified = row;
    verified["users"] = json!(900);
    verified["roles"] = json!(10);
    super::inspection::quota(&verified, group, environment, "verify").unwrap();
}

#[test]
fn quota_exact_prefix_requires_more_than_aggregate_counts() -> Result<()> {
    use super::{inspection::quota, measurement_quota, plan, state};

    let mut fixture = Fixture::new();
    let root = crate::workspace::root_dir();
    let mut private = plan::load(&fixture.plan, &root)?;
    let targets = measurement_quota::targets(&fixture.plan)?;
    let system_limit = measurement_quota::required_limit(&targets[0], &json!(100), &json!(1))?;
    let tenant_limit = measurement_quota::required_limit(&targets[1], &json!(20), &json!(1))?;
    assert_eq!((system_limit, tenant_limit), (101, 111));
    private["quota"]["system_max_users"] = json!(system_limit);
    private["quota"]["tenant_max_users"] = json!(tenant_limit);
    let source = fixture.directory.join("exact-private.json");
    evidence::new(&source, &private)?;
    fixture.plan = plan::create(&private, &root, &source)?;
    fixture.context.plan = fixture.plan.clone();

    // 十一组预检后，首个用户已完成改密，关闭该会话时中断。
    fixture.context.data.borrow_mut().fail_close_at = Some(12);
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    let prefix = fixture.ledger();
    state::validate(&fixture.plan, &prefix, false)?;
    assert_eq!(prefix["status"], "applying");
    assert_eq!(prefix["entries"].as_array().unwrap().len(), 5);
    assert_eq!(prefix["users"].as_object().unwrap().len(), 1);
    let environment = &fixture.plan["environment"];
    let system = &fixture.plan["groups"][0];
    let user = &system["users"][0];
    let id = prefix["users"][user["user_slot"].as_str().unwrap()]
        .as_str()
        .unwrap();
    let data = fixture.context.data.borrow();
    assert_eq!(data.users[id]["tenant_id"], system["tenant_id"]);
    assert_eq!(data.users[id]["username"], user["username"]);

    // 配额行无法区分已确认用户和外来用户，不得仅按多出的人数抵扣。
    let mut row = json!({"tenant_id":"system","status":"enabled","max_users":system_limit,
        "users":1,"roles":1,"max_roles":10});
    quota(&row, system, environment, "apply")?;
    row["users"] = json!(2);
    row["roles"] = json!(2);
    quota(&row, system, environment, "verify")?;
    assert!(quota(&row, system, environment, "apply").is_err());

    let tenant = &fixture.plan["groups"][1];
    let mut row = json!({"tenant_id":tenant["tenant_id"],"status":"enabled","max_users":tenant_limit,
        "users":1,"roles":1,"max_roles":10,"target_key":"shared","placement_state":"active"});
    quota(&row, tenant, environment, "apply")?;
    row["users"] = json!(2);
    assert!(quota(&row, tenant, environment, "apply").is_err());
    row["users"] = json!(12);
    assert!(quota(&row, tenant, environment, "verify").is_err());
    assert_eq!(data.writes, 5);
    assert_eq!(fixture.ledger(), prefix);
    Ok(())
}

#[test]
fn quota_bridge_observes_different_limits_while_identity_keeps_exact_limits() {
    use super::inspection::{QUOTA_PHASE, quota};

    let fixture = Fixture::new();
    let environment = &fixture.plan["environment"];
    let group = &fixture.plan["groups"][1];
    let before = json!({
        "tenant_id":group["tenant_id"],"status":"enabled","max_users":900,
        "users":1,"roles":1,"max_roles":10,"target_key":"shared","placement_state":"active",
    });
    quota(&before, group, environment, QUOTA_PHASE).unwrap();
    assert!(quota(&before, group, environment, "verify").is_err());
    assert!(quota(&before, group, environment, "apply").is_err());
    for (field, value) in [
        ("tenant_id", json!("unregistered")),
        ("status", json!("disabled")),
        ("max_users", json!(0)),
        ("max_users", json!("900")),
        ("users", json!(1001)),
        ("roles", json!("1")),
        ("max_roles", json!("10")),
        ("target_key", json!("other")),
        ("placement_state", json!("maintenance")),
    ] {
        let mut invalid = before.clone();
        invalid[field] = value;
        assert!(quota(&invalid, group, environment, QUOTA_PHASE).is_err());
    }
}

#[test]
fn another_plans_started_ledger_is_preserved_without_any_state_rewrite() {
    let mut fixture = Fixture::new();
    fs::create_dir(fixture.root()).unwrap();
    let path = fixture.root().join("ledger.json");
    let value = json!({
        "format_version":1,"plan_sha256":"a".repeat(64),"status":"applying",
        "roles":{},"users":{},"entries":[{"phase":"started"}]
    });
    evidence::new(&path, &value).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(execute(&mut fixture, "apply", &mut |_| Ok(())).is_err());
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fixture.context.data.borrow().sessions, 0);
}
