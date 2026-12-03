use super::{Value, verify};
use crate::contract::sha256_hex;
use serde_json::json;

const OWNER: &str = "ryframe-owner:v1:fixture-scope:redis";
const OWNER_KEY: &str = "ryframe:{fixture-scope}:.ryframe-owner";
const SENTINEL: &str = "devex-fresh:original";
const BUSINESS_KEY: &str = "ryframe:{fixture-scope}:authorization:{tenant}:epoch";

fn images() -> (Value, Value, Value) {
    let marker =
        json!({"kind":"string","sha256":sha256_hex(OWNER.as_bytes()),"expires_at_ms":null});
    let mut before = json!({
        "databases":{"shared-control":{"sys_login_info":11},"shared":{"posts":3},"dedicated-a":{},"dedicated-b":{}},
        "schema":{"sys_login_info":["id","login_time"]},
        "objects":[{"key":"one","bytes":3}],
        "owners":[{"key":"owner","bytes":6}],
        "redis":{"owner":OWNER,"sentinel":SENTINEL,"keys":[OWNER_KEY],
            "existing":{(OWNER_KEY):marker}},
        "storage":{"rustfs":{"pid":40},"redis":{"pid":41,"started":"5200","run_id":"a".repeat(40),
            "platform":"windows","port":24370,"configuration":{"sha256":"b".repeat(64)}}}
    });
    let mut current = before.clone();
    before["redis"]["keys"] = json!([OWNER_KEY, BUSINESS_KEY]);
    before["redis"]["existing"][BUSINESS_KEY] =
        json!({"kind":"string","sha256":sha256_hex(b"17"),"expires_at_ms":null});
    current["storage"]["rustfs"]["pid"] = json!(64);
    current["storage"]["redis"]["pid"] = json!(65);
    current["storage"]["redis"]["started"] = json!("8700");
    current["storage"]["redis"]["run_id"] = json!("c".repeat(40));
    let successor_storage = current["storage"].clone();
    (before, current, successor_storage)
}

#[test]
fn accepts_only_the_registered_successor_and_restored_original_markers() {
    let (before, current, successor) = images();
    assert_ne!(before["redis"], current["redis"]);
    verify(&before, &current, &successor).unwrap();
}

#[test]
fn rejects_changes_to_the_complete_database_schema_object_and_owner_images() {
    let (before, current, successor) = images();
    for (field, value) in [
        (
            "databases",
            json!({"shared-control":{"sys_login_info":12},"shared":{"posts":3},"dedicated-a":{},"dedicated-b":{}}),
        ),
        ("schema", json!({"sys_login_info":["id"]})),
        ("objects", json!([{"key":"two","bytes":3}])),
        ("owners", json!([{"key":"changed-owner","bytes":6}])),
    ] {
        let mut changed = current.clone();
        changed[field] = value;
        assert!(verify(&before, &changed, &successor).is_err(), "{field}");
    }
    let mut changed = current;
    changed["unexpected"] = json!(true);
    assert!(verify(&before, &changed, &successor).is_err());
}

#[test]
fn rejects_residual_redis_keys_and_any_marker_drift() {
    let (before, current, successor) = images();
    for (field, value) in [
        ("owner", json!("other-owner")),
        ("sentinel", json!("other-sentinel")),
        ("keys", json!([OWNER_KEY, BUSINESS_KEY])),
        ("existing", before["redis"]["existing"].clone()),
        ("existing", Value::Null),
    ] {
        let mut changed = current.clone();
        changed["redis"][field] = value;
        assert!(verify(&before, &changed, &successor).is_err(), "{field}");
    }
    let mut changed = current;
    changed["redis"]["existing"][OWNER_KEY]["expires_at_ms"] = json!(1_700_000_000_000_i64);
    assert!(verify(&before, &changed, &successor).is_err());
}

#[test]
fn rejects_an_unbound_storage_observation_and_a_changed_static_redis_identity() {
    let (before, current, successor) = images();
    let mut changed = current.clone();
    changed["storage"]["rustfs"]["pid"] = json!(66);
    assert!(verify(&before, &changed, &successor).is_err());
    let mut changed = current.clone();
    changed["storage"]["redis"]["run_id"] = json!("d".repeat(40));
    assert!(verify(&before, &changed, &successor).is_err());
    let mut changed = current;
    changed["storage"]["redis"]["port"] = json!(24371);
    assert!(verify(&before, &changed, &changed["storage"]).is_err());
}
