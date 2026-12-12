use super::*;
use std::path::Path;

const OWNER: &str = "ryframe:{safe-scope}:.ryframe-owner";
const OWNER_VALUE: &str = "ryframe-owner:v1:safe-scope:redis";
const SENTINEL: &str = "ryframe:devex-fresh:safe-scope:sentinel";
const VERSION: &str = "ryframe:{safe-scope}:authorization:{test-team}:user:35:version";
const SNAPSHOT: &str = "ryframe:{safe-scope}:authorization:{test-team}:user:35:snapshots:v4";
const SID: &str = "s-66d87deb-c2c0-4664-b7d7-be4b259dd746";
const FAMILY: &str =
    "ryframe:{safe-scope}:v0.5:refresh-family:s-66d87deb-c2c0-4664-b7d7-be4b259dd746";
const SID_SHA256: &str = "8d86323830ef7a5aaa16605d18a71106b8fb2cab08d7d56c2d6e905d9a084941";
const EXPIRES_MS: i64 = 1_700_000_600_000;

#[test]
fn warm_redis_requires_exact_v2_generation_and_source() {
    let mut generation = json!({
        "format_version": 2, "id": GENERATION_ID,
        "source_registration": {"sha256": SOURCE_SHA256}
    });
    assert!(applies(&generation));
    generation["format_version"] = json!(1);
    assert!(!applies(&generation));
    generation["format_version"] = json!(2);
    generation["id"] = json!("other");
    assert!(!applies(&generation));
    generation["id"] = json!(GENERATION_ID);
    generation["source_registration"]["sha256"] = json!(SOURCE_SHA256.to_uppercase());
    assert!(!applies(&generation));
}

#[test]
fn warm_redis_matches_only_frozen_product_key_grammar() {
    let prefix = "ryframe:{safe-scope}:";
    assert_eq!(
        key_kind(OWNER.strip_prefix(prefix).unwrap()),
        Some(Kind::String)
    );
    assert_eq!(
        key_kind(VERSION.strip_prefix(prefix).unwrap()),
        Some(Kind::String)
    );
    assert_eq!(
        key_kind(SNAPSHOT.strip_prefix(prefix).unwrap()),
        Some(Kind::AuthorizationSnapshot)
    );
    assert_eq!(
        key_kind(&format!("v0.5:refresh-family:{SID}")),
        Some(Kind::RefreshFamily(SID))
    );
    for key in [
        "authorization:{-invalid}:epoch",
        "authorization:{test-team}:user:035:version",
        "authorization:{test-team}:user:35:snapshots:v3",
        "v0.5:refresh-family:s-66d87deb-c2c0-1664-b7d7-be4b259dd746",
        "v0.5:refresh-family:s-66D87DEB-c2c0-4664-b7d7-be4b259dd746",
        "v0.5:refresh-family-index:tenant:test-team",
    ] {
        assert!(key_kind(key).is_none(), "{key}");
    }
}

#[test]
fn warm_redis_hash_rejects_duplicate_fields_and_checks_family_absolute_deadline() {
    let first = json!(["second", "value-b", "first", "value-a"]);
    let reordered = json!(["first", "value-a", "second", "value-b"]);
    assert_eq!(
        hash_pairs(&first, 2).unwrap(),
        hash_pairs(&reordered, 2).unwrap()
    );
    assert!(hash_pairs(&json!(["duplicate", "a", "duplicate", "b"]), 2).is_err());
    assert!(hash_pairs(&json!(["first", 7]), 1).is_err());
    let value = fixture_family();
    let mut family = hash_pairs(&value, FAMILY_FIELDS.len()).unwrap();
    assert_eq!(
        family_observation(&family, SID, SID_SHA256, Some(EXPIRES_MS)).unwrap()["never_rotated"]
            .as_bool(),
        Some(true)
    );
    assert!(family_observation(&family, SID, SID_SHA256, Some(EXPIRES_MS + 1)).is_err());
    assert!(family_observation(&family, "other", SID_SHA256, Some(EXPIRES_MS)).is_err());
    for field in ["previous_jti", "last_attempt_id"] {
        family.insert(field, "non-empty");
        assert_eq!(
            family_observation(&family, SID, SID_SHA256, Some(EXPIRES_MS)).unwrap()
                ["never_rotated"]
                .as_bool(),
            Some(false)
        );
        family.insert(field, "");
    }
}

