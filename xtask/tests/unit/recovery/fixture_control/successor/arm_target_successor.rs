use super::*;
use serde_json::json;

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
