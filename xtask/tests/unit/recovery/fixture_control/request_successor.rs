use super::*;

#[test]
fn successor_request_uses_only_its_candidate_and_does_not_grant_v1_admission() -> Result<()> {
    let rustfs = json!({"path":"rustfs","sha256":"rustfs-digest"});
    let storage = json!({"rustfs":{"identity":{"executable":"rustfs"},"sha256":"rustfs-digest"},"redis":{"port":12345}});
    let selected = json!({"scope_id":"new-scope","objects":{"endpoint":"http://127.0.0.1:12340","region":"local"}});
    let review = json!({"scopes":{"candidate":selected,"seed":selected},"tools":{"rustfs":rustfs,"mysql":{"path":"mysql","sha256":"client"}}});
    let sources =
        json!({"execution_source":{"path":"source"},"maintenance_build":{"path":"maintenance"}});
    let review_binding = json!({"path":"successor-review"});
    let settings = json!({"object_storage":{"access_key":"test-only","secret_key":"test-only"},"reset":{"credential_version":"trial"}});
    let databases = [json!({"database":"candidate_db"})];
    let fields = RequestFields {
        review: &review,
        review_binding: &review_binding,
        sources: &sources,
        configuration: Path::new("config"),
        configuration_sha256: "hash",
        execution: Path::new("backend"),
        settings: &settings,
        databases: &databases,
    };
    let relationship = json!({"path":"relationship"});
    let runtime = json!({"path":"successor-runtime"});
    let proof = Some((&relationship, &runtime));
    let value = fields.render("trial", "candidate", &storage, proof)?;
    assert_eq!(value["kind"], "devex-clone-fresh-target-successor");
    assert_eq!(value["format_version"], 2);
    assert_eq!(validate_envelope(&value)?, "trial");
    for (field, wrong) in [
        ("side", json!("seed")),
        ("format_version", json!(1)),
        ("kind", json!("devex-clone-fresh-target")),
        ("candidate_relationship", Value::Null),
        ("successor_runtime", Value::Null),
        ("extra", json!(true)),
    ] {
        let mut bad = value.clone();
        bad[field] = wrong;
        assert!(validate_envelope(&bad).is_err());
    }
    assert_eq!(value["review"], review_binding);
    assert_eq!(value["candidate_relationship"], relationship);
    assert_eq!(value["successor_runtime"], runtime);
    assert_eq!(
        value["reset"]["sentinel_key"],
        "ryframe:devex-fresh:new-scope:sentinel"
    );
    assert_eq!(value["target"]["databases"], json!(databases));
    assert!(fields.render("trial", "seed", &storage, proof).is_err());
    assert!(document::exact(&value, &request::fields(&value), "普通请求").is_err());
    let original = fields.render("trial", "candidate", &storage, None)?;
    assert_eq!(original["format_version"], 1);
    assert_eq!(original["kind"], "devex-clone-fresh-target");
    assert!(original.get("successor_runtime").is_none());
    Ok(())
}

#[test]
fn successor_request_rejects_storage_drift_and_mixed_review() {
    let storage = json!({"rustfs":{"identity":{"pid":123},"sha256":"storage","process_receipt":{"path":"process"},"launch_receipt":{"path":"launch"}},"redis":{"run_id":"old"}});
    require_storage(&storage, &storage).unwrap();
    for field in [
        "/rustfs/identity/pid",
        "/rustfs/process_receipt",
        "/rustfs/launch_receipt",
        "/redis/run_id",
    ] {
        let mut changed = storage.clone();
        *changed.pointer_mut(field).unwrap() = json!("new");
        assert!(require_storage(&storage, &changed).is_err());
    }
    let mut review = json!({"format_version":2,"successor":{},"ready_for_execution":false,"execution_source":{"path":"source"},"scopes":{"candidate":{"scope_id":"new"}}});
    let mut config = json!({"ready_for_execution":false,"review":{"path":"review"},"app_env":"test","side":"candidate","scope_id":"new","execution_source":review["execution_source"]});
    let mut relation = json!({"review":config["review"],"target":{"scope_id":"new"}});
    relation["review"]["canonical_sha256"] = json!(digest::plan_hash(&review).unwrap());
    validate_scope(&review, &config, &relation).unwrap();
    config["scope_id"] = json!("old");
    assert!(validate_scope(&review, &config, &relation).is_err());
    config["scope_id"] = json!("new");
    review["ready_for_execution"] = json!(true);
    relation["review"]["canonical_sha256"] = json!(digest::plan_hash(&review).unwrap());
    assert!(validate_scope(&review, &config, &relation).is_err());
}

