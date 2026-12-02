use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::database;
#[path = "prefix/resume.rs"]
mod resume;
#[path = "prefix/round.rs"]
mod round;
#[path = "prefix/targets.rs"]
mod targets;

use crate::{
    Result,
    cli::CloneSide,
    recovery::clone::native::{
        bridge::scope::Scope, json as document, maintenance, s3::app_configuration,
        target_verify::storage::StorageInputs,
    },
    target_verify_fixture::{Fixture, bound, database::FakeTransport},
};

type Files = BTreeMap<PathBuf, Vec<u8>>;

struct PrefixFixture {
    fixture: Fixture,
    scope: Scope,
    configuration: Value,
    directory: PathBuf,
    binding: Value,
    complete: Files,
    queries: Vec<Vec<PathBuf>>,
}

impl PrefixFixture {
    fn new() -> Self {
        let mut fixture = Fixture::new();
        let configuration = source_configuration(&mut fixture);
        let scope = Scope::load(&fixture.backend, &[], &[]).unwrap();
        let directory = fixture.local.join("source-prefix");
        let mut test = Self {
            fixture,
            scope,
            configuration,
            directory,
            binding: Value::Null,
            complete: Files::new(),
            queries: Vec::new(),
        };
        {
            let transport = FakeTransport::new(&test.fixture, false, false);
            let captured = database::capture_source_at(
                &test.storage(),
                &test.directory,
                &transport,
                &|| Ok(()),
                &test.source(),
            )
            .unwrap();
            assert_eq!(transport.inventories.get(), 8);
            assert_eq!(transport.identities.get(), 16);
            assert_eq!(transport.ownerships.get(), 24);
            test.binding = captured.binding;
        }
        test.complete = files(&test.directory);
        test.queries = [
            ("shared-control", "identity"),
            ("shared-control", "ownership"),
            ("shared", "identity"),
            ("shared", "ownership"),
            ("dedicated-a", "identity"),
        ]
        .map(|(key, check)| query_files(&test, key, check))
        .into();
        let mut keep = BTreeSet::from([PathBuf::from("binding-before.json")]);
        keep.extend(test.queries[..4].iter().flatten().cloned());
        for name in test.complete.keys().filter(|name| !keep.contains(*name)) {
            fs::remove_file(test.directory.join(name)).unwrap();
        }
        assert_eq!(files(&test.directory).len(), 13);
        test
    }

    fn storage(&self) -> StorageInputs<'_> {
        StorageInputs {
            backend: &self.fixture.backend,
            request: &self.fixture.request,
            environment: &self.fixture.environment,
            observation_dir: &self.fixture.local,
        }
    }

    fn source(&self) -> database::SourceBinding<'_> {
        database::SourceBinding {
            side: CloneSide::Source,
            plan: None,
            selected: &self.fixture.request["target"],
            tools: &self.fixture.request["tools"],
            maintenance: &self.fixture.request["maintenance_build"],
            scope: &self.scope,
            configuration: Some(&self.configuration),
        }
    }

    fn run(
        &self,
        transport: &FakeTransport<'_>,
        verifier: &dyn database::SourcePrefixVerifier,
    ) -> Result<database::Captured> {
        database::capture_source_prefix(
            &self.storage(),
            &self.directory,
            transport,
            &|| Ok(()),
            &self.source(),
            verifier,
        )
    }
}

fn source_configuration(fixture: &mut Fixture) -> Value {
    let path = fixture.local.join("maintenance/build.json");
    let mut receipt = document::read(&path).unwrap();
    receipt["toolchain"] =
        maintenance::toolchain(&fixture.backend, &maintenance::DefaultRunner).unwrap();
    document::write_replace(&path, &receipt).unwrap();
    fixture.request["maintenance_build"] = bound(&path);
    let review = document::read(&fixture.local.join("review.json")).unwrap();
    for field in ["runtime_dir", "api_url"] {
        fixture.request["target"][field] = review["scopes"]["seed"][field].clone();
    }
    let directory = Path::new(fixture.request["config_dir"].as_str().unwrap());
    let configuration =
        app_configuration::configuration_value(&fixture.backend, directory, "test").unwrap();
    fixture.request["target"]["s3"] = json!({"configuration":configuration});
    configuration
}

fn files(directory: &Path) -> Files {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            assert!(path.is_file(), "夹具只能保留平面普通文件");
            (
                PathBuf::from(path.file_name().unwrap()),
                fs::read(path).unwrap(),
            )
        })
        .collect()
}

