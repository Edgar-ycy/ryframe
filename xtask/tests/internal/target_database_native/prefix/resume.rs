use super::*;
use std::cell::RefCell;

use crate::recovery::clone::native::export::transport::{CommandOutput, CommandSpec, Transport};

struct ObservedTransport<'a> {
    fake: FakeTransport<'a>,
    arguments: RefCell<Vec<Vec<String>>>,
}

impl<'a> ObservedTransport<'a> {
    fn new(test: &'a PrefixFixture) -> Self {
        Self {
            fake: FakeTransport::new(&test.fixture, false, false),
            arguments: RefCell::new(Vec::new()),
        }
    }
}

impl Transport for ObservedTransport<'_> {
    fn s3(&self, request: crate::recovery::clone::native::s3::Request) -> Result<Value> {
        self.fake.s3(request)
    }

    fn run(&self, command: CommandSpec) -> Result<CommandOutput> {
        self.arguments.borrow_mut().push(command.args.clone());
        self.fake.run(command)
    }
}

fn assert_final_capture(
    test: &PrefixFixture,
    directory: &Path,
    captured: &database::Captured,
) -> Files {
    let actual = files(directory);
    let count = |prefix: &str, suffix: &str| {
        actual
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
    assert_eq!(
        captured.inventory["inventories"].as_object().unwrap().len(),
        8
    );
    assert_eq!(actual.len(), test.complete.len() + 1);
    assert_eq!(captured.binding, test.binding);
    assert_eq!(captured.receipt, bound(&directory.join("inventory.json")));
    assert_eq!(captured.inventory["status"], "side_inventory_captured");
    assert_eq!(captured.inventory["side"], "source");
    let expected: Value =
        serde_json::from_slice(&test.complete[Path::new("inventory.json")]).unwrap();
    assert_eq!(captured.inventory["observations"], expected["observations"]);
    assert!(!directory.join("failure.json").exists());
    let mut evidence = BTreeSet::new();
    for file in &captured.evidence_files {
        let name = PathBuf::from(file["path"].as_str().unwrap());
        assert_eq!(name.file_name(), Some(name.as_os_str()));
        assert!(evidence.insert(name.clone()));
        let binding = bound(&directory.join(&name));
        assert_eq!(file["bytes"], binding["bytes"]);
        assert_eq!(file["sha256"], binding["sha256"]);
    }
    assert_eq!(evidence, actual.keys().cloned().collect());
    actual
}

fn assert_next_dispatch(test: &PrefixFixture, directory: &Path, transport: &ObservedTransport<'_>) {
    let shared = test.fixture.request["target"]["databases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|database| database["key"] == "shared")
        .unwrap();
    let calls = transport.arguments.borrow();
    let first = calls.first().unwrap();
    assert!(first.contains(&format!(
        "--database={}",
        shared["database"].as_str().unwrap()
    )));
    assert_eq!(
        first.last().unwrap(),
        "SELECT resource_kind, scope_id, marker FROM ryframe_resource_ownership ORDER BY resource_kind;"
    );
    let before = directory.join("before-target-shared.json");
    let after = directory.join("after-target-shared.json");
    let output_count = |path: &Path| {
        calls
            .iter()
            .filter(|arguments| arguments.iter().any(|value| Path::new(value) == path))
            .count()
    };
    assert_eq!(output_count(&before), 0);
    assert_eq!(output_count(&after), 1);
}

fn assert_resumption(
    test: &PrefixFixture,
    prior: database::CapturedPrefix<'_>,
    next: Option<&str>,
) {
    let original = files(&test.directory);
    let originals = match &prior {
        database::CapturedPrefix::Targets(value) => value.original_files(),
        database::CapturedPrefix::NextInventory(value) => value.original_files(),
    };
    let prior_commands = original
        .keys()
        .filter(|name| name.to_str().unwrap().starts_with("command-"))
        .count();
    assert_eq!(prior_commands, if next.is_some() { 11 } else { 10 });
    let directory = test.fixture.local.join("resumed-source");
    let transport = ObservedTransport::new(test);
    let verifier = Verifier::new(test, false);
    let captured = database::capture_closed_source(
        &test.storage(),
        &directory,
        &transport,
        &|| Ok(()),
        &test.source(),
        &test.directory,
        &verifier,
    )
    .unwrap();
    assert_eq!(transport.fake.identities.get(), 12);
    assert_eq!(transport.fake.ownerships.get(), 19);
    assert_eq!(
        transport.fake.inventories.get(),
        if next.is_some() { 6 } else { 7 }
    );
    let commands = transport.arguments.borrow().len();
    assert_eq!(commands, if next.is_some() { 37 } else { 38 });
    assert_eq!(prior_commands + commands, 48);
    if next.is_some() {
        assert_next_dispatch(test, &directory, &transport);
    }
    let completed = assert_final_capture(test, &directory, &captured);
    let reused = document::read(&directory.join("reused-prefix.json")).unwrap();
    assert_eq!(
        reused,
        json!({
            "format_version":1,"kind":"source-inventory-reused-prefix",
            "directory":test.directory,
            "binding_sha256":crate::recovery::clone::native::digest::plan_hash(&test.binding).unwrap(),
            "originals":originals,"completed_targets":1,"next_inventory":next,
        })
    );
    assert!(
        reused["originals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == json!(test.directory.join("failure.json")))
    );
    for (name, bytes) in &original {
        if name.as_path() != Path::new("failure.json") {
            assert_eq!(&completed[name], bytes, "原前缀复制字节：{name:?}");
        }
    }
    assert!(verifier.calls.get() > 0);
    assert_eq!(files(&test.directory), original);
}

#[test]
fn sealed_target_resume_runs_only_38_commands_and_preserves_the_original_directory() {
    let test = targets::targets_fixture(1);
    let verifier = Verifier::new(&test, false);
    let accepted = database::inspect_failed_targets(
        &test.storage(),
        &test.directory,
        &test.source(),
        &verifier,
    )
    .unwrap();
    assert_resumption(&test, database::CapturedPrefix::Targets(&accepted), None);
    accepted
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
}

#[test]
fn next_inventory_resume_runs_only_37_commands_and_seals_ownership_before_continuing() {
    let (test, _) = targets::next_inventory_fixture();
    let verifier = Verifier::new(&test, false);
    let accepted = database::inspect_failed_next_inventory(
        &test.storage(),
        &test.directory,
        &test.source(),
        &verifier,
    )
    .unwrap();
    assert_resumption(
        &test,
        database::CapturedPrefix::NextInventory(&accepted),
        Some("shared"),
    );
    accepted
        .verify(&test.storage(), &test.source(), &verifier)
        .unwrap();
}

#[test]
fn resumption_rejects_existing_destinations_revoked_guards_and_changed_originals_before_commands() {
    for variant in ["same", "existing", "authority", "checkpoint", "bytes"] {
        let test = targets::targets_fixture(1);
        let accepted = database::inspect_failed_targets(
            &test.storage(),
            &test.directory,
            &test.source(),
            &Verifier::new(&test, false),
        )
        .unwrap();
        let directory = if variant == "same" {
            test.directory.clone()
        } else {
            test.fixture.local.join("rejected-resumption")
        };
        if variant == "existing" {
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("user-original.json"), b"preserve\n").unwrap();
        }
        if variant == "bytes" {
            let path = test.directory.join("before-target-shared-control.json");
            let mut bytes = fs::read(&path).unwrap();
            bytes.push(b'\n');
            fs::write(path, bytes).unwrap();
        }
        let original = files(&test.directory);
        let destination = directory.is_dir().then(|| files(&directory));
        let transport = FakeTransport::new(&test.fixture, false, false);
        let checkpoint = || -> Result<()> {
            if variant == "checkpoint" {
                Err("夹具前置检查拒绝续行".into())
            } else {
                Ok(())
            }
        };
        assert!(
            database::capture_source_resuming(
                &test.storage(),
                &directory,
                &transport,
                &checkpoint,
                &test.source(),
                database::CapturedPrefix::Targets(&accepted),
                &Verifier::new(&test, variant == "authority"),
            )
            .is_err(),
            "{variant}"
        );
        assert_no_transport(&transport, variant);
        assert_eq!(files(&test.directory), original, "{variant}");
        if let Some(destination) = destination {
            assert_eq!(files(&directory), destination, "{variant}");
        }
        assert!(!directory.join("inventory.json").exists(), "{variant}");
    }
}
