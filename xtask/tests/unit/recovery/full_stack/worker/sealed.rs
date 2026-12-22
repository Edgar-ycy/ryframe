use super::*;
use serde_json::json;

#[test]
fn stopped_members_require_success_and_the_exact_receipt_in_one_lock() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("members-stopped.json");
    let proof = json!({"members":[{"pid":12784,"started":"42","executable":"git.exe"}]});
    std::fs::write(&file, serde_json::to_vec(&proof)?)?;
    let binding = common::binding(&file)?;
    let tree = json!({"operation_id":"original"});
    let checks = std::cell::Cell::new(0);
    let full = || {
        checks.set(checks.get() + 1);
        Ok(())
    };
    let read = || verify(&file, &binding, &tree, &proof, full);
    with_history(|| {
        assert!(with_history(|| Ok(())).is_err());
        assert!(verify(&file, &binding, &tree, &proof, || Err("未确认退出".into())).is_err());
        read()?;
        read()?;
        assert_eq!(checks.get(), 1);
        for key in ["pid", "started", "executable"] {
            let mut changed = proof.clone();
            changed["members"][0][key] = json!("changed");
            assert!(verify(&file, &binding, &tree, &changed, full).is_err());
        }
        assert!(verify(&file, &binding, &json!({}), &proof, full).is_err());
        assert!(verify(&file, &json!({}), &tree, &proof, full).is_err());
        assert!(std::fs::OpenOptions::new().write(true).open(&file).is_err());
        assert_eq!(checks.get(), 1);
        Ok(())
    })?;
    read()?;
    assert_eq!(checks.get(), 2);
    let failed = with_history::<()>(|| {
        read()?;
        Err("现场中断".into())
    });
    assert!(failed.is_err());
    with_history(read)?;
    assert_eq!(checks.get(), 4);
    Ok(())
}

#[test]
fn candidate_stop_keeps_roles_separate_and_rechecks_both_after_an_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let original = |role: &str| -> Result<_> {
        let file = dir.path().join(format!("{role}-stopped.json"));
        let proof = json!({"role":role,"status":"stopped","members":[{"pid":32,"started":"42","executable":"git.exe"}]});
        std::fs::write(&file, serde_json::to_vec(&proof)?)?;
        let binding = common::binding(&file)?;
        Ok((file, binding, proof))
    };
    let api = original("api")?;
    let worker = original("worker")?;
    let calls = std::cell::RefCell::new(Vec::new());
    let observe = |(file, binding, proof): &(PathBuf, Value, Value), allow: bool| {
        let tree = json!({"role":proof["role"],"scope_id":"fixture-seed"});
        verify(file, binding, &tree, proof, || {
            calls.borrow_mut().push(proof["role"].clone());
            if !allow {
                return Err("成员退出未确认".into());
            }
            Ok(())
        })
    };

    let failure = with_history(|| {
        observe(&api, true)?;
        observe(&api, true)?;
        observe(&worker, false)
    });
    assert_eq!(failure.unwrap_err().to_string(), "成员退出未确认");
    with_history(|| {
        for _ in 0..3 {
            observe(&api, true)?;
            observe(&worker, true)?;
        }
        Ok(())
    })?;
    assert_eq!(*calls.borrow(), ["api", "worker", "api", "worker"]);
    Ok(())
}

#[test]
fn arm_members_only_select_exact_completed_original_pair() {
    let api = json!({"sha256":"577e7fc2bb0e216a9948d5092405eaa0351974416897455a3510969c58e2b645"});
    let worker =
        json!({"sha256":"10a7aa21fcb96003e29189c9706ba700aa6042803ddf5f8b7df2f0b270f7aff7"});
    let mut proof = json!({"role":"worker","scope_id":"fixture-seed-v1p14r4","status":"stopped"});
    assert!(arm_receipt(&worker, &proof));
    assert!(!arm_receipt(&api, &proof));
    proof["role"] = json!("api");
    assert!(arm_receipt(&api, &proof));
    for (key, value) in [
        ("role", "other"),
        ("status", "failed"),
        ("scope_id", "fixture-candidate-v1p14r4next"),
    ] {
        let mut changed = proof.clone();
        changed[key] = json!(value);
        assert!(!arm_receipt(&api, &changed));
    }
    assert!(!arm_receipt(&json!({"sha256":"changed"}), &proof));
}

#[test]
fn arm_members_cannot_borrow_another_window_or_unrelated_receipt() -> Result<()> {
    use crate::recovery::fixture_control::successor::arm_input::with_arm_reads;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("members-stopped.json");
    let proof = json!({"role":"worker","scope_id":"fixture-seed-v1p14r4","status":"stopped"});
    std::fs::write(&file, serde_json::to_vec(&proof)?)?;
    let binding = common::binding(&file)?;
    let calls = std::cell::Cell::new(0);
    let read = || {
        verify(&file, &binding, &json!({}), &proof, || {
            calls.set(calls.get() + 1);
            Ok(())
        })
    };
    with_history(|| {
        read()?;
        read()
    })?;
    assert_eq!(calls.get(), 1);
    with_arm_reads(|| {
        assert!(with_history(|| Ok(())).is_err());
        assert!(with_arm_history(|| Ok(())).is_err());
        read()?;
        read()?;
        Ok(())
    })?;
    assert_eq!(calls.get(), 3);
    let failed = with_arm_reads(|| {
        verify(&file, &binding, &json!({}), &proof, || {
            Err("首次未证实".into())
        })
    });
    assert!(failed.is_err());
    with_arm_reads(read)?;
    assert_eq!(calls.get(), 4);
    Ok(())
}