fn query_files(test: &PrefixFixture, key: &str, check: &str) -> Vec<PathBuf> {
    let database = test.fixture.request["target"]["databases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|database| database["key"] == key)
        .unwrap();
    let database_arg = format!("--database={}", database["database"].as_str().unwrap());
    let sql = match check {
        "identity" => "SELECT @@server_uuid, DATABASE();",
        "ownership" => {
            "SELECT resource_kind, scope_id, marker FROM ryframe_resource_ownership ORDER BY resource_kind;"
        }
        _ => panic!("夹具只选择既有固定查询"),
    };
    let (command_name, command) = test
        .complete
        .iter()
        .filter(|(name, _)| name.to_str().unwrap().starts_with("command-"))
        .map(|(name, bytes)| (name, serde_json::from_slice::<Value>(bytes).unwrap()))
        .find(|(_, command)| {
            let arguments = command["command"].as_array().unwrap();
            arguments.last() == Some(&json!(sql)) && arguments.contains(&json!(database_arg))
        })
        .unwrap_or_else(|| panic!("缺少预期命令：{key}/{check}"));
    let stdout = &command["stdout_file"];
    let diagnostic = test
        .complete
        .iter()
        .filter(|(name, _)| {
            let name = name.to_str().unwrap();
            name.starts_with(&format!("mysql-{check}-")) && name.ends_with(".json")
        })
        .find(|(_, bytes)| {
            let value: Value = serde_json::from_slice(bytes).unwrap();
            value["stdout_file"] == *stdout && value["target_key"] == key
        })
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| panic!("缺少配对诊断：{key}/{check}"));
    vec![
        command_name.clone(),
        diagnostic,
        PathBuf::from(
            Path::new(stdout["path"].as_str().unwrap())
                .file_name()
                .unwrap(),
        ),
    ]
}

struct Verifier<'a> {
    fixture: &'a PrefixFixture,
    reject: bool,
    calls: Cell<usize>,
}

impl<'a> Verifier<'a> {
    fn new(fixture: &'a PrefixFixture, reject: bool) -> Self {
        Self {
            fixture,
            reject,
            calls: Cell::new(0),
        }
    }
}

impl database::SourcePrefixVerifier for Verifier<'_> {
    fn verify(&self, directory: &Path, current_binding: &Value) -> Result<()> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(directory, self.fixture.directory.as_path());
        assert_eq!(*current_binding, self.fixture.binding);
        if self.reject {
            return Err("夹具授权核验明确拒绝该前缀".into());
        }
        Ok(())
    }
}

fn assert_no_transport(transport: &FakeTransport<'_>, label: &str) {
    assert_eq!(transport.inventories.get(), 0, "{label}");
    assert_eq!(transport.identities.get(), 0, "{label}");
    assert_eq!(transport.ownerships.get(), 0, "{label}");
}

#[test]
fn four_sealed_queries_resume_without_rewriting_original_evidence() {
    let test = PrefixFixture::new();
    let original = files(&test.directory);
    let transport = FakeTransport::new(&test.fixture, false, false);
    let verifier = Verifier::new(&test, false);
    let captured = test.run(&transport, &verifier).unwrap();
    assert!(verifier.calls.get() > 0);
    assert_eq!(transport.inventories.get(), 8);
    assert_eq!(transport.identities.get(), 14);
    assert_eq!(transport.ownerships.get(), 22);
    assert_eq!(
        transport.inventories.get() + transport.identities.get() + transport.ownerships.get(),
        44
    );
    let completed = files(&test.directory);
    for (name, bytes) in original {
        assert_eq!(completed[&name], bytes, "原前缀字节变化：{name:?}");
    }
    let count = |prefix: &str, suffix: &str| {
        completed
            .keys()
            .filter(|name| {
                let name = name.to_str().unwrap();
                name.starts_with(prefix) && name.ends_with(suffix)
            })
            .count()
    };
    assert_eq!(count("command-", ".json"), 48);
    assert_eq!(count("mysql-identity-", ".json"), 16);
    assert_eq!(count("mysql-ownership-", ".json"), 24);
    assert_eq!(captured.inventory["side"], "source");
    assert_eq!(
        captured.inventory["inventories"].as_object().unwrap().len(),
        8
    );
    assert_eq!(
        captured.receipt,
        bound(&test.directory.join("inventory.json"))
    );
    assert_eq!(captured.binding, test.binding);
    assert!(!test.directory.join("failure.json").exists());
}

#[test]
fn command_without_matching_diagnostic_is_typed_unsealed_and_has_no_effect() {
    let test = PrefixFixture::new();
    let command = &test.queries[4][0];
    fs::write(test.directory.join(command), &test.complete[command]).unwrap();
    let original = files(&test.directory);
    let transport = FakeTransport::new(&test.fixture, false, false);
    let verifier = Verifier::new(&test, false);
    let error = test.run(&transport, &verifier).err().unwrap();
    assert!(
        error.is::<database::SourcePrefixUnsealed>(),
        "未封口命令必须保留具体错误类型：{error}"
    );
    assert_no_transport(&transport, "第五条命令缺诊断");
    assert_eq!(files(&test.directory), original);
}

