use super::*;

const OWNER: &str = "ryframe:{fixture-seed-probe}:.ryframe-owner";
const SENTINEL: &str = "ryframe:devex-fresh:fixture-seed-probe:sentinel";
const OWNER_VALUE: &str = "ryframe-owner:v1:fixture-seed-probe:redis";
const SENTINEL_VALUE: &str = "devex-fresh:probe";
const PATTERN: &str = "ryframe:{fixture-seed-probe}:*";
const BUSINESS: &str = "ryframe:{fixture-seed-probe}:business";

fn markers() -> Value {
    json!({
        "ownership_key":OWNER,
        "ownership_value":OWNER_VALUE,
        "sentinel_key":SENTINEL,
        "sentinel_value":SENTINEL_VALUE
    })
}

fn runtime() -> Value {
    json!({"process":{"pid":1234},"redis":{"run_id":"fixed-probe-run"}})
}

fn inputs<'a>(request: &'a Value, environment: &'a BTreeMap<String, String>) -> StorageInputs<'a> {
    StorageInputs {
        backend: Path::new("."),
        request,
        environment,
        observation_dir: Path::new("."),
    }
}

fn marker_reads(keys: &[&str], owner: Value, sentinel: Value, parts: &[&str]) -> Result<Value> {
    match parts {
        ["SCAN", "0", "MATCH", PATTERN, "COUNT", "1000"] => Ok(json!(["0", keys])),
        ["GET", OWNER] => Ok(owner),
        ["GET", SENTINEL] => Ok(sentinel),
        _ => panic!("观察只使用原 namespace 和两个标记"),
    }
}

fn empty(parts: &[&str]) -> Result<Value> {
    marker_reads(&[], Value::Null, Value::Null, parts)
}

#[test]
fn retained_markers_recognizes_empty_and_preserves_exact_owned_business() -> Result<()> {
    let markers = markers();
    let request = marker_request(&markers)?;
    let environment = BTreeMap::new();
    let inputs = inputs(&request, &environment);
    let runtime = runtime();
    assert_eq!(request["target"]["scope_id"], "fixture-seed-probe");
    let before = read_or_restore(&inputs, &runtime, &markers, None, &mut empty)?;
    assert_eq!(
        before,
        json!({"process":runtime["process"],"run_id":"fixed-probe-run",
            "markers_sha256":digest::plan_hash(&markers)?,"classification":"empty",
            "image":{"keys":[],"owner":null,"sentinel":null}})
    );
    let mut preserved = |parts: &[&str]| {
        marker_reads(
            &[BUSINESS, OWNER],
            json!(OWNER_VALUE),
            json!(SENTINEL_VALUE),
            parts,
        )
    };
    let observed = read_or_restore(&inputs, &runtime, &markers, None, &mut preserved)?;
    assert_eq!(observed["classification"], "preserved");
    assert_eq!(
        observed["image"],
        json!({"keys":[OWNER,BUSINESS],"owner":OWNER_VALUE,"sentinel":SENTINEL_VALUE})
    );
    assert!(read_or_restore(&inputs, &runtime, &markers, Some(&before), &mut preserved).is_err());
    Ok(())
}

#[test]
fn retained_markers_rejects_mixed_images_cross_scope_and_loops() -> Result<()> {
    let markers = markers();
    for (key, wrong) in [
        ("ownership_key", "ryframe:{fixture-*}:.ryframe-owner"),
        ("ownership_value", "ryframe-owner:v1:other:redis"),
        ("sentinel_key", "ryframe:devex-fresh:other:sentinel"),
        ("sentinel_value", "devex-fresh:"),
    ] {
        let mut drifted = markers.clone();
        drifted[key] = json!(wrong);
        assert!(marker_request(&drifted).is_err());
    }
    let request = marker_request(&markers)?;
    let environment = BTreeMap::new();
    let inputs = inputs(&request, &environment);
    for (keys, owner, sentinel) in [
        (&[BUSINESS][..], Value::Null, Value::Null),
        (&[OWNER][..], json!(OWNER_VALUE), Value::Null),
        (&[OWNER][..], json!("other-owner"), json!(SENTINEL_VALUE)),
        (&[BUSINESS][..], json!(OWNER_VALUE), json!(SENTINEL_VALUE)),
    ] {
        let mut rejected =
            |parts: &[&str]| marker_reads(keys, owner.clone(), sentinel.clone(), parts);
        assert!(read_or_restore(&inputs, &runtime(), &markers, None, &mut rejected).is_err());
    }
    let mut scans = 0;
    let mut looped = |parts: &[&str]| {
        assert_eq!(
            parts,
            [
                "SCAN",
                if scans == 0 { "0" } else { "7" },
                "MATCH",
                PATTERN,
                "COUNT",
                "1000"
            ]
        );
        scans += 1;
        Ok(json!(["7", []]))
    };
    assert!(read_or_restore(&inputs, &runtime(), &markers, None, &mut looped).is_err());
    assert_eq!(scans, 2);
    Ok(())
}

#[test]
fn retained_markers_dispatches_one_atomic_rebind_and_requires_exact_after_image() -> Result<()> {
    let markers = markers();
    let request = marker_request(&markers)?;
    let environment = BTreeMap::new();
    let inputs = inputs(&request, &environment);
    let runtime = runtime();
    let before = read_or_restore(&inputs, &runtime, &markers, None, &mut empty)?;
    for (extra_key, success) in [(false, true), (true, false)] {
        let mut writes = 0;
        let mut fixture = |parts: &[&str]| {
            if parts[0] == "EVAL" {
                assert_eq!(
                    parts[2..],
                    ["2", OWNER, SENTINEL, PATTERN, OWNER_VALUE, SENTINEL_VALUE]
                );
                writes += 1;
                return Ok(json!(2));
            }
            if writes == 0 {
                return empty(parts);
            }
            let keys = if extra_key {
                &[OWNER, BUSINESS][..]
            } else {
                &[OWNER][..]
            };
            marker_reads(keys, json!(OWNER_VALUE), json!(SENTINEL_VALUE), parts)
        };
        let result = read_or_restore(&inputs, &runtime, &markers, Some(&before), &mut fixture);
        assert_eq!(writes, 1);
        if success {
            let after = result?;
            assert_eq!(after["atomic_result"], 2);
            assert_eq!(after["after"]["classification"], "preserved");
            assert_eq!(after["after"]["image"]["keys"], json!([OWNER]));
        } else {
            assert!(result.is_err());
        }
    }
    Ok(())
}

#[test]
fn retained_markers_does_not_replay_after_lost_or_uncertain_atomic_reply() -> Result<()> {
    let markers = markers();
    let request = marker_request(&markers)?;
    let environment = BTreeMap::new();
    let inputs = inputs(&request, &environment);
    let runtime = runtime();
    let before = read_or_restore(&inputs, &runtime, &markers, None, &mut empty)?;
    let mut other_generation = before.clone();
    other_generation["run_id"] = json!("wrong-generation");
    assert!(
        read_or_restore(
            &inputs,
            &runtime,
            &markers,
            Some(&other_generation),
            &mut empty
        )
        .is_err()
    );
    for result in [Err("synthetic reply lost".into()), Ok(json!("2"))] {
        let mut response = Some(result);
        let mut fixture = |parts: &[&str]| {
            if parts[0] == "EVAL" {
                return response.take().expect("仅一次原子发送");
            }
            assert!(response.is_some(), "失响后只允许后续独立观察");
            empty(parts)
        };
        assert!(read_or_restore(&inputs, &runtime, &markers, Some(&before), &mut fixture).is_err());
        assert!(response.is_none());
    }
    Ok(())
}
