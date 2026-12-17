use super::*;
use serde_json::json;

#[test]
fn held_relations_bind_every_read_and_expire_after_one_observation() -> Result<()> {
    let root = Path::new("backend");
    let current = publication();
    let result = &current.identity["result"];
    assert!(observed(root, &current.identity)?.is_none());
    with_held_relations(root, result, || {
        remember(root, &current)?;
        for _ in 0..4 {
            assert!(observed(root, &current.identity)? == Some(publication()));
        }
        Ok(())
    })?;
    assert!(observed(root, &current.identity)?.is_none());
    assert!(with_held_relations(root, result, || observed(root, &current.identity)).is_err());
    assert!(with_held_relations(root, result, || remember(root, &current)).is_err());
    Ok(())
}

#[test]
fn held_relations_reject_wrong_root_drift_and_nested_or_failed_operations() -> Result<()> {
    let root = Path::new("root");
    let published = publication();
    let result = &published.identity["result"];
    let mut drift = published.identity.clone();
    drift["export"]["path"] = json!("new");
    for (path, identity) in [(Path::new("other"), &published.identity), (root, &drift)] {
        assert!(
            with_held_relations(root, result, || {
                remember(root, &published)?;
                observed(root, &published.identity)?;
                assert!(observed(path, identity).is_err());
                Ok(())
            })
            .is_err()
        );
    }
    assert!(
        with_held_relations(root, result, || {
            remember(root, &published)?;
            observed(root, &published.identity)?;
            assert!(with_held_relations(root, result, || Ok(())).is_err());
            Ok(())
        })
        .is_err()
    );
    assert!(
        with_held_relations(root, result, || {
            remember(root, &published)?;
            observed(root, &published.identity)?;
            remember(root, &published)
        })
        .is_err()
    );
    let err = with_held_relations::<()>(root, result, || {
        remember(root, &published)?;
        Err("原始错误".into())
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "原始错误");
    assert!(observed(root, &published.identity)?.is_none());
    with_held_relations(root, &json!({"sha256":"unrelated"}), || {
        assert!(observed(root, &published.identity)?.is_none());
        Ok(())
    })
}

fn publication() -> Published {
    Published {
        identity: json!({"result":{"sha256":RESULT,"path":"original.json","bytes":16},"export":{"path":"manifest"}}),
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
    require_binding(
        root,
        &full.identity,
        root,
        &full.identity["result"],
        Some(&publication().identity),
    )?;
    assert!(
        require_binding(
            root,
            &full.identity,
            Path::new("other"),
            &full.identity["result"],
            Some(&full.identity)
        )
        .is_err()
    );
    let mut changed = publication().identity;
    changed["export"]["path"] = json!("other");
    assert!(
        require_binding(
            root,
            &full.identity,
            root,
            &full.identity["result"],
            Some(&changed)
        )
        .is_err()
    );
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
fn arm_terminal_keeps_stop_history_until_success_or_combined_failure() -> Result<()> {
    use crate::recovery::full_stack::worker::sealed::{with_arm_history, with_history};
    for (fail, fail_end) in [(false, false), (true, false), (false, true), (true, true)] {
        let called = std::cell::Cell::new(false);
        let output = within_checked(
            || {
                assert!(with_history(|| Ok(())).is_err());
                if fail {
                    Err("操作异常".into())
                } else {
                    Ok(())
                }
            },
            |_| {
                called.set(true);
                assert!(ACTIVE.with_borrow(Option::is_none));
                assert!(with_arm_history(|| Ok(())).is_err());
                assert!(with_history(|| Ok(())).is_err());
                if fail_end {
                    Err("终检异常".into())
                } else {
                    Ok(())
                }
            },
        );
        assert!(called.get());
        assert_eq!(output.is_err(), fail || fail_end);
        if let Err(error) = output {
            assert_eq!(error.to_string().contains("操作异常"), fail);
            assert_eq!(error.to_string().contains("终检异常"), fail_end);
        }
        with_arm_history(|| Ok(()))?;
        assert!(ACTIVE.with_borrow(Option::is_none));
    }
    Ok(())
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

#[test]
fn arm_direct_checks_the_whole_result_and_relation_checks_the_whole_identity() -> Result<()> {
    let root = Path::new("registered");
    let original = publication().identity;
    let result = &original["result"];
    require_binding(root, &original, root, result, None)?;
    require_binding(root, &original, root, result, Some(&original))?;
    for (key, value) in [
        ("path", json!("other.json")),
        ("bytes", json!(17)),
        ("sha256", json!("other")),
        ("extra", json!(true)),
    ] {
        let mut changed = result.clone();
        changed[key] = value;
        assert!(require_binding(root, &original, root, &changed, None).is_err());
        assert!(require_binding(root, &original, root, &changed, Some(&original)).is_err());
    }
    assert!(require_binding(root, &original, Path::new("other"), result, None).is_err());
    let mut rebound = original.clone();
    rebound["source_generation"] = json!("other");
    assert!(require_binding(root, &original, root, result, Some(&rebound)).is_err());
    Ok(())
}

#[test]
fn direct_and_relationship_share_failures_but_not_the_next_window() -> Result<()> {
    let root = tempfile::tempdir()?;
    let original = publication().identity;
    let descriptor = &original["result"];
    let direct = || with_arm_direct(root.path(), descriptor, |load| load().map(drop));
    let relation = || read(root.path(), &original).map(drop);
    for direct_first in [true, false] {
        let failure = within(|| {
            let first = if direct_first { direct() } else { relation() };
            let retry = if direct_first { relation() } else { direct() };
            assert!(!first.unwrap_err().to_string().contains("已失去导出保护"));
            assert!(retry.unwrap_err().to_string().contains("已失去导出保护"));
            Ok(())
        });
        assert!(failure.unwrap_err().to_string().contains("核验未完成"));
        assert!(ACTIVE.with_borrow(Option::is_none));
    }
    assert!(direct().is_err());
    within(|| Ok(()))
}

#[test]
fn direct_preflight_failure_is_sticky_only_for_the_registered_export() -> Result<()> {
    let root = Path::new("registered");
    let fail =
        |descriptor: &Value| with_arm_direct::<()>(root, descriptor, |_| Err("缺少原账本".into()));
    within(|| {
        assert!(fail(&json!({"sha256":"other"})).is_err());
        Ok(())
    })?;
    let failure = within(|| {
        assert!(fail(&publication().identity["result"]).is_err());
        Ok(())
    });
    assert!(failure.unwrap_err().to_string().contains("核验未完成"));
    Ok(())
}

#[test]
fn plan_backup_and_candidate_reads_cannot_hide_a_failed_arm_export() -> Result<()> {
    use crate::recovery::inputs::backup::{Backup, verify_frozen_source};
    let root = tempfile::tempdir()?;
    let original = publication().identity;
    let result = &original["result"];
    let check_backup = |descriptor: &Value| {
        let backup = Backup {
            result: json!({"source_export":{
                "kind":"restore-candidate-direct-source-export","result":descriptor
            }}),
            manifest: json!({}),
            incident_captured_at: None,
        };
        verify_frozen_source(root.path(), &backup)
    };
    let check_candidate =
        || {
            super::super::with_plan_direct(root.path(), result, None, |published| {
                Ok(published.identity)
            })
            .map(drop)
        };
    // 无现场原件。普通缺件应保留底层错误，仅本代窗口内的后续读取才因失效被拒绝。
    let outside = check_backup(result).unwrap_err().to_string();
    assert!(!outside.contains("已失去导出保护"));
    for backup_first in [true, false] {
        let failed = within(|| {
            let first = if backup_first {
                check_backup(result)
            } else {
                check_candidate()
            };
            assert_eq!(first.unwrap_err().to_string(), outside);
            let retry = if backup_first {
                check_candidate()
            } else {
                check_backup(result)
            };
            assert!(retry.unwrap_err().to_string().contains("已失去导出保护"));
            Ok(())
        });
        assert!(failed.unwrap_err().to_string().contains("核验未完成"));
        assert_eq!(check_candidate().unwrap_err().to_string(), outside);
    }
    let mut other = result.clone();
    other["sha256"] = json!("f".repeat(64));
    within(|| {
        assert!(check_backup(&other).is_err());
        Ok(())
    })?;
    let error = within(|| check_backup(result)).unwrap_err();
    assert_eq!(error.to_string(), outside);
    within(|| Ok(()))
}

#[test]
fn registration_history_accepts_only_fresh_explicit_relations() -> Result<()> {
    use crate::recovery::fixture_control::successor::arm_input::{
        with_arm_reads, with_registration_history,
    };
    let root = Path::new("registered");
    let current = publication();
    let result = &current.identity["result"];
    // 锁前一次、持锁两次。每次观察都必须重新接收已核验的直接发布。
    for count in [1, 2] {
        with_registration_history(|| {
            for _ in 0..count {
                assert!(observed(root, &current.identity)?.is_none());
                with_held_relations(root, result, || {
                    remember(root, &current)?;
                    for _ in 0..4 {
                        assert!(observed(root, &current.identity)? == Some(publication()));
                    }
                    Ok(())
                })?;
                assert!(observed(root, &current.identity)?.is_none());
            }
            Ok(())
        })?;
    }
    assert!(with_registration_history(|| with_held_relations(root, result, || Ok(()))).is_err());
    // 普通 ARM 命令仍独占自己的导出窗口，禁止混入显式关系。
    let nested = with_arm_reads(|| with_held_relations(root, result, || Ok(())));
    assert!(
        nested
            .unwrap_err()
            .to_string()
            .contains("不能借用其他命令窗口")
    );
    with_arm_reads(|| Ok(()))
}
