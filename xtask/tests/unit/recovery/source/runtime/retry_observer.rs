use super::*;

struct Fixture {
    _root: tempfile::TempDir,
    generation: std::path::PathBuf,
    observer: std::path::PathBuf,
    start: Value,
    exit: Value,
    intent_sha: String,
    process_sha: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        let root_path =
            crate::recovery::fixture_control::portable_path(&root.path().canonicalize().unwrap());
        let generation = root_path.join("run/g0097");
        let directory = generation.join(RETRY_DIRECTORY);
        fs::create_dir_all(&directory).unwrap();
        let output = directory.join("source-runtime.json");
        let observer = root_path.join(DIRECTORY);
        fs::create_dir(&observer).unwrap();
        let start_path = root_path.join("source-start/0097.json");
        let start = json!({"path": start_path});
        let tool_sha = "A".repeat(64);
        let intent = json!({
            "operation": MODE,
            "original_start": start_path,
            "output": output,
            "tool_sha256": tool_sha,
        });
        let process = json!({
            "pid": std::process::id(),
            "created_utc": "2026-11-28T22:55:10.9140270Z",
            "mode": MODE,
            "tool_sha256": tool_sha,
            "output": output,
        });
        document::write_new(&observer.join("intent.json"), &intent).unwrap();
        document::write_new(&observer.join("process.json"), &process).unwrap();
        fs::write(observer.join("stdout.log"), b"").unwrap();
        fs::write(observer.join("stderr.log"), b"read-only failure").unwrap();
        let stdout = common::binding(&observer.join("stdout.log")).unwrap();
        let stderr = common::binding(&observer.join("stderr.log")).unwrap();
        let exit = json!({
            "pid": std::process::id(),
            "code": 1,
            "finished": "2026-11-29T20:31:00.4638751+08:00",
            "released": true,
            "stdout_sha256": stdout["sha256"].as_str().unwrap().to_uppercase(),
            "stderr_sha256": stderr["sha256"].as_str().unwrap().to_uppercase(),
            "result_sha256": null,
        });
        let intent_sha = Self::binding_sha(&observer.join("intent.json"));
        let process_sha = Self::binding_sha(&observer.join("process.json"));
        Self {
            _root: root,
            generation,
            observer,
            start,
            exit,
            intent_sha,
            process_sha,
        }
    }

    fn binding_sha(path: &Path) -> String {
        common::binding(path).unwrap()["sha256"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn write_exit(&self, exit: &Value) {
        fs::write(
            self.observer.join("exit.json"),
            serde_json::to_vec(exit).unwrap(),
        )
        .unwrap();
    }

    fn observe(&self) -> Result<Observation> {
        verify_receipts(
            &self.start,
            &self.generation,
            &self.observer,
            &self.intent_sha,
            &self.process_sha,
        )
    }

    fn verify(&self) -> Result<Value> {
        self.observe()
            .map(|observation| observation.files().clone())
    }

    fn admit(&self) -> Result<Observation> {
        verify_admission(
            &self.start,
            &self.generation,
            &self.observer,
            &self.intent_sha,
            &self.process_sha,
        )
    }
}

#[test]
fn terminal_observer_binds_the_original_five_files() {
    let fixture = Fixture::new();
    assert!(fixture.verify().is_err());
    fixture.write_exit(&fixture.exit);
    let admitted = fixture.verify().unwrap();
    assert_eq!(admitted.as_object().unwrap().len(), 5);
    assert_eq!(admitted["intent.json"]["sha256"], fixture.intent_sha);
    assert_eq!(
        admitted["exit.json"]["sha256"],
        Fixture::binding_sha(&fixture.observer.join("exit.json"))
    );
}

#[test]
fn terminal_observer_refuses_unrelated_or_unreleased_exit() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("pid", json!(0)),
        ("code", json!(0)),
        ("released", json!(false)),
        ("result_sha256", json!("present")),
        ("finished", json!("2026-11-29T06:55:10.9140270+08:00")),
        ("extra", json!(true)),
    ] {
        let mut exit = fixture.exit.clone();
        exit[key] = value;
        fixture.write_exit(&exit);
        assert!(fixture.verify().is_err(), "{key}");
    }
}

#[test]
fn terminal_observer_refuses_drift_lock_and_runtime_publication() {
    let fixture = Fixture::new();
    fixture.write_exit(&fixture.exit);
    fs::write(fixture.observer.join("stderr.log"), b"changed").unwrap();
    assert!(fixture.verify().is_err());
    fs::write(fixture.observer.join("stderr.log"), b"read-only failure").unwrap();

    let lock = fixture.generation.parent().unwrap().join("run.lock");
    fs::write(&lock, b"owner").unwrap();
    assert_eq!(
        fixture.admit().err().unwrap().to_string(),
        "原来源验证运行锁仍存在"
    );
    assert!(fixture.observe().is_ok());
    fs::remove_file(&lock).unwrap();
    assert_eq!(
        fixture.admit().err().unwrap().to_string(),
        "原控制器 PID 尚未退场或已被复用"
    );

    let output = fixture
        .generation
        .join(RETRY_DIRECTORY)
        .join("source-runtime.json");
    fs::write(output, b"published").unwrap();
    for result in [fixture.admit(), fixture.observe()] {
        assert_eq!(result.err().unwrap().to_string(), "原来源验证发布仍存在");
    }
}

#[test]
fn terminal_observer_refuses_wrong_start_or_launch_bytes() {
    let mut fixture = Fixture::new();
    fixture.write_exit(&fixture.exit);
    let start = fixture.start.clone();
    fixture.start["path"] = json!(fixture.generation.join("another-start.json"));
    assert!(fixture.verify().is_err());
    fixture.start = start;
    fs::write(fixture.observer.join("process.json"), b"{}").unwrap();
    assert!(fixture.verify().is_err());
}

#[test]
fn terminal_observer_refuses_hard_links_and_unregistered_members() {
    let fixture = Fixture::new();
    fixture.write_exit(&fixture.exit);
    let unexpected = fixture.observer.join("unrelated.json");
    fs::write(&unexpected, b"unexpected").unwrap();
    assert!(fixture.verify().is_err());
    fs::remove_file(unexpected).unwrap();

    let log = fixture.observer.join("stderr.log");
    fs::hard_link(&log, fixture.generation.join("log-alias")).unwrap();
    assert!(fixture.verify().is_err());
}

#[test]
fn bound_originals_recheck_uses_receipt_identity_after_lock_transition() {
    let fixture = Fixture::new();
    fixture.write_exit(&fixture.exit);
    let observation = fixture.observe().unwrap();

    let lock = fixture.generation.parent().unwrap().join("run.lock");
    fs::write(&lock, b"new owner").unwrap();
    assert_eq!(fixture.observe().unwrap().files(), observation.files());
    assert!(observation.verify_files().is_ok());

    let log = fixture.observer.join("stderr.log");
    let original = fixture.generation.join("old-stderr.log");
    fs::rename(&log, original).unwrap();
    fs::write(log, b"read-only failure").unwrap();
    assert!(observation.verify_files().is_err());
}
