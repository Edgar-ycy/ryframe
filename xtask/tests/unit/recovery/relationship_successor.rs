use super::*;

#[test]
fn binds_original_stop_and_rejects_resealed_substitutions() -> Result<()> {
    let original = json!({"path":"a7","bytes":10,"sha256":"a".repeat(64)});
    let previous = json!({"review":{"canonical_sha256":"b".repeat(64)},
        "source_export":{"source_generation":{"path":"stop"},"result":{"path":"export"}}});
    let projection = json!({"candidate":{"scope_id":"new","runtime_dir":"runtime","identity_ledger":"ledger",
        "private":"forbidden"},"sentinel_key":"new-sentinel","object_prefixes":{"test":"new/"}});
    let expected = project(
        "new",
        &original,
        &previous,
        &json!({"path":"v2"}),
        &json!({"path":"new-config"}),
        &projection,
        &json!({}),
    )?;
    assert_eq!(expected["source_export"], previous["source_export"]);
    assert_eq!(expected["original_review"], previous["review"]);
    assert_eq!(expected["original_relationship"], original);
    assert!(!expected.to_string().contains("forbidden"));
    assert!(!is_direct(&expected));
    assert!(!is_candidate(&expected));
    assert_eq!(expected["remote_writes"], 0);
    assert_eq!(expected["restore_qualified"], false);
    let mut body = expected.clone();
    let hash = body
        .as_object_mut()
        .unwrap()
        .remove("relationship_sha256")
        .unwrap();
    assert_eq!(hash, digest::plan_hash(&body)?);
    verify_receipt(&expected, &expected)?;
    for (field, replacement) in [
        ("/kind", json!(direct_relationship::DIRECT_KIND)),
        ("/format_version", json!(1)),
        ("/review/path", json!("old")),
        ("/candidate_environment/path", json!("other")),
        ("/original_review/canonical_sha256", json!("a".repeat(64))),
        ("/source_export/source_generation/path", json!("other-stop")),
        ("/source_export/result/path", json!("other-export")),
        ("/original_relationship/path", json!("copy")),
        ("/ready_for_execution", json!(true)),
    ] {
        let mut altered = body.clone();
        *altered.pointer_mut(field).unwrap() = replacement;
        altered["relationship_sha256"] = json!(digest::plan_hash(&altered)?);
        assert!(verify_receipt(&altered, &expected).is_err());
    }
    Ok(())
}

#[test]
fn protects_previous_seed_candidate_and_measurement_resources() -> Result<()> {
    let empty = json!({"scopes":[],"databases":[],"redis":[],"objects":[],"paths":[],"sockets":[]});
    let mut original = json!({"seed":empty,"candidate":empty});
    original["seed"]["objects"] = json!([{"identity":"store|seed/"}]);
    original["candidate"]["databases"] = json!([{"identity":"uuid:a7"}]);
    let mut measurement = empty.clone();
    measurement["redis"] = json!([{"identity":"measurement-owner"}]);
    measurement["sockets"] = json!([{"identity":"127.0.0.1:34411"}]);
    measurement["paths"] = json!([{"identity":"measurement"}]);
    collisions(&original, &measurement, &empty)?;
    for (field, identity) in [
        ("databases", "uuid:a7"),
        ("objects", "store|seed/"),
        ("redis", "measurement-owner"),
        ("sockets", "127.0.0.1:34411"),
        ("paths", "measurement/child"),
    ] {
        let mut conflict = empty.clone();
        conflict[field] = json!([{"identity":identity}]);
        assert!(collisions(&original, &measurement, &conflict).is_err());
    }
    Ok(())
}
