use super::*;
use std::{cell::Cell, fs};

fn setup(backend: &Path, run: &Path) -> (std::path::PathBuf, Bindings) {
    document::write_new(&run.join("manifest.json"), &json!({})).unwrap();
    state::initialize(run).unwrap();
    let (number, active) =
        state::begin(run, "seed-runtime", "source-generation-start", &json!({})).unwrap();
    let owner = json!({"fixture":"start-failure"});
    fs::create_dir(run.join("run.lock")).unwrap();
    document::write_new(&run.join("run.lock/owner.json"), &owner).unwrap();
    state::bind_controller(run, number, &owner, &active).unwrap();
    let output = run.join("g0001");
    fs::create_dir(&output).unwrap();
    document::write_new(&output.join("request.json"), &json!({"fixture":"request"})).unwrap();
    document::write_new(
        &output.join("intent.json"),
        &json!({"format_version":1,"kind":"seed-source-runtime-intent",
            "request":common::binding(&output.join("request.json")).unwrap(),
            "runtime_directory":output.join("runtime"),
            "operations":{"api":"a".repeat(32),"worker":"b".repeat(32)}}),
    )
    .unwrap();
    super::super::directory(backend, &output).unwrap();
    let saved = state::load(run, false).unwrap();
    let bindings = Bindings::capture(run, &saved, &output, number).unwrap();
    (output, bindings)
}

#[test]
fn source_start_failure_is_private_create_only_and_does_not_interrupt_cleanup() {
    let backend = crate::workspace::root_dir();
    let root = backend.join(".local-tests");
    fs::create_dir_all(&root).unwrap();
    let run = tempfile::tempdir_in(root).unwrap();
    let (output, bindings) = setup(&backend, run.path());
    let path = output.join(FILE);
    let private = io::Error::other("private-start-fixture");
    bindings
        .publish(&backend, &output, Phase::AfterWorker, &private)
        .unwrap();
    let original = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&original).contains("private-start-fixture"));
    let value = document::read(&path).unwrap();
    assert_eq!(value["phase"], "after-worker");
    assert_eq!(value["category"], "system-io");
    assert!(value["os_error"].is_null());
    assert_eq!(classify(&io::Error::from_raw_os_error(5)).1, Some(5));
    let attempted = Cell::new(false);
    let cleaned = Cell::new(false);
    let primary = finish(
        Box::new(io::Error::from_raw_os_error(5)),
        |error| {
            attempted.set(true);
            bindings.publish(&backend, &output, Phase::WorkerStart, error)
        },
        || {
            assert!(attempted.get());
            cleaned.set(true);
            Ok(())
        },
    );
    assert!(cleaned.get());
    assert_eq!(
        primary.downcast_ref::<io::Error>().unwrap().raw_os_error(),
        Some(5)
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    super::super::directory(&backend, &output).unwrap();
    state::finish(run.path(), 1, None, Some("StageError")).unwrap();
    super::super::directory(&backend, &output).unwrap();

    let mut invalid = value;
    invalid["intent"]["sha256"] = json!("a".repeat(64));
    document::write_replace(&path, &invalid).unwrap();
    assert!(super::super::directory(&backend, &output).is_err());
}
