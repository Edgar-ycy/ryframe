use super::*;
use std::path::Path;

fn sample() -> Result<[Document; 5]> {
    let root = if cfg!(windows) {
        Path::new(r"C:\example")
    } else {
        Path::new("/example")
    };
    let doc = |name: &str, value: Value| Document {
        path: root.join(name),
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    };
    let input = doc("input.json", json!({"version":1}));
    let report = doc("report.json", json!({"request":binding(&input)}));
    let close = doc("close.json", json!({"report":binding(&report)}));
    let generation = doc("restart.json", json!({"attempt":5}));
    let review = doc(
        "review.json",
        json!({"scope":"example","format_version":2,
        "kind":"p16-r2-object-reconciliation-review","operation":"conditional_create_missing_objects_only",
        "if_none_match":"*","remote_writes":0,"observation":binding(&report),"observation_request":binding(&input),
        "marker_close":binding(&close),"current":{"binding":{"generation":binding(&generation)}},
        "current_generation_sha256":document::hash(&generation.value)?,
        "ready_for_execution":false,"automatic_retry_permitted":false,"successor_authorized":false,
        "restore_qualified":false,"measurement_qualified":false}),
    );
    let approval = doc(
        "approval.json",
        json!({"format_version":1,"kind":"interrupted-copy-object-approval",
        "operation":"put-if-absent","scope_id":"example","observation":binding(&report),"review":binding(&review)}),
    );
    Ok([approval, report, review, close, generation])
}

#[test]
fn independent_pins_reject_each_missing_or_substituted_digest() -> Result<()> {
    let [approval, report, review, close, generation] = sample()?;
    let check = |pins: Option<&Pins<'_>>| {
        check_pins(pins, &approval, &report, &review, &close, &generation)
    };
    let expected = [
        approval.sha256(),
        review.sha256(),
        close.sha256(),
        document::hash(&generation.value)?,
        report.sha256(),
    ];
    let verify = |[approval, review, close, generation, report]: &[String; 5]| {
        check(Some(&Pins {
            approval_sha256: approval,
            review_sha256: review,
            marker_close_sha256: close,
            current_generation_sha256: generation,
            report_sha256: report,
        }))
    };
    verify(&expected)?;
    assert!(check(None).is_err());
    for position in 0..5 {
        for invalid in [String::new(), "0".repeat(64)] {
            let mut changed = expected.clone();
            changed[position] = invalid;
            assert!(verify(&changed).is_err());
        }
    }
    let mut empty = approval.clone();
    empty.raw.clear();
    let pins = Pins {
        approval_sha256: &empty.sha256(),
        review_sha256: &expected[1],
        marker_close_sha256: &expected[2],
        current_generation_sha256: &expected[3],
        report_sha256: &expected[4],
    };
    assert!(check_pins(Some(&pins), &empty, &report, &review, &close, &generation).is_err());
    let mut raw_instead_of_canonical = expected;
    raw_instead_of_canonical[3] = generation.sha256();
    assert!(verify(&raw_instead_of_canonical).is_err());
    Ok(())
}

#[test]
fn first_use_requires_exact_approval_and_v2_read_only_conditional_review() -> Result<()> {
    let [approval, report, review, close, generation] = sample()?;
    let check = |approval: &Document, review: &Document| {
        check_documents(approval, &report, review, &close, &generation)
    };
    check(&approval, &review)?;
    for (key, value) in [
        ("format_version", json!(2)),
        ("scope_id", json!("other")),
        ("operation", json!("put")),
        ("observation", binding(&review)),
        ("review", binding(&close)),
        ("extra", json!(true)),
    ] {
        let mut changed = approval.clone();
        changed.value[key] = value;
        changed.raw = document::canonical_bytes(&changed.value)?;
        assert!(check(&changed, &review).is_err(), "{key}");
    }
    for (key, value) in [
        ("format_version", json!(1)),
        ("if_none_match", json!("")),
        ("operation", json!("overwrite")),
        ("automatic_retry_permitted", json!(true)),
        ("ready_for_execution", json!(true)),
        ("observation_request", binding(&close)),
        ("marker_close", binding(&report)),
        ("current_generation_sha256", json!(generation.sha256())),
    ] {
        let mut changed = review.clone();
        changed.value[key] = value;
        changed.raw = document::canonical_bytes(&changed.value)?;
        let mut rebound = approval.clone();
        rebound.value["review"] = binding(&changed);
        rebound.raw = document::canonical_bytes(&rebound.value)?;
        assert!(check(&rebound, &changed).is_err(), "{key}");
    }
    Ok(())
}
