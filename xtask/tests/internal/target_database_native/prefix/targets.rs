use super::*;

const KEYS: [&str; 4] = ["shared-control", "shared", "dedicated-a", "dedicated-b"];

pub(super) fn targets_fixture(completed: usize) -> PrefixFixture {
    assert!((1..=4).contains(&completed));
    let test = round::round_fixture();
    let mut counts = BTreeMap::new();
    // 原替身两轮结果相同；仅按目标和检查的重数裁剪，不推断随机名称的时序。
    for (name, bytes) in files(&test.directory) {
        if !name.to_str().unwrap().starts_with("command-") {
            continue;
        }
        let command: Value = serde_json::from_slice(&bytes).unwrap();
        if command.get("stdout_file").is_some() {
            let stdout = Path::new(command["stdout_file"]["path"].as_str().unwrap());
            assert_eq!(stdout.parent(), Some(test.directory.as_path()));
            let diagnostic = document::read(&stdout.with_extension("json")).unwrap();
            let key = diagnostic["target_key"].as_str().unwrap();
            let check = diagnostic["check"].as_str().unwrap();
            let index = KEYS.iter().position(|expected| *expected == key).unwrap();
            let maximum = if check == "identity" {
                1
            } else {
                1 + usize::from(index < completed)
            };
            let count = counts
                .entry((key.to_owned(), check.to_owned()))
                .or_insert(0);
            *count += 1;
            if *count > maximum {
                remove_query(&test, &name, &command);
            }
        } else {
            let argv = command["command"].as_array().unwrap();
            if KEYS[completed..].iter().any(|key| {
                argv.contains(&json!(
                    test.directory.join(format!("before-target-{key}.json"))
                ))
            }) {
                fs::remove_file(test.directory.join(name)).unwrap();
            }
        }
    }
    for key in &KEYS[completed..] {
        fs::remove_file(test.directory.join(format!("before-target-{key}.json"))).unwrap();
    }
    let failure = test.directory.join("failure.json");
    let mut value = document::read(&failure).unwrap();
    value["stage"] = json!("inventory_before");
    document::write_replace(&failure, &value).unwrap();
    assert_eq!(files(&test.directory).len(), 26 + 5 * completed);
    test
}

fn remove_query(test: &PrefixFixture, name: &Path, command: &Value) {
    assert_eq!(name.file_name(), Some(name.as_os_str()));
    let stdout = Path::new(command["stdout_file"]["path"].as_str().unwrap());
    assert_eq!(stdout.parent(), Some(test.directory.as_path()));
    fs::remove_file(test.directory.join(name)).unwrap();
    fs::remove_file(stdout).unwrap();
    fs::remove_file(stdout.with_extension("json")).unwrap();
}

fn inspect(test: &PrefixFixture) -> Result<database::FailedTargets> {
    database::inspect_failed_targets(
        &test.storage(),
        &test.directory,
        &test.source(),
        &Verifier::new(test, false),
    )
}

fn reject_unchanged(test: &PrefixFixture, label: &str) {
    let original = files(&test.directory);
    assert!(inspect(test).is_err(), "{label}");
    assert_eq!(files(&test.directory), original, "{label}");
}

