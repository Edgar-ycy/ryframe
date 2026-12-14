use super::*;
use crate::recovery::clone::native::{
    copy_ledger::session::tests::{ARTIFACT, Fixture},
    copy_owner::Role,
};

#[test]
fn copy_prepare_failure_retains_safe_locations_codes_and_original_output() -> Result<()> {
    use std::{fs, io};

    let root = tempfile::tempdir_in(crate::workspace::root_dir())?;
    let backend = root.path();
    let local = backend.join(".local-tests");
    fs::create_dir(&local)?;
    for code in [None, Some(5)] {
        let copy = local.join(if code.is_some() { "system" } else { "private" });
        let error = Attempt::start::<()>(backend, &copy, |_, _| {
            Err(code
                .map(io::Error::from_raw_os_error)
                .unwrap_or_else(|| io::Error::other("private-copy-password"))
                .into())
        })
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
            code
        );
        let path = copy.join("failure.json");
        let bytes = fs::read(&path)?;
        let saved: Value = serde_json::from_slice(&bytes)?;
        assert!(!saved.to_string().contains("private-copy-password"));
        let frames = saved["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 2);
        for (frame, function) in frames.iter().zip(["Attempt::start", "Attempt::failure"]) {
            assert_eq!(frame["file"], "publication.rs");
            assert_eq!(frame["function"], function);
            assert!(frame["line"].as_u64().is_some_and(|line| line > 0));
            assert_eq!(frame.as_object().unwrap().len(), 3);
        }
        assert_eq!(
            saved,
            json!({
                "format_version":1, "kind":"devex-copy-failure","phase":"prepare",
                "status":"needs_reconciliation","error_type":"NativeCopyError","frames":frames,
                "errno":code.filter(|_| cfg!(unix)), "winerror":code.filter(|_| cfg!(windows)),
                "automatic_retry":false,"automatic_resource_cleanup":false,
                "target_ready":false,"restore_success":false
            })
        );
        assert!(
            Attempt::start::<()>(backend, &copy, |_, _| panic!("已存在目录不能重新准备")).is_err()
        );
        assert_eq!(fs::read(&path)?, bytes);
        assert_eq!(fs::read_dir(&copy)?.count(), 1);
    }
    Ok(())
}

#[test]
fn copy_prepare_receipt_collision_retains_primary_error_and_redacts_both_failures() -> Result<()> {
    use std::{fs, io};
    let root = tempfile::tempdir_in(crate::workspace::root_dir())?;
    let backend = root.path();
    let local = backend.join(".local-tests");
    fs::create_dir(&local)?;
    let copy = local.join("private-diagnostic-password");
    let path = copy.join("failure.json");
    let error = Attempt::start::<()>(backend, &copy, |_, _| {
        fs::write(&path, b"prior evidence")?;
        Err(io::Error::other("private-copy-password").into())
    })
    .unwrap_err();
    let original = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(original.to_string(), "private-copy-password");
    let category = crate::recovery::clone::native::lifecycle::stage::failure_type(error.as_ref());
    assert_eq!(category, "CopyReceiptFailure");
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(text.contains("复制失败位置证据保存失败"));
        assert!(!text.contains("private-"));
    }
    assert_eq!(fs::read(&path)?, b"prior evidence");
    assert_eq!(fs::read_dir(copy)?.count(), 1);
    Ok(())
}

#[test]
fn database_dispatch_failure_keeps_original_intent_and_publishes_unaccepted_receipt() {
    let fixture = Fixture::new();
    let step = "database-control";
    let before = json!({"kind":"database","resource_sha256":"a".repeat(64),
        "schema_sha256":"b".repeat(64),"tables_sha256":"c".repeat(64),"preserved_sha256":"d".repeat(64)});
    let mut after = before.clone();
    after["tables_sha256"] = json!("e".repeat(64));
    let mut binding = None;
    let dispatch_error = "模拟数据库发送后未收到回应";
    let mut dispatches = 0;
    let transfer = fixture.run(Mode::New, |session, owner| {
        let (backend, _, _) = owner.ledger_binding();
        let copy = owner
            .lock_path(Role::Ledger)
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        binding = Some((backend.to_owned(), copy.to_owned()));
        session.intent(step, &before, &after, ARTIFACT)?;
        session.write_once(step, &before, &after, ARTIFACT, |check| {
            check()?;
            dispatches += 1;
            Err(dispatch_error.into())
        })
    });
    let (backend, copy) = binding.unwrap();
    assert_eq!(dispatches, 1);
    assert!(!copy.join("ledger/clone.lock").exists());
    assert!(!backend.join(".local-tests/target/initialize.lock").exists());
    let attempt = Attempt::new(Mode::New, &copy);
    let error = attempt
        .failure(
            &backend,
            &copy,
            transfer,
            "transfer",
            "database_dispatch_failure_keeps_original_intent_and_publishes_unaccepted_receipt",
        )
        .unwrap_err();
    assert_eq!(error.to_string(), dispatch_error);
    let receipt = copy.join("failure.json");
    let first = std::fs::read(&receipt).unwrap();
    let saved = document::read(&receipt).unwrap();
    assert_eq!(saved["kind"], "devex-copy-failure");
    assert_eq!(saved["phase"], "transfer");
    assert_eq!(saved["status"], "needs_reconciliation");
    for field in [
        "automatic_retry",
        "automatic_resource_cleanup",
        "target_ready",
        "restore_success",
    ] {
        assert_eq!(saved[field], false);
    }
    assert!(!copy.join("result.json").exists());
    assert!(
        fixture
            .run(Mode::Resume, |_, _| panic!("未知数据库步骤不允许续跑"))
            .is_err()
    );
    fixture
        .run(Mode::Reconcile, |session, _| {
            let steps = session.steps()?;
            assert_eq!(steps.len(), 1);
            assert_eq!(steps[step]["phase"], "unknown");
            assert_eq!(steps[step]["before"], before);
            assert_eq!(steps[step]["after"], after);
            assert_eq!(steps[step]["artifact_sha256"], ARTIFACT);
            Ok(())
        })
        .unwrap();
    assert_eq!(std::fs::read(receipt).unwrap(), first);
}
