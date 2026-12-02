use super::*;

const KEYS: [&str; 4] = ["shared-control", "shared", "dedicated-a", "dedicated-b"];

pub(super) fn round_fixture() -> PrefixFixture {
    let test = PrefixFixture::new();
    let mut kept = Files::from([(
        PathBuf::from("binding-before.json"),
        test.complete[Path::new("binding-before.json")].clone(),
    )]);
    let mut counts = BTreeMap::new();
    // 两轮替身返回相同事实；按真实关联选取所需重数，不推断随机文件名的时序。
    for (name, bytes) in &test.complete {
        if !name.to_str().unwrap().starts_with("command-") {
            continue;
        }
        let command: Value = serde_json::from_slice(bytes).unwrap();
        if command.get("stdout_file").is_some() {
            keep_mysql(&test, name, &command, &mut kept, &mut counts);
        } else {
            let argv = command["command"].as_array().unwrap();
            if KEYS.iter().any(|key| {
                argv.contains(&json!(
                    test.directory.join(format!("before-target-{key}.json"))
                ))
            }) {
                kept.insert(name.clone(), bytes.clone());
            }
        }
    }
    for key in KEYS {
        assert_eq!(counts[&(key.to_owned(), "identity".to_owned())], 2);
        assert_eq!(counts[&(key.to_owned(), "ownership".to_owned())], 3);
        let name = PathBuf::from(format!("before-target-{key}.json"));
        kept.insert(name.clone(), test.complete[&name].clone());
    }
    assert_eq!(kept.len(), 69);
    for name in files(&test.directory).keys() {
        fs::remove_file(test.directory.join(name)).unwrap();
    }
    for (name, bytes) in kept {
        fs::write(test.directory.join(name), bytes).unwrap();
    }
    document::write_new(
        &test.directory.join("failure.json"),
        &json!({"format_version":1,"status":"side_inventory_failed",
            "stage":"inventory_after","error_type":"RustError","remote_writes":0,
            "target_ready":false,"clone_verified":false}),
    )
    .unwrap();
    assert_eq!(files(&test.directory).len(), 70);
    test
}

fn keep_mysql(
    test: &PrefixFixture,
    name: &Path,
    command: &Value,
    kept: &mut Files,
    counts: &mut BTreeMap<(String, String), usize>,
) {
    let stdout = PathBuf::from(
        Path::new(command["stdout_file"]["path"].as_str().unwrap())
            .file_name()
            .unwrap(),
    );
    let diagnostic = stdout.with_extension("json");
    let value: Value = serde_json::from_slice(&test.complete[&diagnostic]).unwrap();
    let key = value["target_key"].as_str().unwrap().to_owned();
    let check = value["check"].as_str().unwrap().to_owned();
    let maximum = if check == "identity" { 2 } else { 3 };
    let count = counts.entry((key, check)).or_default();
    if *count < maximum {
        for file in [name.to_path_buf(), diagnostic, stdout] {
            assert!(
                kept.insert(file.clone(), test.complete[&file].clone())
                    .is_none()
            );
        }
        *count += 1;
    }
}

fn inspect(test: &PrefixFixture) -> Result<database::FailedRound> {
    database::inspect_failed_round(
        &test.storage(),
        &test.directory,
        &test.source(),
        &Verifier::new(test, false),
    )
}

fn reject_unchanged(test: &PrefixFixture) {
    let original = files(&test.directory);
    assert!(inspect(test).is_err());
    assert_eq!(files(&test.directory), original);
}

#[test]
fn sealed_failed_round_rebuilds_four_raw_observations_without_writes() {
    let test = round_fixture();
    let original = files(&test.directory);
    let verifier = Verifier::new(&test, false);
    let accepted =
        database::inspect_failed_round(&test.storage(), &test.directory, &test.source(), &verifier)
            .unwrap();
    assert_eq!(accepted.binding, test.binding);
    assert_eq!(
        accepted.failure,
        bound(&test.directory.join("failure.json"))
    );
    assert_eq!(accepted.raw().len(), 4);
    assert_eq!(accepted.observations().len(), 4);
    for key in KEYS {
        let raw: Value =
            serde_json::from_slice(&test.complete[Path::new(&format!("before-target-{key}.json"))])
                .unwrap();
        assert_eq!(accepted.raw()[key], raw);
        let observed = &accepted.observations()[key];
        assert_eq!(observed["resource"]["kind"], "database");
        assert_eq!(
            observed["resource"]["scope_id"],
            test.fixture.request["target"]["scope_id"]
        );
        assert_eq!(
            observed["resource"]["database"],
            raw["target"]["database"]["database"]
        );
        assert!(!observed["preserved"].as_object().unwrap().is_empty());
        assert_eq!(
            observed["ownership"].as_array().unwrap().len(),
            if key == "shared-control" { 2 } else { 1 }
        );
    }
    accepted
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
    assert!(verifier.calls.get() >= 4);
    assert_eq!(files(&test.directory), original);
    assert!(
        database::inspect_failed_prefix(
            &test.storage(),
            &test.directory,
            &test.source(),
            &verifier,
        )
        .is_err()
    );
    let transport = FakeTransport::new(&test.fixture, false, false);
    assert!(test.run(&transport, &verifier).is_err());
    assert_no_transport(&transport, "旧首八入口不能接收首轮库存");
    assert_eq!(files(&test.directory), original);
}

