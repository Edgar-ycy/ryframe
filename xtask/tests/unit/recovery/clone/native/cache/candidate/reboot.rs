use super::*;

#[test]
fn cache_successor_must_keep_original_configuration_and_have_a_new_authenticated_identity() {
    let previous = json!({
        "process":{"started":"123"},
        "redis":{"port":22001,"pid":8,"started":"123","run_id":"a".repeat(40),
            "executable":"test.exe","configuration":{"sha256":"config"},"tool":{"sha256":"tool"}}
    });
    let mut redis = previous["redis"].clone();
    redis["pid"] = json!(23);
    redis["started"] = json!("250");
    redis["run_id"] = json!("b".repeat(40));
    let current = json!({"process":{"started":"250"},"supervisor":{"started":"230"},
        "redis":redis, "facts":{"run_id":"b".repeat(40)}});
    generation(&previous, &current).unwrap();
    for (field, value) in [
        ("/redis/port", json!(22002)),
        ("/redis/configuration/sha256", json!("other")),
        ("/redis/tool/sha256", json!("other")),
        ("/redis/run_id", json!("a".repeat(40))),
        ("/redis/run_id", json!("malformed")),
        ("/facts/run_id", json!("a".repeat(40))),
        ("/supervisor/started", json!("123")),
        ("/process/started", json!("230")),
        ("/redis/executable", json!("other.exe")),
    ] {
        let mut drifted = current.clone();
        *drifted.pointer_mut(field).unwrap() = value;
        assert!(generation(&previous, &drifted).is_err(), "{field}");
    }
    let mut reused = current;
    reused["facts"]["run_id"] = previous["redis"]["run_id"].clone();
    reused["redis"]["run_id"] = previous["redis"]["run_id"].clone();
    assert!(generation(&previous, &reused).is_err());
}
