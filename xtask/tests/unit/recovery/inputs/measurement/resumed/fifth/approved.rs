use super::*;

fn doc(name: &str, value: Value) -> Document {
    let root = if cfg!(windows) {
        Path::new(r"C:\example")
    } else {
        Path::new("/example")
    };
    Document {
        path: root.join(name),
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

#[test]
fn fifth_approved_digests_are_distinct_and_complete() -> Result<()> {
    let values = [
        PINS.approval_sha256,
        PINS.review_sha256,
        PINS.report_sha256,
        PINS.marker_close_sha256,
        PINS.current_generation_sha256,
    ];
    for (index, value) in values.iter().enumerate() {
        document::digest(&json!(value), "第五代独立摘要")?;
        assert!(!values[..index].contains(value));
        assert!(value.bytes().any(|digit| digit != b'0'));
    }
    Ok(())
}

#[test]
fn fifth_approval_must_match_before_loading_any_transitive_path() -> Result<()> {
    let report = doc(
        "r2-observe-result-r2.json",
        json!({"request":binding(&doc("original.json",json!({})))}),
    );
    let close = doc("close.json", json!({"report":binding(&report)}));
    let generation = document::hash(&json!({"attempt":5}))?;
    let review = doc(
        "r2-review-v2-r1.json",
        json!({
        "kind":"p16-r2-object-reconciliation-review","format_version":2,
        "scope":"example","current_generation_sha256":generation,"observation":binding(&report),
        "observation_request":report.value["request"],"marker_close":binding(&close)}),
    );
    let approval = doc(
        "r2-approval-v2-r1.json",
        json!({"format_version":1,
        "kind":"interrupted-copy-object-approval","operation":"put-if-absent",
        "scope_id":"example","review":binding(&review),"observation":binding(&report)}),
    );
    let pins = Pins {
        approval_sha256: &approval.sha256(),
        report_sha256: &report.sha256(),
        review_sha256: &review.sha256(),
        marker_close_sha256: &close.sha256(),
        current_generation_sha256: &generation,
    };
    check_originals(&approval, &review, &report, &pins)?;
    assert!(check_originals(&approval, &review, &report, &PINS).is_err());
    let replaced = Pins {
        current_generation_sha256: pins.report_sha256,
        ..pins
    };
    assert!(check_originals(&approval, &review, &report, &replaced).is_err());
    let substituted = Pins {
        marker_close_sha256: pins.approval_sha256,
        ..pins
    };
    assert!(check_originals(&approval, &review, &report, &substituted).is_err());
    let mut changed = review.clone();
    changed.raw.push(b' ');
    assert!(check_originals(&approval, &changed, &report, &pins).is_err());
    let mut moved = approval;
    moved.path = report.path.with_file_name("approval-copy.json");
    assert!(check_originals(&moved, &review, &report, &pins).is_err());
    Ok(())
}
