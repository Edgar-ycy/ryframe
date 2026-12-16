use super::*;

#[test]
fn materialized_observations_reject_foreign_and_pending_members() -> Result<()> {
    let files = json!([
        {"path":"product.json","type":"file"},
        {"path":"first","type":"directory"},
        {"path":"last/restore-candidate-after/image.json","type":"file"}
    ]);
    require_observation_members(&files)?;
    let hash = document::hash(&files)?;
    for name in [
        "first/product.json",
        "last/other/image.json",
        "unowned",
        "first/restore-candidate-after/inventory/x.pending",
        "last/restore-candidate-after/failure.json",
        "first/restore-candidate-after/initialize.lock",
    ] {
        let mut extra = files.clone();
        extra
            .as_array_mut()
            .unwrap()
            .push(json!({"path":name,"type":"file"}));
        assert!(require_observation_members(&extra).is_err());
        assert_ne!(document::hash(&extra)?, hash);
    }
    Ok(())
}

#[test]
fn materialized_checks_the_database_prefix_and_exact_object_count() -> Result<()> {
    let mut tasks = vec![json!({"kind":"database"}); 4];
    tasks.extend((0..256).map(|_| json!({"kind":"object"})));
    let mut list = Value::Array(tasks);
    assert_eq!(object_tasks(&list)?.len(), 256);
    list[3]["kind"] = json!("object");
    assert!(object_tasks(&list).is_err());
    list[3]["kind"] = json!("database");
    list[259]["kind"] = json!("database");
    assert!(object_tasks(&list).is_err());
    assert!(object_tasks(&json!([])).is_err());
    Ok(())
}

#[test]
fn materialized_accepts_only_the_reconciled_prefix_and_keeps_the_unknown_outcome() -> Result<()> {
    let mut expected =
        json!({"databases":{"shared":{"rows":10}},"redis":{"owner":"scope"},"objects":{}});
    for bucket in domain::BUCKETS {
        expected["objects"][bucket] = json!({"keys":["scope/.ryframe-owner"],"owner":"scope"});
    }
    let tasks = (0..256)
        .map(|index| json!({"bucket":"uploads","key":format!("scope/file-{index:03}")}))
        .collect::<Vec<_>>();
    let keys = |count: usize| {
        let mut keys = vec![json!("scope/.ryframe-owner")];
        keys.extend(tasks[..count].iter().map(|item| item["key"].clone()));
        Value::Array(keys)
    };
    expected["objects"]["uploads"]["keys"] = keys(256);
    let generation = json!({"kind":"initial","id":"g1"});
    let summary = |actual: &Value| prefix_summary(actual, &expected, &tasks, "scope", &generation);
    let mut prefix = expected.clone();
    for count in [38, 40, 256] {
        prefix["objects"]["uploads"]["keys"] = keys(count);
        assert!(summary(&prefix).is_err());
    }
    prefix["objects"]["uploads"]["keys"] = keys(39);
    let observed = summary(&prefix)?;
    assert_eq!(observed["present"], 39);
    assert_eq!(observed["missing"], 217);
    assert_eq!(observed["generation_sha256"], document::hash(&generation)?);
    assert_eq!(observed["image_sha256"], document::hash(&prefix)?);
    assert_eq!(observed["object_39"], "present_verified");
    assert_eq!(
        observed["object_39_diagnostic"]["original_outcome"],
        "needs_reconciliation"
    );
    assert_eq!(
        observed["object_39_diagnostic"]["original_write_result_inferred"],
        false
    );
    assert_eq!(
        observed["object_39_diagnostic"]["automatic_retry_permitted"],
        false
    );
    for (field, value) in [
        ("/databases/shared/rows", json!(11)),
        ("/redis/owner", json!("other")),
        ("/objects/uploads/owner", json!("other")),
        ("/objects/uploads/keys/39", json!("scope/file-039")),
    ] {
        let mut drift = prefix.clone();
        *drift.pointer_mut(field).unwrap() = value;
        assert!(summary(&drift).is_err(), "{field}");
    }
    Ok(())
}

#[test]
fn materialized_prefix_separates_the_final_head_from_the_39_captures() -> Result<()> {
    let mut rows = (0..39).map(|n| json!({"ordinal":n+1})).collect::<Vec<_>>();
    assert!(prefix_receipts(&json!({"object_observations":rows})).is_err());
    rows.push(json!({"kind":"final-head"}));
    let image = json!({"object_observations":rows});
    assert_eq!(prefix_receipts(&image)?, &rows[..39]);
    rows.push(json!({"kind":"extra"}));
    assert!(prefix_receipts(&json!({"object_observations":rows})).is_err());
    Ok(())
}

#[test]
fn materialized_product_pair_requires_stable_failure_ordered_clock_and_two_observations()
-> Result<()> {
    let failed = json!({"status":"failed","id":"sample"});
    let first = json!({"path":"first"});
    let last = json!({"path":"last"});
    let start = json!("2026-01-01T01:02:03.000000Z");
    let end = json!("2026-01-01T01:02:04.000000Z");
    let pair = |a: &Value, b: &Value, when: &Value, image: &Value| {
        product_proof(
            (a.clone(), start.clone()),
            (b.clone(), when.clone()),
            first.clone(),
            image.clone(),
        )
    };
    let value = pair(&failed, &failed, &end, &last)?;
    assert_eq!(
        value,
        json!({"product_failure":failed,"product_observed_at":[start,end],"observations":[first,last]})
    );
    let running = json!({"status":"running","id":"sample"});
    let review = |record: &Value, time: &Value| {
        stable_registration(
            (running.clone(), start.clone()),
            (record.clone(), time.clone()),
        )
    };
    assert_eq!(
        review(&running, &start)?,
        (running.clone(), start.clone(), start.clone())
    );
    assert!(review(&failed, &end).is_err());
    assert!(review(&running, &json!("2026-01-01T01:02:02.999999Z")).is_err());
    assert!(review(&running, &Value::Null).is_err());
    assert!(pair(&running, &running, &end, &last).is_err());
    assert!(
        pair(
            &failed,
            &json!({"status":"failed","id":"other"}),
            &end,
            &last
        )
        .is_err()
    );
    assert!(
        pair(
            &failed,
            &failed,
            &json!("2026-01-01T00:59:59.999999Z"),
            &last
        )
        .is_err()
    );
    assert!(pair(&failed, &failed, &end, &first).is_err());
    Ok(())
}