#[test]
fn malformed_or_unauthorized_prefixes_fail_without_writes_or_transport() {
    for label in [
        "hole",
        "drift",
        "binding",
        "authorization",
        "raw",
        "failure",
    ] {
        let test = PrefixFixture::new();
        match label {
            "hole" => {
                for name in &test.queries[0] {
                    fs::remove_file(test.directory.join(name)).unwrap();
                }
            }
            "drift" => {
                let stdout = test.directory.join(&test.queries[0][2]);
                let mut bytes = fs::read(&stdout).unwrap();
                bytes[0] ^= 1;
                fs::write(stdout, bytes).unwrap();
            }
            "binding" => {
                let mut changed = test.binding.clone();
                changed["side"] = json!("target");
                document::write_replace(&test.directory.join("binding-before.json"), &changed)
                    .unwrap();
            }
            "raw" => fs::write(
                test.directory.join("before-target-shared-control.json"),
                b"{}",
            )
            .unwrap(),
            "failure" => fs::write(test.directory.join("failure.json"), b"{}").unwrap(),
            "authorization" => {}
            _ => unreachable!(),
        }
        let original = files(&test.directory);
        let transport = FakeTransport::new(&test.fixture, false, false);
        let verifier = Verifier::new(&test, label == "authorization");
        assert!(test.run(&transport, &verifier).is_err(), "{label}");
        if label == "authorization" {
            assert!(verifier.calls.get() > 0);
        }
        assert_no_transport(&transport, label);
        assert_eq!(files(&test.directory), original, "{label}");
    }
}

struct RevokedVerifier<'a> {
    fixture: &'a PrefixFixture,
    calls: Cell<usize>,
    passed: Cell<usize>,
}

impl database::SourcePrefixVerifier for RevokedVerifier<'_> {
    fn verify(&self, directory: &Path, current_binding: &Value) -> Result<()> {
        let call = self.calls.get() + 1;
        self.calls.set(call);
        assert_eq!(directory, self.fixture.directory.as_path());
        assert_eq!(*current_binding, self.fixture.binding);
        if call <= 2 {
            self.passed.set(self.passed.get() + 1);
            return Ok(());
        }
        Err(format!("夹具父授权已永久撤销：第{call}次复核").into())
    }
}

#[test]
fn revoked_parent_after_admission_preserves_prefix_and_both_failures() {
    let test = PrefixFixture::new();
    let original = files(&test.directory);
    let transport = FakeTransport::new(&test.fixture, false, false);
    let verifier = RevokedVerifier {
        fixture: &test,
        calls: Cell::new(0),
        passed: Cell::new(0),
    };
    let error = test.run(&transport, &verifier).err().unwrap();
    assert_eq!(verifier.passed.get(), 2);
    assert_eq!(verifier.calls.get(), 4);
    let first = "夹具父授权已永久撤销：第3次复核";
    let close = "夹具父授权已永久撤销：第4次复核";
    assert_eq!(error.source().unwrap().to_string(), first);
    let diagnostic = error.to_string();
    assert!(diagnostic.contains(first), "{diagnostic}");
    assert!(
        diagnostic.contains("数据库续行收口复核同时失败"),
        "{diagnostic}"
    );
    assert!(diagnostic.contains(close), "{diagnostic}");
    assert_no_transport(&transport, "父授权在 admission 后撤销");
    assert!(!test.directory.join("failure.json").exists());
    assert_eq!(files(&test.directory), original);
}

fn natural_failure(test: &PrefixFixture) {
    document::write_new(
        &test.directory.join("failure.json"),
        &json!({
            "format_version":1,"status":"side_inventory_failed","stage":"inventory_before",
            "error_type":"RustError","remote_writes":0,"target_ready":false,"clone_verified":false,
        }),
    )
    .unwrap();
}

fn add_checkpoint_tail(test: &PrefixFixture, key: &str, check: &str) -> Vec<PathBuf> {
    let names = query_files(test, key, check);
    for name in &names {
        fs::write(test.directory.join(name), &test.complete[name]).unwrap();
    }
    let diagnostic = test.directory.join(&names[1]);
    let mut value = document::read(&diagnostic).unwrap();
    value["error_type"] = json!("CheckpointError");
    document::write_replace(&diagnostic, &value).unwrap();
    names
}

