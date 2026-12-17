use super::*;
use serde_json::json;

fn publication() -> Published {
    Published {
        identity: json!({"result":{"sha256":RESULT},"export":{"path":"manifest"}}),
        request: json!({"id":1}),
        generation: json!([2]),
        inventory: json!([3]),
        stop: json!({"pid":4}),
        quiescence: json!(5),
    }
}

#[test]
fn arm_projection_compares_all_fields_and_the_exact_root() -> Result<()> {
    let root = Path::new("registered");
    let full = publication();
    require_binding(root, &full.identity, root, &publication().identity)?;
    assert!(require_binding(root, &full.identity, Path::new("other"), &full.identity).is_err());
    let mut changed = publication().identity;
    changed["export"]["path"] = json!("other");
    assert!(require_binding(root, &full.identity, root, &changed).is_err());
    compare(&full, publication())?;
    for i in 0..6 {
        let mut current = publication();
        let field = match i {
            0 => &mut current.identity,
            1 => &mut current.request,
            2 => &mut current.generation,
            3 => &mut current.inventory,
            4 => &mut current.stop,
            _ => &mut current.quiescence,
        };
        *field = Value::Null;
        assert!(compare(&full, current).is_err());
    }
    Ok(())
}

#[test]
fn failed_binding_cannot_be_hidden_or_carried_across_a_new_window() -> Result<()> {
    let root = tempfile::tempdir()?;
    for _ in 0..2 {
        let failed = within(|| {
            assert!(within(|| Ok(())).is_err());
            let first = read(root.path(), &publication().identity)
                .err()
                .ok_or("缺原件必须失败")?;
            assert!(!first.to_string().contains("已失去导出保护"));
            let retry = read(root.path(), &publication().identity)
                .err()
                .ok_or("不得重试")?;
            assert!(retry.to_string().contains("已失去导出保护"));
            Ok(())
        });
        assert!(failed.unwrap_err().to_string().contains("核验未完成"));
        assert!(ACTIVE.with_borrow(Option::is_none));
    }
    within(|| Ok(()))
}

#[test]
fn terminal_errors_reject_success_and_keep_the_original_cause() {
    assert!(combine(Ok(()), Err("tree changed".into())).is_err());
    let err = combine::<()>(Err("observation failed".into()), Err("tree changed".into()))
        .unwrap_err()
        .to_string();
    assert!(err.contains("observation failed") && err.contains("tree changed"));
    let err = within::<()>(|| Err("observation failed".into())).unwrap_err();
    assert_eq!(err.to_string(), "observation failed");
    assert!(ACTIVE.with_borrow(Option::is_none));
}
