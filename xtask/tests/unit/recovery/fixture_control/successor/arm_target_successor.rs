use super::*;
use serde_json::json;

#[cfg(windows)]
#[test]
fn successor_maintenance_checkpoint_requires_the_locked_unbridged_recovery_scope() -> Result<()> {
    use crate::recovery::clone::native::lifecycle::lock::ProcessGuard;

    let temp = tempfile::tempdir()?;
    let run = temp.path();
    let target = json!({"target":{"scope_id":"fixture-candidate-v1p14r4next"}});
    let check = || require_held(run, &target, &[], false);
    assert!(check().is_err());
    let owner = ProcessGuard::acquire(run)?;
    check()?;
    assert!(require_held(run, &target, &[], true).is_err());
    assert!(require_held(run, &target, &[json!({"path":"bridge"})], false).is_err());
    let previous = json!({"target":{"scope_id":"fixture-candidate-v1p14r4"}});
    assert!(require_held(run, &previous, &[], false).is_err());
    drop(owner);
    assert!(check().is_err());
    Ok(())
}

#[test]
fn successor_arm_target_matches_the_exact_signed_scope() {
    let relation = json!({"review":{"path":"review"},"target":{"scope_id":"next","sentinel_key":"next:sentinel"}});
    let binding = json!({"path":"relation"});
    let request = json!({"format_version":2,"kind":"devex-clone-fresh-target-successor","side":"candidate",
        "candidate_relationship":binding,"review":relation["review"],"target":{"scope_id":"next"},
        "reset":{"sentinel_key":"next:sentinel"}});
    match_target(&request, &binding, &relation).unwrap();
    for (pointer, change) in [
        ("/format_version", json!(1)),
        ("/kind", json!("devex-clone-fresh-target")),
        ("/side", json!("seed")),
        ("/review/path", json!("old")),
        ("/candidate_relationship/path", json!("other")),
        ("/target/scope_id", json!("old")),
        ("/reset/sentinel_key", json!("old:sentinel")),
    ] {
        let mut altered = request.clone();
        *altered.pointer_mut(pointer).unwrap() = change;
        assert!(
            match_target(&altered, &binding, &relation).is_err(),
            "{pointer}"
        );
    }
}