#[test]
fn warm_redis_uses_read_only_watch_and_rejects_its_abort_or_inventory_drift() {
    let result = fixture_capture(json!(["PONG"]), false).unwrap();
    let evidence = format!("ryframe:{{safe-scope}}:{FAMILY_EVIDENCE_PREFIX}{SID_SHA256}");
    assert_eq!(
        result["keys"],
        json!([evidence.as_str(), OWNER, SNAPSHOT, VERSION])
    );
    assert_eq!(result["owner"], OWNER_VALUE);
    assert_eq!(result["sentinel"], "fixture-sentinel");
    let entries = &result["existing"];
    assert_eq!(entries[VERSION]["kind"], "string");
    assert_eq!(entries[VERSION]["expires_at_ms"], Value::Null);
    assert_eq!(entries[SNAPSHOT]["kind"], "hash");
    assert_eq!(entries[SNAPSHOT]["expires_at_ms"], 1_700_000_005_123_i64);
    assert_eq!(
        entries[SNAPSHOT]["sha256"],
        digest::plan_hash(&json!([["3:4", "private-test-payload"]])).unwrap()
    );
    assert_eq!(
        entries[evidence.as_str()]["family"],
        json!({
            "tenant_id":"test-team","user_id":35,"sid_sha256":SID_SHA256,
            "rotated_at":1_700_000_001_i64,"absolute_exp":1_700_000_600_i64,
            "revoked":true,"never_rotated":true
        })
    );
    assert_eq!(entries[evidence.as_str()]["expires_at_ms"], EXPIRES_MS);
    assert_eq!(
        result["keys"],
        json!(entries.as_object().unwrap().keys().collect::<Vec<_>>())
    );
    let serialized = result.to_string();
    for raw in [FAMILY, SID, "private-test-payload", "private-current-jti"] {
        assert!(!serialized.contains(raw));
    }
    assert!(fixture_capture(Value::Null, false).is_err());
    assert!(fixture_capture(json!(["PONG"]), true).is_err());
}

fn fixture_capture(exec: Value, drift: bool) -> Result<Value> {
    let request = json!({
        "target": {"scope_id":"safe-scope"},
        "reset": {"sentinel_key":SENTINEL, "sentinel_value":"fixture-sentinel"}
    });
    let inputs = StorageInputs {
        backend: Path::new("."),
        request: &request,
        environment: &BTreeMap::new(),
        observation_dir: Path::new("."),
    };
    let mut scans = 0;
    let mut transaction = 0;
    snapshot(&inputs, &mut |parts| {
        let response = match parts {
            [
                "SCAN",
                "0",
                "MATCH",
                "ryframe:{safe-scope}:*",
                "COUNT",
                "1000",
            ] => {
                scans += 1;
                if drift && scans == 3 {
                    return Ok(json!(["0", [OWNER, VERSION, FAMILY]]));
                }
                json!(["0", [VERSION, OWNER, FAMILY, SNAPSHOT]])
            }
            ["GET", OWNER] => json!(OWNER_VALUE),
            ["GET", SENTINEL] => json!("fixture-sentinel"),
            ["GET", VERSION] => json!("4"),
            ["WATCH", OWNER, SNAPSHOT, VERSION, FAMILY, SENTINEL] => {
                assert_eq!(scans, 1);
                json!("OK")
            }
            ["TIME"] => json!(["1700000000", "8835"]),
            ["TYPE", OWNER | SENTINEL | VERSION] => json!("string"),
            ["TYPE", SNAPSHOT | FAMILY] => json!("hash"),
            ["PEXPIRETIME", OWNER | SENTINEL | VERSION] => json!(-1),
            ["PEXPIRETIME", SNAPSHOT] => json!(1_700_000_005_123_i64),
            ["PEXPIRETIME", FAMILY] => json!(EXPIRES_MS),
            ["HLEN", SNAPSHOT] => json!(1),
            ["HLEN", FAMILY] => json!(FAMILY_FIELDS.len()),
            ["HGETALL", SNAPSHOT] => json!(["3:4", "private-test-payload"]),
            ["HGETALL", FAMILY] => fixture_family(),
            ["MULTI"] => {
                assert_eq!(scans, 3);
                transaction = 1;
                json!("OK")
            }
            ["PING"] if transaction == 1 => {
                transaction = 2;
                json!("QUEUED")
            }
            ["EXEC"] if transaction == 2 => exec.clone(),
            _ => panic!("unexpected mock command {parts:?}"),
        };
        Ok(response)
    })
}

fn fixture_family() -> Value {
    json!([
        "tenant_id",
        "test-team",
        "sid",
        SID,
        "user_id",
        "35",
        "rotated_at",
        "1700000001",
        "absolute_exp",
        "1700000600",
        "revoked",
        "1",
        "current_jti",
        "private-current-jti",
        "previous_jti",
        "",
        "last_attempt_id",
        ""
    ])
}
