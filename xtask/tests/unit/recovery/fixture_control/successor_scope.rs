use super::*;
use crate::recovery::fixture_control::environment::protocol::tests as fixtures;

const PORTS: [u16; 3] = [34510, 34511, 34512];
fn root(name: &str) -> PathBuf {
    Path::new(if cfg!(windows) {
        "D:/fixture"
    } else {
        "/fixture"
    })
    .join(".local-tests/reference-fixture")
    .join(name)
}

fn review(measurement: bool) -> Value {
    let future = root(if measurement { "p16" } else { "r4" });
    let execution = future.ancestors().nth(3).unwrap();
    let mut value = fixtures::review(execution);
    let offset = if measurement { 100 } else { 0 };
    value["future_root"] = json!(future);
    value["format_version"] = json!(1);
    value["kind"] = json!(if measurement {
        Kind::MEASUREMENT
    } else {
        Kind::CANDIDATE
    });
    value["tools"] = json!({"redis_server":{"platform":"windows","path":"D:/tools/redis-server.exe","sha256":"b".repeat(64),
        "version":"Redis server v=7.4.11 sha=00000000:0 malloc=libc bits=64 build=5bd2587910691cb8",
        "dlls":{"msys-2.0.dll":"a".repeat(64)}}});
    for tool in ["mysql", "mysqldump", "rustfs"] {
        value["tools"][tool] = json!({"path":tool,"sha256":"c".repeat(64)});
    }
    let options = FixtureReviewOptions {
        template: PathBuf::new(),
        execution_source: PathBuf::new(),
        output: PathBuf::new(),
        future_root: future.clone(),
        id: if measurement {
            "p16".into()
        } else {
            "old".into()
        },
        api_port: 18100 + offset,
        worker_port: 19100 + offset,
        frontend_port: 4100 + offset,
        rustfs_api_port: 29200 + offset,
        rustfs_console_port: 29201 + offset,
        redis_port: 16390 + offset,
    };
    value["services"] = json!({"rustfs":{"api":format!("http://127.0.0.1:{}",options.rustfs_api_port),
        "console":format!("http://127.0.0.1:{}",options.rustfs_console_port),"data_dir":future.join("rustfs")},
        "redis":{"directory":future.join("redis"),"endpoint":format!("127.0.0.1:{}",options.redis_port)}});
    let mut scopes = Map::new();
    for (index, side) in Kind::read(&value).unwrap().sides().iter().enumerate() {
        let mut selected = scope(
            &value,
            side,
            execution,
            &options,
            u16::try_from(index).unwrap(),
        )
        .unwrap();
        for db in selected["databases"].as_array_mut().unwrap() {
            db["expected_server_uuid"] = json!(if measurement {
                "d3c85885-0512-47eb-83c9-f2e5ba02bb76"
            } else {
                "a17865e0-d5bb-4fdb-9242-b84585e72871"
            });
            db["port"] = json!(54520 + offset);
        }
        scopes.insert((*side).to_owned(), selected);
    }
    value["scopes"] = Value::Object(scopes);
    validate_review(&value).unwrap();
    value
}

#[test]
fn projects_only_independent_candidate_and_keeps_both_sources() {
    let original = review(false);
    let measured = review(true);
    let before = (original.to_string(), measured.to_string());
    let result = project(&original, &measured, "new", &root("next"), PORTS).unwrap();
    assert_eq!(before, (original.to_string(), measured.to_string()));
    assert!(Kind::read(&result).is_err());
    assert_eq!(result.as_object().unwrap().len(), 4);
    let side = &result["candidate"];
    assert_eq!(
        std::path::Path::new(side["runtime_dir"].as_str().unwrap()),
        root("next").join("runtime-candidate")
    );
    assert_eq!(
        std::path::Path::new(side["identity_ledger"].as_str().unwrap()),
        root("next").join("identities-candidate")
    );
    assert_eq!(side["api_url"], "http://127.0.0.1:34510");
    assert_eq!(side["worker_ready_url"], "http://127.0.0.1:34511/readyz");
    assert_eq!(side["frontend_url"], "http://127.0.0.1:34512");
    assert_eq!(side["objects"], original["scopes"]["candidate"]["objects"]);
    assert_eq!(
        side["redis"]["namespace"],
        "ryframe:{fixture-candidate-new}:"
    );
    assert_eq!(
        side["redis"]["ownership_key"],
        "ryframe:{fixture-candidate-new}:.ryframe-owner"
    );
    assert_eq!(
        side["redis"]["ownership_value"],
        "ryframe-owner:v1:fixture-candidate-new:redis"
    );
    assert_eq!(
        result["sentinel_key"],
        "ryframe:devex-fresh:fixture-candidate-new:sentinel"
    );
    assert_eq!(result["object_prefixes"].as_object().unwrap().len(), 5);
    for &bucket in BUCKETS {
        assert_eq!(result["object_prefixes"][bucket], "fixture-candidate-new/");
    }
    let dbs = databases(side).unwrap();
    assert_eq!(dbs.len(), 4);
    for db in dbs {
        let key = db["key"].as_str().unwrap().replace('-', "_");
        assert_eq!(db["database"], format!("ryframe_fx_new_candidate_{key}"));
    }
}

