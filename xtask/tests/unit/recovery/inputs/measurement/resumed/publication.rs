use super::*;
use std::fs;

#[test]
fn live_fifth_requires_the_issued_source_and_the_same_copy_and_registration() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = |name: &str, value: Value| -> Result<Document> {
        let path = root.path().join(name);
        std::fs::write(&path, document::canonical_bytes(&value)?)?;
        document::read_native(&path, "测量来源测试")
    };
    let result = file("result.json", json!({"completed":true}))?;
    let original =
        json!({"target_plan":{"id":1},"runtime_registration":{"id":2},"backup_receipt":{"id":3}});
    let review = file(
        "review.json",
        json!({"scope":"test","reference_plan":{"id":4},"original_bindings":original}),
    )?;
    let source = file(
        "source.json",
        json!({
            "format_version":2,"kind":KIND,"restore_qualified":false,"scope_id":"test",
            "copy":{"continuation":binding(&result)},"reference_plan":review.value["reference_plan"],
            "target_plan":original["target_plan"],"runtime_registration":original["runtime_registration"],
            "backup_receipt":original["backup_receipt"]
        }),
    )?;
    check_runtime_binding(&source, &result, &review)?;
    for key in [
        "format_version",
        "kind",
        "restore_qualified",
        "scope_id",
        "copy",
        "reference_plan",
        "runtime_registration",
        "target_plan",
        "backup_receipt",
    ] {
        let mut drift = source.clone();
        drift.value[key] = Value::Null;
        assert!(
            check_runtime_binding(&drift, &result, &review).is_err(),
            "{key}"
        );
    }
    let mut other = result.clone();
    other.raw.push(b' ');
    assert!(check_runtime_binding(&source, &other, &review).is_err());
    Ok(())
}

#[test]
fn missing_success_receipt_rejects_single_link_output_after_failed_postcheck() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let output = temp.path().join("source.json");
    let value = json!({"format_version":2});
    let error = publish_verified(&output, &value, || Ok(!output.try_exists()?)).unwrap_err();
    assert!(error.to_string().contains("发布后"));
    let source = document::read_native(&output, "发布失败的测量来源")?;
    assert_eq!(source.value, value);
    assert_eq!(
        crate::recovery::clone::native::resources::common::link_count_for(
            &output,
            &fs::symlink_metadata(&output)?
        )?,
        1
    );
    assert!(publication_guard(&source).is_err());
    Ok(())
}

#[test]
fn success_receipt_binds_source_and_rejects_observation_drift_or_extra_link() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let output = temp.path().join("source.json");
    let value = json!({"format_version":2, "copy":{"continuation":{"sha256":"original"},
        "product_observation":{"sha256":"before"}}});
    publish_verified(&output, &value, || Ok(true))?;
    let source = document::read_native(&output, "测量来源")?;
    let path = output.with_added_extension("published.json");
    let expected = receipt(&source);
    publish_new(&path, &expected, "测量来源成功签收")?;
    publication_guard(&source)?.check()?;
    assert!(publish_new(&path, &expected, "重复签收").is_err());
    let link = temp.path().join("pending");
    for file in [&path, &output] {
        fs::hard_link(file, &link)?;
        assert!(publication_guard(&source).is_err());
        fs::remove_file(&link)?;
    }
    for field in ["result", "continuation", "product_observation"] {
        let mut changed = expected.clone();
        changed[field]["sha256"] = json!("changed");
        fs::write(&path, document::canonical_bytes(&changed)?)?;
        assert!(publication_guard(&source).is_err());
    }
    fs::write(&path, document::canonical_bytes(&expected)?)?;
    let mut rebound = value;
    rebound["copy"]["product_observation"]["sha256"] = json!("after");
    fs::write(&output, document::canonical_bytes(&rebound)?)?;
    assert!(publication_guard(&source).is_err());
    assert!(publication_guard(&document::read_native(&output, "重绑来源")?).is_err());
    Ok(())
}