fn assert_opening(test: &PrefixFixture, accepted: &database::FailedTargets) {
    assert_eq!(accepted.initial_responses().len(), 8);
    let scope = test.fixture.request["target"]["scope_id"].as_str().unwrap();
    for key in KEYS {
        let database = test.fixture.request["target"]["databases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|database| database["key"] == key)
            .unwrap();
        let identity = &accepted.initial_responses()[&(key.into(), "identity".into())];
        assert_eq!(
            identity.split('\t').collect::<Vec<_>>(),
            [
                database["server_uuid"].as_str().unwrap(),
                database["database"].as_str().unwrap(),
            ]
        );
        let owner = &accepted.initial_responses()[&(key.into(), "ownership".into())];
        let mut expected = Vec::new();
        if key == "shared-control" {
            expected.push(format!(
                "control\t{scope}\tryframe-owner:v1:{scope}:control"
            ));
        }
        expected.push(format!(
            "tenant-data\t{scope}\tryframe-owner:v1:{scope}:tenant-data"
        ));
        assert_eq!(owner.lines().collect::<Vec<_>>(), expected);
    }
}

fn assert_original_files(test: &PrefixFixture, accepted: &database::FailedTargets) {
    let original = files(&test.directory);
    let described = accepted.original_files();
    assert_eq!(described.len(), original.len());
    let mut names = BTreeSet::new();
    for file in described {
        let path = Path::new(file["path"].as_str().unwrap());
        assert_eq!(path.parent(), Some(test.directory.as_path()));
        let name = path.file_name().unwrap();
        assert!(names.insert(PathBuf::from(name)));
        assert_eq!(file["bytes"], original[Path::new(name)].len() as u64);
        let actual = bound(path);
        assert_eq!(file["sha256"], actual["sha256"]);
        assert_eq!(file["identity"].as_array().unwrap().len(), 2);
        assert!(
            file["identity"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_u64)
        );
    }
    assert_eq!(names, original.keys().cloned().collect());
}

#[test]
fn complete_target_prefixes_bind_opening_and_one_or_four_targets_without_writes() {
    for completed in [1, 4] {
        let test = targets_fixture(completed);
        let original = files(&test.directory);
        let verifier = Verifier::new(&test, false);
        let accepted = database::inspect_failed_targets(
            &test.storage(),
            &test.directory,
            &test.source(),
            &verifier,
        )
        .unwrap();
        assert_eq!(accepted.binding, test.binding);
        assert_eq!(
            accepted.failure,
            bound(&test.directory.join("failure.json"))
        );
        assert_eq!(accepted.directory, test.directory);
        assert_eq!(accepted.completed_targets, completed);
        assert_opening(&test, &accepted);
        assert_original_files(&test, &accepted);
        assert_eq!(accepted.raw().len(), completed);
        assert_eq!(accepted.observations().len(), completed);
        for key in &KEYS[..completed] {
            let expected: Value = serde_json::from_slice(
                &test.complete[Path::new(&format!("before-target-{key}.json"))],
            )
            .unwrap();
            assert_eq!(accepted.raw()[*key], expected);
            let observed = &accepted.observations()[*key];
            assert_eq!(observed["resource"]["kind"], "database");
            assert_eq!(
                observed["resource"]["scope_id"],
                test.fixture.request["target"]["scope_id"]
            );
            assert_eq!(
                observed["resource"]["database"],
                expected["target"]["database"]["database"]
            );
            assert!(!observed["preserved"].as_object().unwrap().is_empty());
        }
        accepted
            .verify(&test.storage(), &test.source(), &verifier)
            .unwrap();
        assert!(verifier.calls.get() >= 4);
        assert_eq!(files(&test.directory), original);
        assert!(
            database::inspect_failed_round(
                &test.storage(),
                &test.directory,
                &test.source(),
                &verifier,
            )
            .is_err()
        );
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
        assert_no_transport(&transport, "新只读完整目标不能从旧首八入口执行");
        assert_eq!(files(&test.directory), original);
    }
}

fn command_with_stdout(test: &PrefixFixture) -> (PathBuf, Value) {
    files(&test.directory)
        .into_iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .map(|(name, bytes)| (name, serde_json::from_slice::<Value>(&bytes).unwrap()))
        .find(|(_, command)| command.get("stdout_file").is_some())
        .unwrap()
}

// 收据内含绝对路径。每例在相同路径创建新目录和新文件，只复用只读来源和原始字节。
fn fresh_evidence(test: &PrefixFixture, pristine: &Files) {
    let directory = &test.directory;
    assert_eq!(directory, &test.fixture.local.join("source-prefix"));
    let previous = tempfile::tempdir_in(&test.fixture.local).unwrap();
    fs::rename(directory, previous.path().join("previous")).unwrap();
    previous.close().unwrap();
    fs::create_dir(directory).unwrap();
    for (name, bytes) in pristine {
        fs::write(directory.join(name), bytes).unwrap();
    }
    assert_eq!(&files(directory), pristine);
}

#[test]
fn incomplete_holes_and_later_target_members_are_never_adopted() {
    let test = targets_fixture(2);
    let pristine = files(&test.directory);
    for variant in [
        "hole",
        "empty-tail",
        "missing-diagnostic",
        "unknown",
        "later-raw",
    ] {
        fresh_evidence(&test, &pristine);
        inspect(&test).unwrap();
        match variant {
            "hole" => fs::rename(
                test.directory.join("before-target-shared.json"),
                test.directory.join("before-target-dedicated-a.json"),
            )
            .unwrap(),
            "empty-tail" => fs::write(
                test.directory
                    .join(format!("mysql-ownership-{}.stdout", "a".repeat(32))),
                b"",
            )
            .unwrap(),
            "missing-diagnostic" => {
                let (_, command) = command_with_stdout(&test);
                let stdout = Path::new(command["stdout_file"]["path"].as_str().unwrap());
                assert_eq!(stdout.parent(), Some(test.directory.as_path()));
                fs::remove_file(stdout.with_extension("json")).unwrap();
            }
            "unknown" => fs::write(test.directory.join("unexpected.json"), b"{}").unwrap(),
            "later-raw" => fs::write(
                test.directory.join("before-target-dedicated-a.json"),
                &test.complete[Path::new("before-target-dedicated-a.json")],
            )
            .unwrap(),
            _ => unreachable!(),
        }
        reject_unchanged(&test, variant);
    }
}

#[test]
fn target_prefix_requires_exact_failure_source_binding_and_parent_authority() {
    let test = targets_fixture(1);
    let failure = test.directory.join("failure.json");
    let original_failure = document::read(&failure).unwrap();
    for (field, value) in [
        ("stage", json!("inventory_after")),
        ("error_type", json!("CheckpointError")),
        ("remote_writes", json!(1)),
        ("extra", Value::Null),
    ] {
        let mut changed = original_failure.clone();
        changed[field] = value;
        document::write_replace(&failure, &changed).unwrap();
        reject_unchanged(&test, field);
    }
    document::write_replace(&failure, &original_failure).unwrap();
    let original = files(&test.directory);
    let mut source = test.source();
    source.side = CloneSide::Target;
    assert!(
        database::inspect_failed_targets(
            &test.storage(),
            &test.directory,
            &source,
            &Verifier::new(&test, false),
        )
        .is_err()
    );
    assert!(
        database::inspect_failed_targets(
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
    reject_unchanged(&test, "source binding");
}

#[test]
fn target_prefix_rejects_owner_drift_even_with_fully_rebound_triad() {
    let test = targets_fixture(1);
    let (name, mut command) = files(&test.directory)
        .into_iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .map(|(name, bytes)| (name, serde_json::from_slice::<Value>(&bytes).unwrap()))
        .find(|(_, command)| {
            command["stdout_file"]["path"]
                .as_str()
                .is_some_and(|path| path.contains("mysql-ownership-"))
        })
        .unwrap();
    let stdout = Path::new(command["stdout_file"]["path"].as_str().unwrap()).to_path_buf();
    assert_eq!(stdout.parent(), Some(test.directory.as_path()));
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
    reject_unchanged(&test, "actual ownership rows");
}

#[test]
fn target_prefix_rejects_wrong_commands_duplicate_references_and_schema_drift() {
    let test = targets_fixture(2);
    let pristine = files(&test.directory);
    for variant in ["command", "duplicate", "schema"] {
        fresh_evidence(&test, &pristine);
        inspect(&test).unwrap();
        let (name, mut command) = command_with_stdout(&test);
        if variant == "schema" {
            let path = test.directory.join("before-target-shared.json");
            let mut raw = document::read(&path).unwrap();
            raw["tenant_schema_fingerprint"] = json!("f".repeat(64));
            document::write_replace(&path, &raw).unwrap();
        } else {
            if variant == "command" {
                command["command"][0] = json!("wrong-tool.exe");
            } else {
                let (other, _) = files(&test.directory)
                    .into_iter()
                    .find(|(other, _)| {
                        other != &name && other.to_str().unwrap().starts_with("command-")
                    })
                    .unwrap();
                fs::write(
                    test.directory.join(other),
                    serde_json::to_vec(&command).unwrap(),
                )
                .unwrap();
            }
            document::write_replace(&test.directory.join(name), &command).unwrap();
        }
        reject_unchanged(&test, variant);
    }
}

#[test]
fn target_prefix_rechecks_raw_bytes_and_source_without_touching_old_inputs() {
    for drift in ["raw", "source"] {
        let test = targets_fixture(1);
        let accepted = inspect(&test).unwrap();
        let path = if drift == "raw" {
            test.directory.join("before-target-shared-control.json")
        } else {
            test.fixture.backend.join("Cargo.toml")
        };
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(if drift == "raw" {
            b"\n"
        } else {
            b"\n# changed source\n"
        });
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
}

pub(super) fn next_inventory_fixture() -> (PrefixFixture, PathBuf) {
    let test = targets_fixture(1);
    let raw = PathBuf::from("before-target-shared.json");
    let output = json!(test.directory.join(&raw));
    let commands = test
        .complete
        .iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .filter_map(|(name, bytes)| {
            let command: Value = serde_json::from_slice(bytes).unwrap();
            command["command"]
                .as_array()
                .unwrap()
                .contains(&output)
                .then(|| name.clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(commands.len(), 1);
    let command = commands.into_iter().next().unwrap();
    for name in [&raw, &command] {
        fs::write(test.directory.join(name), &test.complete[name]).unwrap();
    }
    assert_eq!(files(&test.directory).len(), 33);
    (test, command)
}

fn next_ownership_files(test: &PrefixFixture) -> Vec<PathBuf> {
    let current = files(&test.directory);
    let (name, command) = test
        .complete
        .iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .map(|(name, bytes)| {
            (
                name.clone(),
                serde_json::from_slice::<Value>(bytes).unwrap(),
            )
        })
        .find(|(name, command)| {
            if current.contains_key(name) || command.get("stdout_file").is_none() {
                return false;
            }
            let stdout = Path::new(command["stdout_file"]["path"].as_str().unwrap());
            let diagnostic = PathBuf::from(stdout.file_name().unwrap()).with_extension("json");
            let value: Value = serde_json::from_slice(&test.complete[&diagnostic]).unwrap();
            value["target_key"] == "shared" && value["check"] == "ownership"
        })
        .unwrap();
    let stdout = PathBuf::from(
        Path::new(command["stdout_file"]["path"].as_str().unwrap())
            .file_name()
            .unwrap(),
    );
    vec![name, stdout.with_extension("json"), stdout]
}

#[test]
fn next_inventory_is_bound_without_promoting_the_unsealed_target_or_writing() {
    let (test, command) = next_inventory_fixture();
    let original = files(&test.directory);
    let verifier = Verifier::new(&test, false);
    let accepted = database::inspect_failed_next_inventory(
        &test.storage(),
        &test.directory,
        &test.source(),
        &verifier,
    )
    .unwrap();
    let published: Value =
        serde_json::from_slice(&test.complete[Path::new("inventory.json")]).unwrap();
    let raw_path = test.directory.join("before-target-shared.json");
    let next_raw: Value = document::read(&raw_path).unwrap();
    assert_eq!(accepted.binding, test.binding);
    assert_eq!(
        accepted.failure,
        bound(&test.directory.join("failure.json"))
    );
    assert_eq!(accepted.directory, test.directory);
    assert_eq!(accepted.completed_targets, 1);
    let opening = KEYS
        .into_iter()
        .flat_map(|key| {
            ["identity", "ownership"].map(|check| {
                let names = query_files(&test, key, check);
                let response = String::from_utf8(test.complete[&names[2]].clone()).unwrap();
                (
                    (key.to_owned(), check.to_owned()),
                    response.trim().to_owned(),
                )
            })
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(*accepted.initial_responses(), opening);
    assert_eq!(
        accepted
            .raw()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["shared-control"]
    );
    assert_eq!(accepted.observations().len(), 1);
    assert_eq!(
        accepted.observations()["shared-control"],
        published["observations"]["shared-control"]
    );
    assert_eq!(
        accepted.next_inventory,
        json!({
            "key":"shared", "raw":next_raw, "raw_file":bound(&raw_path),
            "command":bound(&test.directory.join(command)),
            "observation":published["observations"]["shared"], "ownership_sealed":false,
        })
    );
    let described = accepted.original_files();
    assert_eq!(described.len(), original.len());
    let mut names = BTreeSet::new();
    for file in described {
        let path = Path::new(file["path"].as_str().unwrap());
        assert_eq!(path.parent(), Some(test.directory.as_path()));
        let name = PathBuf::from(path.file_name().unwrap());
        assert!(names.insert(name.clone()));
        assert_eq!(file["bytes"], original[&name].len() as u64);
        assert_eq!(file["sha256"], bound(path)["sha256"]);
        assert_eq!(file["identity"].as_array().unwrap().len(), 2);
    }
    assert_eq!(names, original.keys().cloned().collect());
    accepted
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
    assert!(verifier.calls.get() >= 4);
    assert!(inspect(&test).is_err());
    assert_eq!(files(&test.directory), original);
}

#[test]
fn next_inventory_rejects_missing_wrong_or_ownership_tail_evidence_without_writes() {
    let (test, command_name) = next_inventory_fixture();
    let pristine = files(&test.directory);
    for variant in [
        "missing-raw",
        "missing-command",
        "tool",
        "output",
        "returncode",
        "schema",
        "owner-command",
        "owner-diagnostic",
        "owner-stdout",
        "owner-whole",
        "unknown",
    ] {
        fresh_evidence(&test, &pristine);
        database::inspect_failed_next_inventory(
            &test.storage(),
            &test.directory,
            &test.source(),
            &Verifier::new(&test, false),
        )
        .unwrap();
        let raw = test.directory.join("before-target-shared.json");
        let command_path = test.directory.join(&command_name);
        match variant {
            "missing-raw" => fs::remove_file(&raw).unwrap(),
            "missing-command" => fs::remove_file(&command_path).unwrap(),
            "tool" | "output" | "returncode" => {
                let mut command = document::read(&command_path).unwrap();
                if variant == "tool" {
                    command["command"][0] = json!("wrong-tool.exe");
                } else if variant == "output" {
                    let argv = command["command"].as_array_mut().unwrap();
                    let index = argv.iter().position(|arg| *arg == json!(raw)).unwrap();
                    argv[index] = json!(test.directory.join("wrong-output.json"));
                } else {
                    command["returncode"] = json!(1);
                }
                document::write_replace(&command_path, &command).unwrap();
            }
            "schema" => {
                let mut value = document::read(&raw).unwrap();
                value["tenant_schema_fingerprint"] = json!("f".repeat(64));
                document::write_replace(&raw, &value).unwrap();
            }
            "owner-command" | "owner-diagnostic" | "owner-stdout" | "owner-whole" => {
                let names = next_ownership_files(&test);
                let indexes: &[usize] = match variant {
                    "owner-command" => &[0],
                    "owner-diagnostic" => &[1],
                    "owner-stdout" => &[2],
                    _ => &[0, 1, 2],
                };
                for &index in indexes {
                    let name = &names[index];
                    fs::write(test.directory.join(name), &test.complete[name]).unwrap();
                }
            }
            "unknown" => fs::write(test.directory.join("unexpected.json"), b"{}").unwrap(),
            _ => unreachable!(),
        }
        let original = files(&test.directory);
        assert!(
            database::inspect_failed_next_inventory(
                &test.storage(),
                &test.directory,
                &test.source(),
                &Verifier::new(&test, false),
            )
            .is_err(),
            "{variant}"
        );
        assert_eq!(files(&test.directory), original, "{variant}");
    }
}
