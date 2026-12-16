use super::*;
use serde_json::json;
use std::{cell::Cell, fs};

#[test]
fn retirement_checks_all_identities_once_and_restarts_at_lock_boundary() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("closed.json");
    fs::write(&path, b"{}")?;
    let binding = common::binding(&path)?;
    let members = json!({"members":[{"pid":7,"started":"81"}],"monitor":{"pid":6}});
    let calls = Cell::new(0);
    let check = || {
        verify(&path, &binding, &members, || {
            calls.set(calls.get() + 1);
            Ok(())
        })
    };
    check()?;
    check()?;
    assert_eq!(calls.get(), 2);
    for expected in [3, 4] {
        within(|| {
            check()?;
            assert!(within(|| Ok(())).is_err());
            check()?;
            assert_eq!(calls.get(), expected);
            Ok(())
        })?;
    }
    check()?;
    assert_eq!(calls.get(), 5);
    Ok(())
}

#[test]
fn retirement_rejects_replacement_drift_and_failed_first_lookup() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("closed.json");
    let other = root.path().join("another.json");
    fs::write(&path, b"{}")?;
    fs::write(&other, b"{}")?;
    let binding = common::binding(&path)?;
    let members = json!({"members":[{"pid":7,"started":"81"}],"monitor":{"pid":6}});
    let check = || verify(&path, &binding, &members, || Ok(()));
    let denied = within(|| {
        let result = verify(&path, &binding, &members, || Err("access denied".into()));
        assert!(check().is_err());
        result
    })
    .unwrap_err();
    assert!(denied.to_string().contains("access denied"));
    for (file, key, entry) in [
        (&other, &binding, &members),
        (&path, &Value::Null, &members),
        (
            &path,
            &binding,
            &json!({"members":[{"pid":7,"started":"82"}],"monitor":{"pid":6}}),
        ),
        (
            &path,
            &binding,
            &json!({"members":members["members"],"monitor":{"pid":5}}),
        ),
    ] {
        assert!(
            within(|| {
                check()?;
                assert!(verify(file, key, entry, || Ok(())).is_err());
                assert!(check().is_err());
                Ok(())
            })
            .is_err()
        );
    }
    within(|| {
        check()?;
        assert!(fs::write(&path, b"changed").is_err());
        check()
    })?;
    fs::write(&path, b"changed")?;
    assert!(within(check).is_err());
    Ok(())
}