#[test]
fn rejects_windows_aliases_nested_paths_and_reserved_ports() {
    let original = review(false);
    let measured = review(true);
    for name in [
        "R4",
        "P16",
        "r4.",
        "r4 ",
        "P16~1",
        "CON.txt",
        "NUL",
        "com1",
        "next:stream",
        "sub/../next",
        "nested/child",
        "./next",
    ] {
        assert!(
            project(&original, &measured, "new", &root(name), PORTS).is_err(),
            "{name}"
        );
    }
    for port in [
        0, 1023, 65534, 34511, 18100, 18101, 18200, 54520, 54620, 29200, 29301, 16390, 16490,
    ] {
        assert!(
            project(
                &original,
                &measured,
                "new",
                &root("next"),
                [port, PORTS[1], PORTS[2]]
            )
            .is_err(),
            "{port}"
        );
    }
}

#[test]
fn checks_server_and_database_identity_not_the_name_alone() {
    let original = review(false);
    let mut measured = review(true);
    measured["scopes"]["candidate"]["databases"][0]["database"] =
        json!("RYFRAME_FX_NEW_CANDIDATE_SHARED");
    assert!(project(&original, &measured, "new", &root("next"), PORTS).is_ok());
    for database in measured["scopes"]["candidate"]["databases"]
        .as_array_mut()
        .unwrap()
    {
        database["expected_server_uuid"] = json!("A17865E0D5BB4FDB9242B84585E72871");
    }
    assert!(project(&original, &measured, "new", &root("next"), PORTS).is_err());
    let mut drift = original;
    drift["scopes"]["candidate"]["databases"][0]["connection_file"] = json!(root("other"));
    assert!(project(&drift, &review(true), "new", &root("next"), PORTS).is_err());
}

#[test]
fn separates_redis_address_identity_from_global_scope_and_checks_reference() {
    let mut original = review(false);
    let measured = review(true);
    let redis = &original["scopes"]["candidate"]["redis"];
    let mut other = redis.clone();
    assert!(redis_overlap(redis, &other));
    other["url"] = measured["scopes"]["candidate"]["redis"]["url"].clone();
    assert!(!redis_overlap(redis, &other));
    assert!(!redis_overlap(redis, &original["scopes"]["seed"]["redis"]));
    for id in [
        "old",
        "p16",
        "bad-",
        "BAD",
        "a",
        "abc/def",
        "abcdefghijklmnopqrstuvwxyz012345",
    ] {
        assert!(
            project(&original, &measured, id, &root("next"), PORTS).is_err(),
            "{id}"
        );
    }
    original["reference"]["source"]["scope_id"] = json!("fixture-candidate-new");
    assert!(project(&original, &measured, "new", &root("next"), PORTS).is_err());
    original["services"]["redis"]["endpoint"] = json!("127.0.0.1:16440");
    assert!(project(&original, &measured, "fresh", &root("next"), PORTS).is_err());
}

use crate::recovery::clone::native::{
    digest,
    target_verify::input::request_review::candidate::{SuccessorInputs, validate_successor},
};

fn descriptor(name: &str) -> Value {
    json!({"path":root(name),"bytes":17,"sha256":"d".repeat(64)})
}

