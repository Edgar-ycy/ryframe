use super::*;

#[test]
fn exact_ordinal_range_and_payloads_come_only_from_the_original_index() {
    let entries=(1..=256).map(|i|json!({"file":format!("uploads/{i}.bin"),"bytes":i,"sha256":"a".repeat(64),"content_type":"text/plain","key":format!("seed/{i}")})).collect::<Vec<_>>();
    let index = json!({"entries":entries});
    let tasks=(40..=256).map(|i|json!({"bucket":"uploads","key":format!("target/{i}"),"relative":format!("uploads/{i}.bin"),"metadata":{"ContentType":"text/plain"}})).collect::<Vec<_>>();
    let rows = pending(&index, &tasks).unwrap();
    assert_eq!(rows.len(), 217);
    assert_eq!(rows[0]["ordinal"], 40);
    assert_eq!(rows[0]["source_key"], "seed/40");
    assert_eq!(rows[216]["target_key"], "target/256");
    assert!(pending(&index, &tasks[..216]).is_err());
    for name in ["bucket", "relative", "metadata"] {
        let mut invalid = tasks.clone();
        invalid[0][name] = Value::Null;
        assert!(pending(&index, &invalid).is_err());
    }
    let mut reordered = tasks.clone();
    reordered.swap(0, 1);
    assert!(pending(&index, &reordered).is_err());
    for key in ["sha256", "bytes", "content_type"] {
        let mut invalid = index.clone();
        invalid["entries"][255][key] = Value::Null;
        assert!(pending(&invalid, &tasks).is_err());
    }
}

#[test]
fn even_an_empty_continuation_directory_blocks_a_new_review() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("original.r2");
    absent(&work).unwrap();
    assert!(!work.with_added_extension("continuation").exists());
    fs::create_dir(work.with_added_extension("continuation")).unwrap();
    assert!(absent(&work).is_err());
}
