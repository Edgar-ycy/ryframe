use super::*;

const NS: &str = "ryframe:{test-scope}:";
const START: &str = "1970-01-01T00:16:40.500Z";
const FINISH: &str = "1970-01-01T00:16:42.125Z";
const FIRST: i64 = 1_000;

fn compare(
    before: &Value,
    after: &Value,
    subjects: &Value,
    start: &str,
    end: &str,
) -> Result<Value> {
    compare_with_mirrors(before, after, subjects, start, end, &RedisMirrors::new())
}

fn key(relative: &str) -> String {
    format!("{NS}{relative}")
}

fn family_key(digest: &str) -> String {
    key(&format!("{FAMILY_PREFIX}{digest}"))
}

fn refresh(tenant: &str, user: i64, sid: &str, created: i64) -> Value {
    let expires = created + LEASE_SECONDS;
    json!({"kind":"hash","sha256":"a".repeat(64),"expires_at_ms":expires * 1_000,
        "family":{"tenant_id":tenant,"user_id":user,"sid_sha256":sid,"rotated_at":created,
            "absolute_exp":expires,"revoked":true,"never_rotated":true}})
}

fn list_keys(image: &mut Value) {
    let mut keys = image["existing"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    image["keys"] = json!(keys);
}

fn fixture() -> (Value, Value, Value) {
    let owner = "ryframe-owner:v1:test-scope:redis";
    let mut before = json!({"keys":[],"owner":owner,"sentinel":"original-sentinel","existing":{}});
    before["existing"][key(OWNER_KEY)] = json!({"kind":"string","expires_at_ms":null,
        "sha256":hex::encode(Sha256::digest(owner.as_bytes()))});
    before["existing"][key("authorization:{tenant-01}:epoch")] =
        json!({"kind":"string","expires_at_ms":null,"sha256":"b".repeat(64)});
    before["existing"][key("authorization:{tenant-01}:user:1:snapshots:v4")] =
        json!({"kind":"hash","expires_at_ms":9_999_999,"sha256":"c".repeat(64)});
    before["existing"][family_key(&"d".repeat(64))] =
        refresh("old-tenant", 91, &"d".repeat(64), 940);
    list_keys(&mut before);
    let mut after = before.clone();
    let mut subjects = Vec::new();
    for user in (1..=SESSION_COUNT as i64).rev() {
        let tenant = format!("tenant-{user:02}");
        let sid = format!("{user:064x}");
        after["existing"][family_key(&sid)] = refresh(&tenant, user, &sid, FIRST + user % 3);
        subjects.push(json!({"tenant_id":tenant,"user_id":user.to_string(),"sid_sha256":sid}));
    }
    list_keys(&mut after);
    (before, after, json!(subjects))
}

#[test]
fn warm_effects_preserve_old_keys_and_bind_exact_eleven_terminal_sessions() {
    let (before, after, subjects) = fixture();
    let result = compare(&before, &after, &subjects, START, FINISH).unwrap();
    assert_eq!(result["preserved_keys"], 4);
    let retained = result["retained_revoked_sessions"].as_array().unwrap();
    assert_eq!(retained.len(), SESSION_COUNT);
    assert_eq!(retained[0]["user_id"], "1");
    assert_eq!(retained[0]["sid_sha256"], format!("{:064x}", 1));
    assert_eq!(
        retained[0]["expires_at_ms"],
        (FIRST + 1 + LEASE_SECONDS) * 1_000
    );
    assert_eq!(retained[10]["user_id"], "11");
    assert!(compare(&before, &after, &subjects, FINISH, START).is_err());
}

#[test]
fn warm_effects_require_every_rebuilt_mirror_without_expiry_and_keep_sessions_strict() {
    let (mut before, mut after, subjects) = fixture();
    let owner = key(OWNER_KEY);
    before["existing"]
        .as_object_mut()
        .unwrap()
        .retain(|key, _| *key == owner);
    after["existing"]
        .as_object_mut()
        .unwrap()
        .retain(|key, value| {
            *key == owner
                || value["family"]["rotated_at"]
                    .as_i64()
                    .is_some_and(|time| time >= FIRST)
        });
    list_keys(&mut before);
    let mut mirrors = RedisMirrors::new();
    for id in 1..=11 {
        for relative in [
            format!("authorization:{{tenant-{id:02}}}:epoch"),
            format!("authorization:{{tenant-{id:02}}}:user:{id}:version"),
        ] {
            let name = key(&relative);
            let expected = id.to_string();
            after["existing"][&name] = json!({"kind":"string","expires_at_ms":null,
                "sha256":hex::encode(Sha256::digest(expected.as_bytes()))});
            mirrors.insert(name, expected);
        }
    }
    list_keys(&mut after);
    let reconcile = |before: &Value, after: &Value| {
        compare_with_mirrors(before, after, &subjects, START, FINISH, &mirrors)
    };
    assert_eq!(reconcile(&before, &after).unwrap()["preserved_keys"], 1);
    assert!(compare(&before, &after, &subjects, START, FINISH).is_err());

    let mirror = key("authorization:{tenant-01}:epoch");
    let mut changed = after.clone();
    changed["existing"][&mirror]["expires_at_ms"] = json!(1_900_000);
    assert!(reconcile(&before, &changed).is_err());
    changed["existing"][&mirror] = after["existing"][&mirror].clone();
    changed["existing"][&mirror]["sha256"] = json!("0".repeat(64));
    assert!(reconcile(&before, &changed).is_err());
    changed["existing"].as_object_mut().unwrap().remove(&mirror);
    list_keys(&mut changed);
    assert!(reconcile(&before, &changed).is_err());

    let mut unexpected = after.clone();
    unexpected["existing"][key("authorization:{foreign}:epoch")] =
        after["existing"][&mirror].clone();
    list_keys(&mut unexpected);
    assert!(reconcile(&before, &unexpected).is_err());
    let mut unrevoked = after.clone();
    unrevoked["existing"][family_key(&format!("{:064x}", 1))]["family"]["revoked"] = json!(false);
    assert!(reconcile(&before, &unrevoked).is_err());
    before["existing"][&mirror] = after["existing"][&mirror].clone();
    list_keys(&mut before);
    assert!(reconcile(&before, &after).is_err());
}

#[test]
fn warm_effects_reject_legacy_or_drifting_originals_and_unknown_keys() {
    let (before, after, subjects) = fixture();
    let original = key("authorization:{tenant-01}:user:1:snapshots:v4");
    let old_family = family_key(&"d".repeat(64));
    for (field, value) in [
        ("expires_at_ms", json!(9_999_998)),
        ("sha256", json!("f".repeat(64))),
        ("kind", json!("string")),
    ] {
        let mut drift = after.clone();
        drift["existing"][&original][field] = value;
        assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    }
    let mut drift = after.clone();
    drift["existing"][&old_family]["family"]["tenant_id"] = json!("foreign-tenant");
    assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    let mut missing = after.clone();
    missing["existing"]
        .as_object_mut()
        .unwrap()
        .remove(&original);
    list_keys(&mut missing);
    assert!(compare(&before, &missing, &subjects, START, FINISH).is_err());
    let mut unsorted = after.clone();
    unsorted["keys"].as_array_mut().unwrap().swap(0, 1);
    assert!(compare(&before, &unsorted, &subjects, START, FINISH).is_err());
    let mut unknown = after.clone();
    unknown["existing"][key("v0.5:refresh-family-index:tenant:tenant-01")] = json!({});
    list_keys(&mut unknown);
    assert!(compare(&before, &unknown, &subjects, START, FINISH).is_err());
    let mut legacy = before.clone();
    legacy.as_object_mut().unwrap().remove("existing");
    assert!(compare(&legacy, &after, &subjects, START, FINISH).is_err());
    let mut marker = after;
    marker["sentinel"] = json!("replacement");
    assert!(compare(&before, &marker, &subjects, START, FINISH).is_err());
    marker["sentinel"] = json!("");
    assert!(Image::read(&marker).is_err());
}

#[test]
fn warm_effects_reject_out_of_window_lease_drift_or_reused_producer_sessions() {
    let (before, after, subjects) = fixture();
    let first = family_key(&format!("{:064x}", 1));
    for (field, replacement) in [
        ("tenant_id", json!("wrong-actor")),
        ("user_id", json!(2)),
        ("revoked", json!(false)),
        ("never_rotated", json!(false)),
        ("sid_sha256", json!("0".repeat(63))),
    ] {
        let mut drift = after.clone();
        drift["existing"][&first]["family"][field] = replacement;
        assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    }
    let sid = format!("{:064x}", 1);
    let mut drift = after.clone();
    drift["existing"][&first] = refresh("tenant-01", 1, &sid, FIRST - 1);
    assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    drift["existing"][&first] = refresh("tenant-01", 1, &sid, FIRST + 3);
    assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    drift["existing"][&first] = after["existing"][&first].clone();
    let stretched = FIRST + 2 + LEASE_SECONDS;
    drift["existing"][&first]["family"]["absolute_exp"] = json!(stretched);
    drift["existing"][&first]["expires_at_ms"] = json!(stretched * 1_000);
    assert!(compare(&before, &drift, &subjects, START, FINISH).is_err());
    let mut reused = before.clone();
    reused["existing"][&first] = after["existing"][&first].clone();
    list_keys(&mut reused);
    assert!(compare(&reused, &after, &subjects, START, FINISH).is_err());
    let mut changed = subjects.clone();
    changed[0]["sid_sha256"] = subjects[1]["sid_sha256"].clone();
    assert!(compare(&before, &after, &changed, START, FINISH).is_err());
    changed = subjects.clone();
    changed[0]["tenant_id"] = subjects[1]["tenant_id"].clone();
    changed[0]["user_id"] = subjects[1]["user_id"].clone();
    assert!(compare(&before, &after, &changed, START, FINISH).is_err());
    changed = subjects;
    changed[0]["user_id"] = json!("011");
    assert!(compare(&before, &after, &changed, START, FINISH).is_err());
}
