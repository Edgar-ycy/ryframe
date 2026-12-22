use super::*;

const RESTORE_SCOPE: &str = "services-fixture-seed-v1p14r4";
const MEASUREMENT_SCOPE: &str = "services-fixture-candidate-v1p16r4";

fn closure() -> Value {
    let observed = |scope: &str| {
        json!({"scope_id":scope,"restart_authorized":false,
        "normal_shutdown_proof":null,"status":"external_termination_observed",
        "remote_writes":0,"automatic_retry_permitted":false})
    };
    json!({"kind":"measurement-interruption-lock-closure","format_version":1,
        "status":"locks_released","remote_writes_reconciled":false,"restart_authorized":false,
        "evidence":{"restore":observed(RESTORE_SCOPE),"measurement":observed(MEASUREMENT_SCOPE)}})
}

#[test]
fn successor_is_not_a_claim_that_unsettled_operations_completed() -> Result<()> {
    let proof = closure();
    for scope in [RESTORE_SCOPE, MEASUREMENT_SCOPE] {
        assert_eq!(closing_evidence(&proof, scope)?["scope_id"], scope);
    }
    assert!(closing_evidence(&proof, "services-fixture-candidate-elsewhere").is_err());
    for pointer in [
        "/kind",
        "/format_version",
        "/status",
        "/remote_writes_reconciled",
        "/restart_authorized",
        "/evidence/restore/scope_id",
        "/evidence/restore/status",
        "/evidence/restore/remote_writes",
        "/evidence/restore/normal_shutdown_proof",
        "/evidence/restore/restart_authorized",
        "/evidence/restore/automatic_retry_permitted",
    ] {
        let mut modified = proof.clone();
        *modified.pointer_mut(pointer).unwrap() = Value::Bool(true);
        assert!(
            closing_evidence(&modified, RESTORE_SCOPE).is_err(),
            "{pointer}"
        );
    }
    let mut swapped = proof;
    swapped["evidence"]["measurement"] = swapped["evidence"]["restore"].take();
    assert!(closing_evidence(&swapped, MEASUREMENT_SCOPE).is_err());
    Ok(())
}

#[test]
fn storage_selection_rejects_foreign_input_and_existing_attempt_without_writes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let terminal = terminal_path(root.path());
    for write in [false, true] {
        for (path, sha) in [
            (terminal.clone(), "wrong"),
            (terminal.with_extension("pending"), TERMINAL_SHA),
        ] {
            assert!(run(root.path(), root.path(), &path, sha, write).is_err());
        }
    }
    assert_eq!(fs::read_dir(root.path())?.count(), 0);
    let prior = root.path().join(CHILD);
    absent(&prior)?;
    fs::create_dir(&prior)?;
    let intent = prior.join("manifest.json");
    fs::write(&intent, b"retained")?;
    assert!(absent(&prior).is_err());
    assert!(absent(&intent).is_err());
    assert_eq!(fs::read(&intent)?, b"retained");
    Ok(())
}

#[test]
fn stamp_denies_marker_writes_and_preserves_both_failures() {
    let stamp = sealed(&json!({"sha256":"a".repeat(64)}));
    assert_eq!(stamp["terminal_sha256"], TERMINAL_SHA);
    assert_eq!(stamp["marker_write_authorized"], false);
    assert_eq!(stamp["remote_writes"], 0);
    assert_ne!(stamp, sealed(&json!({"sha256":"b".repeat(64)})));
    let err = finish::<()>(Err("phase_failed".into()), Err("final_failed".into()))
        .unwrap_err()
        .to_string();
    assert!(err.contains("phase_failed") && err.contains("final_failed"));
    assert!(finish(Ok(()), Err("final_failed".into())).is_err());
}
#[test]
fn failed_or_interrupted_publication_cannot_be_consumed() -> Result<()> {
    let root = tempfile::tempdir()?;
    publication_complete(root.path())?;
    for name in [".verified.json.1234.pending", "seal-failure-0001.json"] {
        let dir = root.path().join(name.replace('.', "_"));
        fs::create_dir(&dir)?;
        let file = dir.join(name);
        fs::write(&file, b"retained")?;
        assert!(publication_complete(&dir).is_err());
        assert_eq!(fs::read(file)?, b"retained");
    }
    Ok(())
}