#[test]
fn successor_request_directory_must_be_empty_private_and_read_back_exactly() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = portable_path(&fs::canonicalize(scratch.path())?);
    let directory = root.join(".local-tests").join("trial");
    fs::create_dir_all(&directory)?;
    protect(&root, &directory)?;
    private_directory(&directory)?;
    let output = directory.join("request.json");
    let value = json!({"format_version":2,"private":"test-only"});
    let request = publish(&output, || Ok(value.clone()))?;
    #[cfg(unix)]
    secure_file(&output)?;
    let summary = readback(&root, &output, &request)?;
    let binding = &summary["request"];
    assert_eq!(bound_path(&root, binding, "测试请求")?, output);
    assert!(read(&root, binding, true).is_err());
    let mut alias = binding.clone();
    alias["path"] = json!(directory.join(".").join("request.json"));
    assert!(bound_path(&root, &alias, "测试请求").is_err());
    let alias_path = root.join(".local-tests").join("alias.json");
    fs::hard_link(&output, &alias_path)?;
    assert!(bound_path(&root, binding, "测试请求").is_err());
    assert!(check_members(&output, false).is_err());
    fs::remove_file(alias_path)?;
    let original_bytes = fs::read(&output)?;
    let mut changed = original_bytes.clone();
    let offset = changed.iter().position(|b| *b == b'2').unwrap();
    changed[offset] = b'1';
    fs::write(&output, &changed)?;
    assert!(receipt::bound_file(&root, binding, "测试请求").is_err());
    fs::write(&output, &original_bytes)?;
    assert!(read(&root, binding, false).is_err());
    assert_eq!(summary["request"], common::binding(&output)?);
    assert!(!summary.to_string().contains("test-only"));
    assert!(publish(&output, || Ok(value.clone())).is_err());
    assert!(readback(&root, &output, &json!({})).is_err());
    fs::write(directory.join("failed.json"), "{}")?;
    assert!(readback(&root, &output, &request).is_err());
    Ok(())
}

#[test]
fn successor_request_requires_a_canonical_seal_and_failure_always_wins() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let root = portable_path(&fs::canonicalize(scratch.path())?);
    let directory = root.join(".local-tests").join("seal");
    fs::create_dir_all(&directory)?;
    protect(&root, &directory)?;
    let output = directory.join("request.json");
    document::write_new(&output, &json!({"private":"sample"}))?;
    #[cfg(unix)]
    secure_file(&output)?;
    let binding = common::binding(&output)?;
    check_members(&output, false)?;
    assert!(check_seal(&root, &output, &binding).is_err());
    let marker = directory.join("published.json");
    document::publish_new(&marker, &seal(&binding), "测试签收")?;
    check_seal(&root, &output, &binding)?;
    assert!(check_members(&output, false).is_err());
    assert!(document::publish_new(&marker, &json!({}), "禁止覆盖").is_err());
    for (field, value) in [
        ("path", json!(directory.join("other.json"))),
        ("bytes", json!(1)),
        ("sha256", json!("f".repeat(64))),
    ] {
        let mut changed = binding.clone();
        changed[field] = value;
        assert!(check_seal(&root, &output, &changed).is_err(), "{field}");
    }
    let original = fs::read(&marker)?;
    fs::write(&marker, serde_json::to_vec(&seal(&binding))?)?;
    assert!(check_seal(&root, &output, &binding).is_err());
    fs::write(&marker, original)?;
    let alias = root.join(".local-tests").join("seal-link.json");
    fs::hard_link(&marker, &alias)?;
    assert!(check_seal(&root, &output, &binding).is_err());
    fs::remove_file(alias)?;
    check_seal(&root, &output, &binding)?;
    document::write_new(&directory.join("failed.json"), &json!({"status":"failed"}))?;
    assert!(check_seal(&root, &output, &binding).is_err());
    assert!(
        read(&root, &binding, false)
            .err()
            .is_some_and(|e| e.to_string().contains("已登记失败"))
    );
    Ok(())
}

#[test]
fn successor_request_cli_requires_two_distinct_exact_inputs_and_no_side_overrides() -> Result<()> {
    use crate::cli::{
        CheckCommand, Command, FixtureControlCommand, FixtureRequestCommand, RecoveryCommand, parse,
    };
    let root = crate::workspace::root_dir();
    let boundary = root.join(".local-tests");
    fs::create_dir_all(&boundary)?;
    let scratch = tempfile::tempdir_in(&boundary)?;
    let parent = scratch.path();
    let relation = parent.join("relation.json");
    let runtime = parent.join("successor-runtime.json");
    fs::write(&relation, b"{}")?;
    fs::write(&runtime, b"{}")?;
    let directory = parent.join("private");
    let args: Vec<String> = [
        "check",
        "recovery",
        "fixture",
        "request",
        "successor",
        "--relationship",
        relation.to_str().unwrap(),
        "--relationship-bytes",
        "2",
        "--relationship-sha256",
        &"AB".repeat(32),
        "--successor-runtime",
        runtime.to_str().unwrap(),
        "--successor-runtime-bytes",
        "2",
        "--successor-runtime-sha256",
        &"CD".repeat(32),
        "--id",
        "fresh-next",
        "--output",
        directory.to_str().unwrap(),
        "--write",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let parsed = parse(args.clone()).unwrap();
    let Command::Check(CheckCommand::Recovery(RecoveryCommand::FixtureControl(control))) =
        parsed.command
    else {
        panic!("缺少后继请求入口")
    };
    let FixtureControlCommand::Request(FixtureRequestCommand::Successor(options)) = *control else {
        panic!("未采用独立请求类型")
    };
    assert_eq!(options.relationship.sha256, "ab".repeat(32));
    assert_eq!(options.runtime.sha256, "cd".repeat(32));
    assert!(run(&root, &options).is_err());
    assert!(!directory.exists());
    assert!(parse(args[..args.len() - 1].to_vec()).is_err());
    for (i, wrong) in [
        (8, "02"),
        (12, relation.to_str().unwrap()),
        (14, "0"),
        (16, "invalid"),
        (20, parent.to_str().unwrap()),
    ] {
        let mut invalid = args.clone();
        invalid[i] = wrong.into();
        assert!(parse(invalid).is_err());
    }
    for key in ["--side", "--service-run", "--environment", "--id"] {
        let mut invalid = args.clone();
        invalid.extend([key.to_owned(), "candidate".to_owned()]);
        assert!(parse(invalid).is_err());
    }
    Ok(())
}
