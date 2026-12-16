use super::*;
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
};

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temporary = tempfile::tempdir().unwrap();
    let backend = temporary.path().to_owned();
    let run = backend.join(".local-tests/measured/service-run");
    fs::create_dir_all(&run).unwrap();
    (temporary, backend, run)
}

#[test]
fn measurement_input_refuses_missing_or_changed_binding_and_lock_loss() {
    let (_dir, backend, run) = fixture();
    let active = AtomicBool::new(true);
    let guard = || -> Result<()> {
        if !active.load(Ordering::SeqCst) {
            return Err("模拟锁失效".into());
        }
        Ok(())
    };
    let mut held = Held {
        backend: &backend,
        guard: &guard,
        inputs: Vec::new(),
    };
    let path = run.join("state.json");
    fs::write(&path, b"{}").unwrap();
    let descriptor = common::binding(&path).unwrap();
    let mut missing = descriptor.clone();
    missing["path"] = json!(run.join("other.json"));
    assert!(held.bound(&missing, "未登记").is_err());
    fs::write(&path, b"{ }").unwrap();
    assert!(held.bound(&descriptor, "相同语义但字节变化").is_err());
    let new_binding = common::binding(&path).unwrap();
    let file = held.bound(&new_binding, "原件").unwrap();
    assert_eq!(file.raw, b"{ }");
    held.check().unwrap();
    active.store(false, Ordering::SeqCst);
    assert!(held.check().is_err());
}

#[test]
fn measurement_input_guard_refuses_access_before_loading_any_file() {
    let empty = Value::Null;
    let never = Path::new("unregistered");
    let source = Source {
        backend: never,
        run: never,
        plan: &empty,
        report: &empty,
        state: &empty,
    };
    let guard = || -> Result<()> { Err("原受管锁未持有".into()) };
    assert_eq!(
        source.load(&guard).err().unwrap().to_string(),
        "原受管锁未持有"
    );
}

#[test]
fn measurement_input_reconstructs_only_sealed_controller_and_detects_predecessor_drift() {
    let (_dir, _backend, run) = fixture();
    let running = json!({"number":5,"status":"running","started_at":"2026-01-02T03:04:05Z",
        "stage":"fixture-services","mode":"restart","result":null,"error_type":null,"finished_at":null,
        "sources":{"restart_predecessor":{"sha256":"a".repeat(64)}}});
    fs::write(state::controller_path(&run,5),document::canonical_bytes(&json!({
        "format_version":1,"kind":"devex-stage-controller","owner":{},"attempt":5,"attempt_sha256":hash(&running).unwrap()
    })).unwrap()).unwrap();
    assert!(running_attempt(&running).is_err());
    let mut row = running.clone();
    row["status"] = json!("passed");
    row["finished_at"] = json!("2026-01-02T03:04:06Z");
    row["result"] = json!({"path":run.join("results/0005.json")});
    assert_eq!(running_attempt(&row).unwrap(), running);
    state::controller_record(&run, 5, &running_attempt(&row).unwrap()).unwrap();
    row["sources"]["restart_predecessor"]["sha256"] = json!("b".repeat(64));
    assert!(state::controller_record(&run, 5, &running_attempt(&row).unwrap()).is_err());
    for (field, value) in [
        ("status", json!("failed")),
        ("error_type", json!("unknown")),
        ("finished_at", Value::Null),
        ("result", Value::Null),
    ] {
        let mut incomplete = row.clone();
        incomplete[field] = value;
        assert!(running_attempt(&incomplete).is_err());
    }
}

#[test]
fn measurement_input_requires_distinct_registered_images_in_original_order() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = base.join("r2");
    let report = base.join("observe.json");
    let before = work.join("restore-candidate-before/image.json");
    let first = base.join("observe.json.observations/first/image.json");
    let last = base.join("observe.json.observations/last/image.json");
    check_image_paths(&work, &report, &before, &first, &last).unwrap();
    for (a, b, c) in [
        (&first, &first, &last),
        (&before, &last, &first),
        (&before, &first, &first),
    ] {
        assert!(check_image_paths(&work, &report, a, b, c).is_err());
    }
    assert!(check_image_paths(&work, &base.join("later.json"), &before, &first, &last).is_err());
}