fn successor_model(inputs: &SuccessorInputs<'_>) -> Value {
    let target = root("next");
    let resource = project(inputs.original, inputs.measurement, "new", &target, PORTS).unwrap();
    let mut draft = inputs.original.clone();
    draft.as_object_mut().unwrap().remove("preflight");
    draft["format_version"] = json!(2);
    draft["ready_for_execution"] = json!(false);
    draft["successor"] = json!({
        "id":"new","candidate_root":target,"ports":PORTS,
        "previous_candidate_sha256":digest::plan_hash(&inputs.original["scopes"]["candidate"]).unwrap(),
        "original_review":inputs.original_review,"measurement_review":inputs.measurement_review,
        "failed_output":inputs.failed_output
    });
    draft["scopes"]["candidate"] = resource["candidate"].clone();
    draft
}

#[test]
fn successor_only_exposes_candidate_projection_and_never_becomes_an_initial_review() {
    let mut original = review(false);
    original["preflight"] = json!({"status":"verified"});
    let inputs = SuccessorInputs {
        original: &original,
        measurement: &review(true),
        original_review: &descriptor("original.json"),
        measurement_review: &descriptor("measurement.json"),
        failed_output: &descriptor("failed.json"),
    };
    let draft = successor_model(&inputs);
    let projection = validate_successor(&draft, "candidate", &inputs).unwrap();
    assert_eq!(
        projection,
        project(&original, inputs.measurement, "new", &root("next"), PORTS).unwrap()
    );
    assert!(draft.get("preflight").is_none());
    assert_eq!(original["preflight"]["status"], "verified");
    for side in ["seed", "base", ""] {
        assert!(validate_successor(&draft, side, &inputs).is_err());
    }
    assert!(Kind::read(&draft).is_err());
    assert!(validate_review(&draft).is_err());
    let mut mixed = original.clone();
    mixed["successor"] = draft["successor"].clone();
    assert!(Kind::read(&mixed).is_err());
    assert!(validate_review(&mixed).is_err());
    let mut forged = draft;
    forged["ready_for_execution"] = json!(true);
    forged["format_version"] = json!(1);
    forged.as_object_mut().unwrap().remove("successor");
    assert!(validate_review(&forged).is_err());
}

#[test]
fn successor_rejects_mixed_authority_or_unreproducible_resources() {
    let inputs = SuccessorInputs {
        original: &review(false),
        measurement: &review(true),
        original_review: &descriptor("original.json"),
        measurement_review: &descriptor("measurement.json"),
        failed_output: &descriptor("failed.json"),
    };
    let draft = successor_model(&inputs);
    for (pointer, replacement) in [
        ("/format_version", json!(1)),
        ("/ready_for_execution", json!(true)),
        ("/successor/id", json!("different")),
        ("/successor/ports/1", json!(33440)),
        ("/successor/candidate_root", json!(root("different"))),
        (
            "/successor/previous_candidate_sha256",
            json!("e".repeat(64)),
        ),
        ("/successor/original_review/bytes", json!(18)),
        (
            "/successor/measurement_review/sha256",
            json!("e".repeat(64)),
        ),
        (
            "/successor/failed_output/path",
            json!(root("unrelated.json")),
        ),
        ("/future_root", json!(root("different"))),
        ("/scopes/seed/identity_ledger", json!(root("unrelated"))),
        ("/services/rustfs/api", json!("http://127.0.0.1:26660")),
        ("/scopes/candidate/redis/namespace", json!("wrong")),
        ("/scopes/candidate/databases/0/database", json!("other")),
    ] {
        let mut wrong = draft.clone();
        *wrong.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            validate_successor(&wrong, "candidate", &inputs).is_err(),
            "{pointer}"
        );
    }
    let mut extra = draft.clone();
    extra["preflight"] = json!({"status":"verified"});
    assert!(validate_successor(&extra, "candidate", &inputs).is_err());
    let mut extra = draft;
    extra["successor"]["seed"] = json!({});
    assert!(validate_successor(&extra, "candidate", &inputs).is_err());
}

#[test]
fn output_cannot_alias_failed_work_old_or_new_roots() {
    let original = review(false);
    let measurement = review(true);
    let old_work = root("failed");
    let check =
        |out: &Path, new: &Path| disjoint_output(out, &old_work, &original, &measurement, new);
    let output = root("review.json");
    let next = root("next");
    assert!(check(&output, &next).is_ok());
    for reserved in ["FAILED", "R4", "p16", "NEXT", "next.", "FAILED~1"] {
        assert!(
            check(&root(reserved).join("review.json"), &next).is_err(),
            "{reserved}"
        );
    }
    assert!(check(&next, &next).is_err());
    assert!(check(&output, &root("failed")).is_err());
    assert!(check(old_work.parent().unwrap(), &next).is_err());
}
