use super::*;

fn request() -> Value {
    let mut value = Value::Object(
        REQUEST_FIELDS
            .iter()
            .map(|key| ((*key).into(), Value::Null))
            .collect(),
    );
    value["format_version"] = json!(1);
    value["kind"] = json!(INDEPENDENT_B1_KIND);
    value["id"] = json!("independent-arm");
    value
}

#[test]
fn independent_b1_arm_input_rejects_old_kinds_and_non_exact_fields() {
    let value = request();
    assert!(validate_request(&value).is_ok());
    for kind in [
        "devex-clone-seed-arm-input",
        "devex-clone-seed-successor-arm-input",
    ] {
        let mut old = value.clone();
        old["kind"] = json!(kind);
        assert!(validate_request(&old).is_err());
    }
    let mut extra = value.clone();
    extra["target_side"] = json!("candidate");
    assert!(validate_request(&extra).is_err());
    let mut missing = value;
    missing
        .as_object_mut()
        .unwrap()
        .remove("independent_b1_review");
    assert!(validate_request(&missing).is_err());
}

#[test]
fn independent_b1_arm_input_requires_every_original_export_and_bridge_binding() {
    let mut value = request();
    let mut source = Verified {
        identity: json!({}),
        source: json!({"seed_target":{"side":"seed"},
            "review_successor":{"source_result":"source_registration"},
            "manifest":{"build_bridges":[]}}),
        state: Value::Null,
    };
    let fields = [
        ("source_registration", "source_registration"),
        ("source_rebind", "source_rebind"),
        ("source_generation", "source_generation"),
        ("review_successor", "review_successor"),
        ("source_export_result", "result"),
        ("source_export", "export"),
    ];
    for (request, original) in fields {
        value[request] = json!(request);
        source.identity[original] = json!(request);
    }
    value["build_bridges"] = json!([]);
    assert!(verify_source(&value, &source).is_ok());
    let mut candidate = value.clone();
    candidate["kind"] = json!(CANDIDATE_KIND);
    assert!(validate_request(&candidate).is_ok());
    assert!(verify_source(&candidate, &source).is_err());
    source.source["review_successor"]["kind"] =
        json!("ryframe-candidate-recovery-review-successor");
    assert!(verify_source(&candidate, &source).is_ok());
    assert!(verify_source(&value, &source).is_err());
    source.source["review_successor"]
        .as_object_mut()
        .unwrap()
        .remove("kind");
    for field in fields
        .map(|(field, _)| field)
        .into_iter()
        .chain(["build_bridges"])
    {
        let mut wrong = value.clone();
        wrong[field] = Value::Null;
        assert!(verify_source(&wrong, &source).is_err(), "{field}");
    }
}

#[test]
fn independent_b1_arm_input_rejects_reused_or_nested_local_paths() {
    let root = Path::new("bench");
    let occupied = root.join("existing");
    assert!(require_disjoint_paths(&occupied, &occupied).is_err());
    assert!(require_disjoint_paths(&occupied, &occupied.join("new")).is_err());
    assert!(require_disjoint_paths(root, &occupied).is_err());
    assert!(require_disjoint_paths(&root.join("another"), &occupied).is_ok());
    #[cfg(windows)]
    assert!(require_disjoint_paths(&occupied, &root.join("EXISTING")).is_err());
}