#[test]
fn natural_failure_intake_preserves_sealed_prefix_without_authorizing_capture() {
    let test = PrefixFixture::new();
    natural_failure(&test);
    let original = files(&test.directory);
    let verifier = Verifier::new(&test, false);
    let inspected: database::FailedPrefix = database::inspect_failed_prefix(
        &test.storage(),
        &test.directory,
        &test.source(),
        &verifier,
    )
    .unwrap();
    assert_eq!(inspected.binding, test.binding);
    assert_eq!(inspected.sealed_steps, 4);
    assert!(inspected.checkpoint_tail.is_none());
    assert_eq!(
        inspected.failure,
        bound(&test.directory.join("failure.json"))
    );
    inspected
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
    assert_eq!(files(&test.directory), original);
    let transport = FakeTransport::new(&test.fixture, false, false);
    assert!(test.run(&transport, &verifier).is_err());
    assert_no_transport(&transport, "普通capture仍拒自然失败");
    let denied = Verifier::new(&test, true);
    assert!(
        database::inspect_failed_prefix(&test.storage(), &test.directory, &test.source(), &denied)
            .is_err()
    );
    assert_eq!(files(&test.directory), original);
}

#[test]
fn checkpoint_failure_tail_is_bound_but_never_counted_as_a_success() {
    let test = PrefixFixture::new();
    natural_failure(&test);
    let names = add_checkpoint_tail(&test, "dedicated-a", "identity");
    let original = files(&test.directory);
    let verifier = Verifier::new(&test, false);
    let inspected = database::inspect_failed_prefix(
        &test.storage(),
        &test.directory,
        &test.source(),
        &verifier,
    )
    .unwrap();
    assert_eq!(inspected.sealed_steps, 4);
    let tail: &database::CheckpointTail = inspected.checkpoint_tail.as_ref().unwrap();
    assert_eq!(tail.position, 4);
    assert_eq!(tail.target_key, "dedicated-a");
    assert_eq!(tail.check, "identity");
    assert_eq!(tail.command, bound(&test.directory.join(&names[0])));
    assert_eq!(tail.diagnostic, bound(&test.directory.join(&names[1])));
    assert_eq!(tail.stdout, bound(&test.directory.join(&names[2])));
    inspected
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
    assert_eq!(files(&test.directory), original);
    let diagnostic = test.directory.join(&names[1]);
    let mut changed = document::read(&diagnostic).unwrap();
    changed["error_type"] = Value::Null;
    document::write_replace(&diagnostic, &changed).unwrap();
    let changed_bytes = files(&test.directory);
    assert!(
        inspected
            .verify(&test.storage(), &test.source(), &verifier)
            .is_err()
    );
    assert_eq!(files(&test.directory), changed_bytes);
}

#[test]
fn failure_intake_requires_exact_original_before_rust_error_shape() {
    let test = PrefixFixture::new();
    natural_failure(&test);
    let path = test.directory.join("failure.json");
    let baseline = document::read(&path).unwrap();
    for (field, value) in [
        ("stage", json!("inventory_after")),
        ("error_type", json!("DatabaseVerificationError")),
        ("remote_writes", json!(1)),
        ("target_ready", json!(true)),
        ("extra", Value::Null),
    ] {
        let mut changed = baseline.clone();
        changed[field] = value;
        document::write_replace(&path, &changed).unwrap();
        let original = files(&test.directory);
        let verifier = Verifier::new(&test, false);
        assert!(
            database::inspect_failed_prefix(
                &test.storage(),
                &test.directory,
                &test.source(),
                &verifier
            )
            .is_err(),
            "{field}"
        );
        assert_eq!(files(&test.directory), original, "{field}");
    }
}

#[test]
fn failure_intake_rejects_holes_unknowns_and_more_than_one_failed_tail() {
    for label in [
        "hole",
        "raw",
        "missing-diagnostic",
        "transport",
        "returncode",
        "two-tails",
    ] {
        let test = PrefixFixture::new();
        natural_failure(&test);
        let names = add_checkpoint_tail(&test, "dedicated-a", "identity");
        match label {
            "hole" => {
                for name in &test.queries[0] {
                    fs::remove_file(test.directory.join(name)).unwrap();
                }
            }
            "raw" => fs::write(
                test.directory.join("before-target-shared-control.json"),
                b"{}",
            )
            .unwrap(),
            "missing-diagnostic" => fs::remove_file(test.directory.join(&names[1])).unwrap(),
            "two-tails" => {
                add_checkpoint_tail(&test, "dedicated-a", "ownership");
            }
            "transport" | "returncode" => {
                let path = test.directory.join(&names[1]);
                let mut value = document::read(&path).unwrap();
                if label == "transport" {
                    value["error_type"] = json!("TransportError");
                } else {
                    value["returncode"] = json!(1);
                }
                document::write_replace(&path, &value).unwrap();
            }
            _ => unreachable!(),
        }
        let original = files(&test.directory);
        let verifier = Verifier::new(&test, false);
        assert!(
            database::inspect_failed_prefix(
                &test.storage(),
                &test.directory,
                &test.source(),
                &verifier
            )
            .is_err(),
            "{label}"
        );
        assert_eq!(files(&test.directory), original, "{label}");
    }
}