#[test]
fn failed_round_rejects_any_tail_after_raw_missing_or_unknown_member() {
    for variant in ["stdout", "after", "unknown", "missing"] {
        let test = round_fixture();
        match variant {
            "stdout" => fs::write(
                test.directory
                    .join(format!("mysql-identity-{}.stdout", "a".repeat(32))),
                [],
            )
            .unwrap(),
            "after" => fs::write(
                test.directory.join("after-target-shared.json"),
                &test.complete[Path::new("after-target-shared.json")],
            )
            .unwrap(),
            "unknown" => fs::write(test.directory.join("unexpected.json"), b"{}").unwrap(),
            "missing" => fs::remove_file(test.directory.join("before-target-shared.json")).unwrap(),
            _ => unreachable!(),
        }
        reject_unchanged(&test);
    }
}

#[test]
fn failed_round_requires_exact_failure_binding_and_parent_authority() {
    let test = round_fixture();
    let path = test.directory.join("failure.json");
    let failure = document::read(&path).unwrap();
    for (field, value) in [
        ("stage", json!("inventory_before")),
        ("error_type", json!("DatabaseVerificationError")),
        ("remote_writes", json!(1)),
        ("extra", Value::Null),
    ] {
        let mut changed = failure.clone();
        changed[field] = value;
        document::write_replace(&path, &changed).unwrap();
        reject_unchanged(&test);
    }
    document::write_replace(&path, &failure).unwrap();
    let original = files(&test.directory);
    assert!(
        database::inspect_failed_round(
            &test.storage(),
            &test.directory,
            &test.source(),
            &Verifier::new(&test, true),
        )
        .is_err()
    );
    assert_eq!(files(&test.directory), original);
    let binding = test.directory.join("binding-before.json");
    let mut changed = document::read(&binding).unwrap();
    changed["tools_plan_sha256"] = json!("f".repeat(64));
    document::write_replace(&binding, &changed).unwrap();
    reject_unchanged(&test);
}

fn ownership_command(test: &PrefixFixture) -> (PathBuf, Value) {
    files(&test.directory)
        .into_iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .map(|(name, bytes)| (name, serde_json::from_slice::<Value>(&bytes).unwrap()))
        .find(|(_, command)| {
            command["stdout_file"]["path"]
                .as_str()
                .is_some_and(|path| path.contains("mysql-ownership-"))
        })
        .unwrap()
}

#[test]
fn failed_round_rejects_wrong_owner_even_with_consistent_triad_digests() {
    let test = round_fixture();
    let (name, mut command) = ownership_command(&test);
    let stdout = PathBuf::from(command["stdout_file"]["path"].as_str().unwrap());
    let invalid = fs::read_to_string(&stdout)
        .unwrap()
        .replace("ryframe-owner:v1:", "wrong-owner:v1:");
    fs::write(&stdout, invalid.as_bytes()).unwrap();
    let output = bound(&stdout);
    command["stdout_file"] = output.clone();
    command["stdout"] = json!(invalid);
    document::write_replace(&test.directory.join(name), &command).unwrap();
    let diagnostic = stdout.with_extension("json");
    let mut value = document::read(&diagnostic).unwrap();
    value["stdout_file"] = output;
    document::write_replace(&diagnostic, &value).unwrap();
    reject_unchanged(&test);
}

#[test]
fn failed_round_rejects_wrong_command_duplicate_output_and_schema_drift() {
    for variant in ["command", "duplicate", "schema"] {
        let test = round_fixture();
        let (name, mut command) = ownership_command(&test);
        if variant == "schema" {
            let path = test.directory.join("before-target-shared.json");
            let mut raw = document::read(&path).unwrap();
            raw["tenant_schema_fingerprint"] = json!("f".repeat(64));
            document::write_replace(&path, &raw).unwrap();
        } else {
            if variant == "command" {
                command["command"][0] = json!("different-tool.exe");
            } else {
                let (other, _) = files(&test.directory)
                    .into_iter()
                    .filter(|(other, _)| other != &name)
                    .find(|(other, _)| other.to_str().unwrap().starts_with("command-"))
                    .unwrap();
                fs::write(
                    test.directory.join(other),
                    serde_json::to_vec(&command).unwrap(),
                )
                .unwrap();
            }
            document::write_replace(&test.directory.join(name), &command).unwrap();
        }
        reject_unchanged(&test);
    }
}

#[test]
fn failed_round_verification_keeps_original_raw_bytes_and_member_identity() {
    let test = round_fixture();
    let accepted = inspect(&test).unwrap();
    let path = test.directory.join("before-target-shared.json");
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b'\n');
    fs::write(&path, bytes).unwrap();
    let changed = files(&test.directory);
    assert!(
        accepted
            .verify(
                &test.storage(),
                &test.source(),
                &Verifier::new(&test, false)
            )
            .is_err()
    );
    assert_eq!(files(&test.directory), changed);
}
