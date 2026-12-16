use super::*;
use std::cell::Cell;

#[test]
fn guarded_failure_prevents_launch_and_keeps_action_failure_on_final_check() {
    let allowed = Cell::new(false);
    let guard = || -> Result<()> {
        if allowed.get() {
            Ok(())
        } else {
            Err("已失锁".into())
        }
    };
    let calls = Cell::new(0);
    let attempt = || -> Result<()> {
        calls.set(calls.get() + 1);
        allowed.set(false);
        Err("启动结果未知".into())
    };
    assert!(guarded(&guard, attempt).is_err());
    assert_eq!(calls.get(), 0);
    allowed.set(true);
    let error = guarded(&guard, attempt).unwrap_err().to_string();
    assert!(error.contains("已失锁") && error.contains("启动结果未知"));
    assert_eq!(calls.get(), 1);
}

#[test]
fn previous_generation_changes_only_the_process_and_run_id() -> Result<()> {
    let request = json!({"format_version":3,"scope_id":"services-fixture-seed-v1p14r4",
        "port":20001,"previous_identity":{"pid":9},"previous_run_id":"first",
        "configuration":{"sha256":"a".repeat(64)},"password":"synthetic"});
    let previous = json!({"request_sha256":digest::plan_hash(&request)?,
        "process":{"pid":12,"started":"19"},"redis":{"run_id":"second"}});
    let next = next_request(request.clone(), &previous)?;
    let mut expected = request.clone();
    expected["previous_identity"] = previous["process"].clone();
    expected["previous_run_id"] = json!("second");
    assert!(next == expected);
    for field in [
        "port",
        "scope_id",
        "password",
        "configuration",
        "previous_identity",
    ] {
        let mut changed = request.clone();
        changed[field] = Value::Null;
        assert!(next_request(changed, &previous).is_err(), "{field}");
    }
    let mut other = request;
    other["scope_id"] = json!("services-fixture-candidate-v1p16r4");
    let mut other_runtime = previous;
    other_runtime["request_sha256"] = json!(digest::plan_hash(&other)?);
    assert!(next_request(other, &other_runtime).is_err());
    Ok(())
}

#[test]
fn dual_authority_rejects_swapped_requests_and_partial_failure_evidence() -> Result<()> {
    let terminal = json!({"format_version":1,"kind":"candidate-dual-service-terminal",
        "remote_writes":0,"restart_authorized":false,"normal_shutdown_proof":null,
        "rustfs":{"stopped":{"sha256":"a"}},"source_export":{"sha256":"b"}});
    let old = json!({"format_version":1,"kind":"devex-clone-fresh-target","side":"candidate",
        "target":{"scope_id":"fixture-candidate-v1p14r4"},"storage":{"redis":{"port":20001}},
        "candidate_relationship":{"sha256":"old"},"review":{"sha256":"old-review"}});
    let new = json!({"format_version":2,"kind":"devex-clone-fresh-target-successor","side":"candidate",
        "target":{"scope_id":"new"},"reset":{"sentinel_key":"new-sentinel"},
        "storage":old["storage"],"review":{"sha256":"new-review"}});
    let relation = json!({"source_export":{"result":terminal["source_export"]},
        "original_relationship":old["candidate_relationship"],"original_review":old["review"],
        "review":new["review"],"target":{"scope_id":"new","sentinel_key":"new-sentinel"}});
    check_inputs(&terminal, &old, &new, &relation)?;
    for key in [
        "kind",
        "restart_authorized",
        "source_export",
        "rustfs",
        "normal_shutdown_proof",
    ] {
        let mut changed = terminal.clone();
        changed.as_object_mut().unwrap().remove(key);
        assert!(
            check_inputs(&changed, &old, &new, &relation).is_err(),
            "{key}"
        );
    }
    for key in [
        "kind",
        "format_version",
        "review",
        "target",
        "storage",
        "reset",
    ] {
        let mut changed = new.clone();
        changed[key] = Value::Null;
        assert!(
            check_inputs(&terminal, &old, &changed, &relation).is_err(),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn new_process_and_authentication_generation_are_both_mandatory() -> Result<()> {
    let old = json!({"process":{"started":"10"},"redis":{"run_id":"b".repeat(40)}});
    let new = json!({"supervisor":{"started":"11"},"process":{"started":"12"},
        "redis":{"run_id":"a".repeat(40)},"facts":{"run_id":"a".repeat(40)}});
    check_generation(&old, &new)?;
    for (path, value) in [
        ("/supervisor/started", "10"),
        ("/process/started", "11"),
        ("/facts/run_id", "old"),
    ] {
        let mut changed = new.clone();
        *changed.pointer_mut(path).unwrap() = json!(value);
        assert!(check_generation(&old, &changed).is_err(), "{path}");
    }
    let mut same = new;
    same["redis"]["run_id"] = json!("b".repeat(40));
    same["facts"]["run_id"] = json!("b".repeat(40));
    assert!(check_generation(&old, &same).is_err());
    Ok(())
}

#[test]
fn three_namespace_images_reject_collision_owner_session_or_sentinel() -> Result<()> {
    let source = json!({"source":{"scope_id":"seed"}});
    let after = json!({"image":{"redis":{"owner":"ryframe-owner:v1:seed:redis","sentinel":"devex-fresh:seed"}}});
    let candidate = |name: &str| {
        json!({"id":name,"target":{"scope_id":name},
        "reset":{"sentinel_key":format!("ryframe:devex-fresh:{name}:sentinel"),
        "sentinel_value":format!("devex-fresh:{name}")}})
    };
    let old = candidate("old");
    let new = candidate("new");
    let all = scopes(&source, &after, &old, &new)?;
    for other in ["seed", "old"] {
        assert!(scopes(&source, &after, &old, &candidate(other)).is_err());
    }
    let mut changed = new;
    changed["reset"]["sentinel_key"] = old["reset"]["sentinel_key"].clone();
    assert!(scopes(&source, &after, &old, &changed).is_err());
    let runtime = json!({"process":{"pid":123},"redis":{"run_id":"current"}});
    for scope in &all {
        let expected = empty(&runtime, scope)?;
        require_empty("candidate", &expected, &expected)?;
        assert_eq!(
            expected["image"],
            json!({"keys":[],"owner":null,"sentinel":null})
        );
        for (field, value) in [
            ("keys", json!(["session"])),
            ("owner", json!("owner")),
            ("sentinel", json!("marker")),
        ] {
            let mut actual = expected.clone();
            actual["image"][field] = value;
            assert!(require_empty("candidate", &expected, &actual).is_err());
        }
    }
    Ok(())
}
