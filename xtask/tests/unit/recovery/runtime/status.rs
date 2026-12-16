use super::*;
use std::fs;

#[test]
fn first_measurement_launch_requires_same_receipt_registration_and_authority() -> Result<()> {
    let binding =
        json!({"registration":{"sha256":"a".repeat(64)},"target_plan":{"sha256":"b".repeat(64)}});
    let source = |value: Value| -> Result<document::Document> {
        Ok(document::Document {
            path: "measurement.json".into(),
            raw: document::canonical_bytes(&value)?,
            value,
        })
    };
    let receipt = source(json!({
        "format_version":2,"kind":"b1-measurement-data-source","restore_qualified":false,
        "runtime_registration":binding["registration"],"target_plan":binding["target_plan"],
        "scope_id":"candidate","measurement_sha256":"c".repeat(64)
    }))?;
    let request = json!({
        "authority":{"kind":"b1-measurement-runtime-authority","restore_qualified":false,
            "scope_id":"candidate","measurement_sha256":"c".repeat(64)},
        "registration":binding,"digests":{"bindings":receipt.sha256()}
    });
    require_materialized_launch(&binding, &request, &receipt)?;
    for (path, replacement) in [
        ("/authority/kind", json!("restore-runtime-authority")),
        ("/authority/restore_qualified", json!(true)),
        ("/authority/measurement_sha256", json!("d".repeat(64))),
        ("/registration/registration/sha256", json!("e".repeat(64))),
        ("/digests/bindings", json!("f".repeat(64))),
    ] {
        let mut changed = request.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(require_materialized_launch(&binding, &changed, &receipt).is_err());
    }
    for (path, replacement) in [
        ("/format_version", json!(1)),
        ("/format_version", json!(3)),
        ("/kind", json!("restore-runtime")),
        ("/scope_id", json!("other")),
        ("/restore_qualified", json!(true)),
        ("/runtime_registration/sha256", json!("d".repeat(64))),
        ("/target_plan/sha256", json!("e".repeat(64))),
    ] {
        let mut changed = receipt.value.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        let changed = source(changed)?;
        let mut rebound = request.clone();
        rebound["digests"]["bindings"] = json!(changed.sha256());
        assert!(require_materialized_launch(&binding, &rebound, &changed).is_err());
    }
    Ok(())
}

#[test]
fn measurement_successors_cannot_switch_source_or_cross_restore_roles() -> Result<()> {
    let first = json!({
        "authority":{"kind":"b1-measurement-runtime-authority","restore_qualified":false,
            "scope_id":"candidate","measurement_sha256":"c".repeat(64)},
        "paths":{"bindings":"a.json"},"digests":{"bindings":"d".repeat(64)}
    });
    let history = [json!({"request":first})];
    let mut next = first.clone();
    next["paths"]["frontend_build"] = json!("another-build.json");
    require_measurement_continuity(&first, &history, &next)?;
    for (field, replacement) in [
        ("/authority/kind", json!("restore-runtime-authority")),
        ("/authority/restore_qualified", json!(true)),
        ("/authority/scope_id", json!("other")),
        ("/authority/measurement_sha256", json!("e".repeat(64))),
        ("/paths/bindings", json!("b.json")),
        ("/digests/bindings", json!("f".repeat(64))),
    ] {
        let mut changed = next.clone();
        *changed.pointer_mut(field).unwrap() = replacement;
        assert!(require_measurement_continuity(&first, &history, &changed).is_err());
        assert!(require_measurement_continuity(&changed, &[], &first).is_err());
        let extra = [history[0].clone(), json!({"request":changed})];
        assert!(require_measurement_continuity(&first, &extra, &next).is_err());
    }
    Ok(())
}

#[test]
fn status_derived_from_all_three_observations_preserves_terminal_states() {
    let observe = |states: [&str; 3]| {
        json!({
            "api":{"state":states[0]},
            "worker":{"state":states[1]},
            "frontend":{"state":states[2]},
        })
    };
    for (persisted, states, expected) in [
        ("starting", ["running", "running", "running"], "running"),
        ("running", ["running", "stopped", "pending"], "degraded"),
        ("running", ["stopped", "stopped", "stopped"], "exited"),
        ("starting", ["pending", "stopped", "pending"], "interrupted"),
        (
            "start_failed",
            ["pending", "stopped", "stopped"],
            "start_failed",
        ),
        ("stopped", ["pending", "stopped", "stopped"], "stopped"),
        (
            "cleanup_failed",
            ["stopped", "stopped", "stopped"],
            "exited",
        ),
    ] {
        assert_eq!(derived_status(persisted, &observe(states)), expected);
    }
}

#[test]
fn status_distinguishes_first_creation_cut_and_registered_never_started() {
    let binding =
        json!({"registration":{"sha256":"a".repeat(64)},"target_plan":{"sha256":"b".repeat(64)}});
    let before = Bound {
        runtime: PathBuf::new(),
        binding: binding.clone(),
        registration: Value::Null,
        reference: PathBuf::new(),
        target: PathBuf::new(),
        endpoints: Value::Null,
        scope: Value::Null,
        independent_b1: false,
    };
    assert_eq!(
        before.operation("status").unwrap(),
        format!("runtime-status:{}:{}", "a".repeat(64), "b".repeat(64)),
    );
    assert_eq!(
        registration_reply("registered_not_started", &binding, None),
        json!({
            "format_version":1,"kind":"restore-runtime-lifecycle-result","operation":"status",
            "status":"registered_not_started","registration":binding,
        })
    );
    assert_eq!(
        registration_reply("interrupted_before_first_generation", &binding, Some(1)),
        json!({
            "format_version":1,"kind":"restore-runtime-lifecycle-result","operation":"status",
            "status":"interrupted_before_first_generation","registration":binding,"generation":1,
        })
    );
}

#[test]
fn status_rejects_non_file_receipts_and_detects_late_appearance() {
    let local = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&local).unwrap();
    let temp = tempfile::tempdir_in(local).unwrap();
    let expected = temp.path().join(STATE);
    let window = Window::begin().unwrap();
    assert!(!optional_file(&expected).unwrap());
    fs::create_dir(&expected).unwrap();
    assert!(optional_file(&expected).is_err());
    assert!(window.finish(Ok(())).is_err());
}
