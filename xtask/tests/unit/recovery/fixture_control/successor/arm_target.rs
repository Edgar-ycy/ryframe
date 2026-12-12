use super::*;

#[test]
fn arm_target_requires_the_precise_relationship_side_and_physical_isolation() {
    let review = json!({"path":"bound-review","bytes":7,"sha256":"raw","canonical_sha256":"model"});
    let target = json!({"side":"candidate","review":review,
        "target":{"scope_id":"target-side","databases":[{"server_uuid":"primary","database":"data"}]}});
    let raw = json!({"path":"bound-request","bytes":17,"sha256":"original"});
    let mut descriptor = raw.clone();
    descriptor["canonical_sha256"] = json!(digest::plan_hash(&target).unwrap());
    let relation = json!({"successor_review":review,"requests":{"candidate":descriptor}});
    let (side, independent) = verify_selection(
        Path::new("."),
        &target,
        &raw,
        &Value::Null,
        Selection::Successor {
            relation: &relation,
            side: Some("candidate"),
        },
    )
    .unwrap();
    assert_eq!(side, "candidate");
    assert!(independent.is_none());
    let mut wrong = raw.clone();
    wrong["sha256"] = json!("other");
    assert!(verify_selected(&target, &wrong, &relation, "candidate").is_err());
    let mut wrong = target.clone();
    wrong["side"] = json!("base");
    assert!(verify_selected(&wrong, &raw, &relation, "candidate").is_err());
    let rejected = verify_selection(
        Path::new("."),
        &wrong,
        &raw,
        &Value::Null,
        Selection::IndependentB1 {
            relationship: &relation,
        },
    );
    assert_eq!(
        rejected.err().unwrap().to_string(),
        "独立 B1 ARM 目标必须是 candidate 侧"
    );
    wrong = target.clone();
    wrong["review"]["sha256"] = json!("other");
    assert!(verify_selected(&wrong, &raw, &relation, "candidate").is_err());

    let mut source =
        json!({"scope_id":"seed-side","databases":[{"server_uuid":"secondary","database":"DATA"}]});
    disjoint(&source, &target["target"]).unwrap();
    source["databases"][0]["server_uuid"] = json!("primary");
    assert!(disjoint(&source, &target["target"]).is_err());
    source["databases"][0]["server_uuid"] = json!("secondary");
    source["scope_id"] = json!("target-side");
    assert!(disjoint(&source, &target["target"]).is_err());
}

#[test]
fn independent_b1_rejects_an_observation_other_than_the_bound_request() {
    let backend = crate::workspace::root_dir();
    let local = backend.join(".local-tests");
    std::fs::create_dir_all(&local).unwrap();
    let directory = tempfile::tempdir_in(local).unwrap();
    let path = directory.path().join("target-request.json");
    let original = json!({"side":"candidate","id":"original"});
    document::write_new(&path, &original).unwrap();
    let registered = file_binding(&backend, &path, "独立 B1 测试请求").unwrap();
    let observed = json!({"side":"candidate","id":"another"});
    let rejected = verify_selection(
        &backend,
        &observed,
        &registered,
        &Value::Null,
        Selection::IndependentB1 {
            relationship: &Value::Null,
        },
    );
    assert_eq!(
        rejected.err().unwrap().to_string(),
        "独立 B1 ARM 观察与原登记目标请求不同"
    );
}

#[test]
fn independent_b1_review_rechecks_original_bytes_and_canonical_digest() {
    let backend = crate::workspace::root_dir();
    let local = backend.join(".local-tests");
    std::fs::create_dir_all(&local).unwrap();
    let directory = tempfile::tempdir_in(local).unwrap();
    let path = directory.path().join("measurement-review.json");
    let review =
        json!({"ready_for_execution":true,"scopes":{"candidate":{"scope_id":"fixture-b1"}}});
    document::write_new(&path, &review).unwrap();
    let mut binding = file_binding(&backend, &path, "独立 B1 测试审阅").unwrap();
    binding["canonical_sha256"] = json!(digest::plan_hash(&review).unwrap());
    assert_eq!(
        read_independent_b1_review(&backend, &binding).unwrap(),
        review
    );

    let mut wrong = binding.clone();
    wrong["canonical_sha256"] = json!("a".repeat(64));
    assert_eq!(
        read_independent_b1_review(&backend, &wrong)
            .unwrap_err()
            .to_string(),
        "独立 B1 ARM 审阅规范摘要不同"
    );
    std::fs::write(&path, serde_json::to_vec(&review).unwrap()).unwrap();
    assert!(read_independent_b1_review(&backend, &binding).is_err());
}
