use super::*;

#[test]
fn source_loss_never_authorizes_replaying_sessions_or_extra_target_keys() {
    let mut existing = json!({"ryframe:{seed}:.ryframe-owner":{"kind":"string"}});
    let mut entries = json!({});
    for i in 0..33 {
        existing[format!("ryframe:{{seed}}:.observed-refresh-family-sha256:{i:064x}")] =
            json!({"kind":"hash"});
    }
    for i in 0..22 {
        existing[format!("ryframe:{{seed}}:authorization:{{seed-{i}}}:epoch")] =
            json!({"kind":"string"});
        entries[format!("ryframe:{{seed}}:.observed-online-session-sha256:{i:064x}")] =
            json!({"kind":"online-session","sid_sha256":format!("{i:064x}")});
        entries[format!("ryframe:{{seed}}:online-user:index:tenant:seed-{i}")] =
            json!({"kind":"online-index"});
        entries[format!("ryframe:{{seed}}:v0.5:refresh-family-index:tenant:seed-{i}")] =
            json!({"kind":"refresh-index"});
    }
    let mut image = json!({"owner":"ryframe-owner:v1:seed:redis","sentinel":"devex-fresh:seed",
    "keys":existing.as_object().unwrap().keys().collect::<Vec<_>>(),"existing":existing,"candidate_session_entries":entries});
    let request = json!({"target":{"scope_id":"candidate"},"id":"fresh","reset":{
        "sentinel_key":"ryframe:devex-fresh:candidate:sentinel","sentinel_value":"devex-fresh:fresh"}});
    let init = json!({"redis":{"owner":"ryframe-owner:v1:candidate:redis","sentinel":"devex-fresh:fresh",
        "keys":["ryframe:{candidate}:.ryframe-owner"]}});
    let check = |value: &Value, target: &Value| {
        loss_record(
            &json!("seed"),
            value,
            &json!({"sha256":"original"}),
            &request,
            target,
        )
    };
    let loss = check(&image, &init).unwrap();
    assert_eq!(loss["source_resume_allowed"], false);
    assert_eq!(loss["refresh_indexes"], 22);
    let mut extra = init.clone();
    extra["redis"]["keys"]
        .as_array_mut()
        .unwrap()
        .push(json!("other"));
    assert!(check(&image, &extra).is_err());
    let mut missing = image.clone();
    missing["candidate_session_entries"]
        .as_object_mut()
        .unwrap()
        .remove("ryframe:{seed}:online-user:index:tenant:seed-0");
    assert!(check(&missing, &init).is_err());
    image["keys"][1] = image["keys"][0].clone();
    assert!(check(&image, &init).is_err());
}
