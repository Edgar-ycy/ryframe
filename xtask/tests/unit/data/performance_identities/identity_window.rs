use super::{RunLock, finish, record, with_binding};
use crate::{
    Result,
    data::performance_identities::{ledger::Ledger, state, test_fixture::Fixture},
};
use serde_json::json;
use std::fs;

fn owner() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[test]
fn identity_window_rechecks_sequence_prefix_and_refuses_unknown_writes() -> Result<()> {
    let fixture = Fixture::new();
    let root = fixture.root();
    let sequence = state::expected(&fixture.plan)?;
    assert_eq!(sequence.len(), 622);
    let (role, slot) = &sequence[0];
    let (grant, next_slot) = &sequence[1];

    let open = || Ledger::open(&fixture.plan, &root, "apply", &owner());
    let mut ledger = open()?;
    assert!(ledger.take(grant, next_slot).is_err());
    assert!(ledger.take(role, slot)?.is_none());
    ledger.started(role, slot)?;
    ledger.confirmed(role, slot, json!({"id":"1"}))?;
    ledger.close()?;
    assert!(ledger.current().is_err());

    let mut resumed = open()?;
    assert!(resumed.take(role, "wrong-slot").is_err());
    assert_eq!(resumed.take(role, slot)?.unwrap()["id"], "1");
    assert!(resumed.take(role, slot).is_err());
    assert!(resumed.take(grant, next_slot)?.is_none());
    resumed.started(grant, next_slot)?;
    resumed.close()?;
    assert!(open().is_err());
    let pending = fixture.ledger();
    assert_eq!(pending["status"], "needs-reconciliation");
    assert_eq!(pending["entries"][1]["phase"], "started");
    assert!(open().is_err());
    assert_eq!(fixture.ledger(), pending);
    Ok(())
}

#[test]
fn identity_window_rejects_owner_and_ledger_drift_without_claiming_replacements() -> Result<()> {
    for drift in ["same-bytes", "owner", "ledger"] {
        let fixture = Fixture::new();
        let root = fixture.root();
        let mut ledger = Ledger::open(&fixture.plan, &root, "apply", &owner())?;
        ledger.current()?;
        let path = root.join("lock");
        let ledger_path = root.join("ledger.json");
        match drift {
            "same-bytes" => {
                fs::rename(&path, root.join("prior-lock"))?;
                fs::copy(root.join("prior-lock"), &path)?;
            }
            "owner" => fs::write(&path, b"another-owner")?,
            _ => fs::write(&ledger_path, b"{}")?,
        }
        let before = fs::read(&ledger_path)?;
        let replacement = fs::read(&path)?;
        assert!(ledger.current().is_err());
        assert!(ledger.persist().is_err());
        assert_eq!(fs::read(&ledger_path)?, before);
        if drift == "ledger" {
            ledger.close()?;
        } else {
            assert!(ledger.close().is_err());
            assert_eq!(fs::read(&path)?, replacement);
        }
    }
    Ok(())
}

#[test]
fn identity_window_checks_state_before_and_after_success_and_error() -> Result<()> {
    for drift in ["before", "same-bytes", "link", "bytes", "lock", "none"] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let directory = root.join(".local-tests/quota");
        fs::create_dir_all(&directory)?;
        let path = directory.join("state.json");
        let binding = record(root, &path, &json!({"scope_id":"test"}))?;
        let held = same_file::Handle::from_path(&path)?;
        let plan = json!({"plan_sha256":"b".repeat(64)});
        let lock = RunLock::acquire(&directory, &plan, &owner())?;
        let alias = directory.join("alias");
        if drift == "before" {
            fs::hard_link(&path, &alias)?;
        }
        let mut called = false;
        let result = with_binding(&lock, &binding, &held, || {
            called = true;
            match drift {
                "same-bytes" => {
                    fs::rename(&path, &alias)?;
                    fs::copy(&alias, &path)?;
                }
                "link" => fs::hard_link(&path, &alias)?,
                "bytes" => {
                    fs::write(&path, b"{}")?;
                    return Err("原始操作失败".into());
                }
                "lock" => {
                    fs::write(directory.join("lock"), b"next-owner")?;
                    return Err("原始操作失败".into());
                }
                _ => {}
            }
            Ok(json!(true))
        });
        assert_eq!(called, drift != "before");
        let closed = finish(result, lock.release(), "测量锁释放");
        if drift == "none" {
            assert_eq!(closed?, json!(true));
            continue;
        }
        let error = closed.unwrap_err().to_string();
        if matches!(drift, "bytes" | "lock") {
            assert!(error.contains("原始操作失败"));
            assert!(error.contains("测量窗口终检"));
        }
        if drift == "lock" {
            assert!(error.contains("测量锁释放"));
            assert_eq!(fs::read(directory.join("lock"))?, b"next-owner");
        }
    }
    Ok(())
}
