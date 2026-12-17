use super::*;

fn binding() -> Binding {
    Binding {
        backend: PathBuf::from("coordinator"),
        execution: PathBuf::from("published"),
        manifest: json!({"sha256":"dual"}),
        review: json!({"sha256":"review"}),
        publication: json!({"sha256":"publication"}),
        maintenance: json!({"sha256":"maintenance"}),
        snapshot: json!({"head":"source"}),
    }
}

#[test]
fn successor_maintenance_requires_full_published_inventory_when_recorded() {
    let snapshot = json!({"head":"same","patch_sha256":"patch","files":5});
    let mut source = json!({"snapshot":snapshot,"worktree_fingerprint":"all"});
    source["snapshot"]["clean"] = json!(true);
    let inventory = json!({"source":source,"files":["input"],"guard":{"index_sha256":"index"}});
    let receipt = json!({"source":source,"source_inventory":inventory});
    verify_inventory(&inventory, &snapshot, &receipt).unwrap();
    verify_inventory(&inventory, &snapshot, &json!({"source":source})).unwrap();
    for pointer in [
        "/source/worktree_fingerprint",
        "/source/snapshot/clean",
        "/source_inventory/files/0",
        "/source_inventory/guard/index_sha256",
    ] {
        let mut changed = receipt.clone();
        *changed.pointer_mut(pointer).unwrap() = json!("changed");
        assert!(verify_inventory(&inventory, &snapshot, &changed).is_err());
    }
    assert!(verify_inventory(&inventory, &json!({"head":"other"}), &receipt).is_err());
}

#[test]
fn successor_maintenance_scope_checks_terminal_binding_and_does_not_escape() {
    let visits = Cell::new(0);
    let outside = || observe(|_| Ok(7)).unwrap();
    assert_eq!(outside(), None);
    let observed = scoped(
        || {
            visits.set(visits.get() + 1);
            Ok(binding())
        },
        || {
            assert_eq!(outside(), Some(7));
            observe(|_| Ok(8))
        },
    )
    .unwrap();
    assert_eq!(observed, Some(8));
    assert_eq!(visits.get(), 2);
    assert_eq!(outside(), None);
    let drift = || {
        let mut current = binding();
        if visits.replace(3) == 3 {
            current.manifest["sha256"] = json!("changed");
        }
        Ok(current)
    };
    assert!(scoped(drift, || observe(|_| Ok(()))).is_err());
    assert_eq!(outside(), None);
}

#[test]
fn successor_maintenance_no_missing_nested_or_ignored_proof() {
    assert!(scoped(|| Ok(binding()), || Ok(())).is_err());
    assert!(
        scoped(
            || Ok(binding()),
            || {
                observe(|_| Ok(()))?;
                assert!(scoped(|| Ok(binding()), || Ok(())).is_err());
                Ok(())
            }
        )
        .is_err()
    );
    assert!(
        scoped(
            || Ok(binding()),
            || {
                assert!(observe::<()>(|_| Err("原件漂移".into())).is_err());
                assert!(observe(|_| Ok(())).is_err());
                Ok(())
            }
        )
        .is_err()
    );
    assert!(
        scoped(
            || Ok(binding()),
            || {
                assert!(reject_publish().is_err());
                Ok(())
            }
        )
        .is_err()
    );
    reject_publish().unwrap();
}

#[test]
fn successor_maintenance_keeps_original_failure_and_checks_terminal_even_on_error() {
    let entered = Cell::new(false);
    let error = scoped::<()>(
        || {
            if entered.replace(true) {
                Err("存储锁变化".into())
            } else {
                Ok(binding())
            }
        },
        || Err("原核验失败".into()),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("原核验失败") && error.contains("存储锁变化"));
    assert!(scoped(|| Ok(binding()), || observe(|_| Ok(()))).is_ok());
}
