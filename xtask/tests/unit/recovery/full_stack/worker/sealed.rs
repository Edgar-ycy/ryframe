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
