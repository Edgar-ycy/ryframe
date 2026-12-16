use super::*;

fn directory() -> &'static Path {
    Path::new(if cfg!(windows) {
        r"C:\isolated\sample.observations"
    } else {
        "/isolated/sample.observations"
    })
}

fn reports() -> (Value, Value) {
    let previous = json!({"failed":{"path":"original"},"writes":{"objects":39},
        "bindings":{"runtime_registration":{"sha256":"1".repeat(64)}},
        "manifest":{"path":"original-manifest"},"before":{"path":"previous-image"},
        "observed":{"state":{"present":39,"missing":217}}});
    let mut current = previous.clone();
    current["observed"] = json!({
        "format_version":2,"kind":resumed::KIND,
        "restore_qualified":false,"automatic_retry_permitted":false,
        "failed":previous["failed"],"verified_objects":256,
        "product_observation":{"path":directory().join("product.json"),"bytes":11,"sha256":"b".repeat(64)}
    });
    (previous, current)
}

#[test]
fn registration_review_cannot_issue_measurement_or_authorize_writes() -> Result<()> {
    let (previous, mut current) = reports();
    assert!(take_review(current.clone(), &previous).is_err());
    current["observed"] = json!({
        "kind":"measurement-registration-review","status":"running",
        "write_authorized":false,"restore_qualified":false,"measurement_issued":false,
        "remote_writes":0,
    });
    for status in ["running", "failed"] {
        current["observed"]["status"] = json!(status);
        assert_eq!(
            take_review(current.clone(), &previous)?,
            current["observed"]
        );
        assert!(take_copy(current.clone(), &previous, directory()).is_err());
    }
    for (name, invalid) in [
        ("status", json!("data_verified")),
        ("remote_writes", json!(1)),
        ("measurement_issued", json!(true)),
        ("write_authorized", json!(true)),
        ("restore_qualified", json!(true)),
    ] {
        let mut changed = current.clone();
        changed["observed"][name] = invalid;
        assert!(take_review(changed, &previous).is_err(), "{name}");
    }
    current["bindings"]["runtime_registration"]["sha256"] = json!("a".repeat(64));
    assert!(take_review(current, &previous).is_err());
    Ok(())
}

#[test]
fn certify_returns_only_the_new_projection_and_preserves_every_historical_binding() -> Result<()> {
    let (previous, current) = reports();
    let copy = take_copy(current.clone(), &previous, directory())?;
    assert_eq!(copy, current["observed"]);
    assert_eq!(previous["observed"]["state"]["present"], 39);
    assert_eq!(copy["restore_qualified"], false);
    assert!(copy.get("writes").is_none());
    for key in [
        "failed", "writes", "bindings", "manifest", "before", "extra",
    ] {
        let mut changed = current.clone();
        changed[key] = json!({"changed":true});
        assert!(take_copy(changed, &previous, directory()).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn certify_rejects_replay_success_substitution_and_foreign_product_evidence() {
    let (previous, current) = reports();
    for (field, value) in [
        ("kind", json!("external_copy_completed")),
        ("format_version", json!(1)),
        ("restore_qualified", json!(true)),
        ("automatic_retry_permitted", json!(true)),
        ("verified_objects", json!(255)),
        ("failed", Value::Null),
        (
            "product_observation",
            json!({"path":directory().join("previous.json"),"bytes":11,"sha256":"b".repeat(64)}),
        ),
    ] {
        let mut changed = current.clone();
        changed["observed"][field] = value;
        assert!(
            take_copy(changed, &previous, directory()).is_err(),
            "{field}"
        );
    }
    assert!(take_copy(json!({}), &previous, directory()).is_err());
    assert!(take_copy(current, &json!({}), directory()).is_err());
}

#[test]
fn certify_requires_the_same_directory_and_the_entire_original_plan() -> Result<()> {
    let work = directory().join("work");
    let original = json!({"work_dir":work,"target":{"scope_id":"scope","api_url":"original"}});
    check_selection(&work, &original, &work, &original)?;
    assert!(check_selection(&work, &original, &directory().join("other"), &original).is_err());
    let mut changed = original.clone();
    changed["target"]["api_url"] = json!("other");
    assert!(check_selection(&work, &original, &work, &changed).is_err());
    Ok(())
}
