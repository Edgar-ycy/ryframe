use super::*;
use std::{collections::VecDeque, time::Duration};

fn binding(name: &str, sha: &str) -> Value {
    json!({"path":format!("D:/synthetic/h-authority/{name}.json"),"bytes":123,"sha256":sha})
}

fn attempt(number: u64, stage: &str, mode: &str, result: &Value) -> Value {
    json!({"number":number,"stage":stage,"mode":mode,"status":"passed",
        "error_type":null,"result":result})
}

fn records() -> Records {
    let redis = binding("redis-28", REDIS_SHA);
    let handoff = binding("handoff-29", HANDOFF_SHA);
    let start = binding("start-97", START_SHA);
    let rustfs = binding("rustfs-98", RUSTFS_SHA);
    let mut service: Vec<_> = (1..=29)
        .map(|number| attempt(number, "fixture-services", "original", &Value::Null))
        .collect();
    let mut copy: Vec<_> = (1..=98)
        .map(|number| attempt(number, "seed-runtime", "original", &Value::Null))
        .collect();
    service[27] = attempt(28, "fixture-services", "restart-redis", &redis);
    service[28] = attempt(29, "fixture-services", "handoff-rustfs", &handoff);
    copy[96] = attempt(97, "seed-runtime", "source-generation-start", &start);
    copy[97] = attempt(98, "storage-target", "restart", &rustfs);
    Records {
        service: json!({"attempts":service}),
        copy: json!({"attempts":copy}),
        prefix_count: 97,
        start,
        redis,
        handoff,
        rustfs,
    }
}

fn storage_records() -> (Value, Value, Value, Value) {
    let handoff = binding("handoff-29", HANDOFF_SHA);
    let request = json!({"data_directory":"D:/synthetic/h-authority/data",
        "api_url":"http://127.0.0.1:24360","console_url":"http://127.0.0.1:24361"});
    let original = json!({"data_directory":"D:/synthetic/h-authority/data"});
    let result = json!({"status":"storage_restarted","attempt":98,"side":"target",
        "ready":binding("rustfs-ready", &"a".repeat(64)),
        "reconciliation_required":true,"resources_deleted":false,"restore_qualified":false,
        "database_calls":0,"object_api_calls":0,"fixture_handoff":handoff,
        "data_directory":request["data_directory"],"api_url":request["api_url"],
        "console_url":request["console_url"],"storage":{"identity":{
            "pid":27756,"started":"134405000000000000",
            "executable":"D:/synthetic/h-authority/rustfs.exe"}}});
    (result, request, original, handoff)
}

fn boot_proof(date: &str) -> Value {
    let time = time::OffsetDateTime::parse(
        &format!("{date}Z"),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let boot = u64::try_from(time.unix_timestamp() + 11_644_473_600).unwrap() * 10_000_000;
    let uptime = 3600 * 10_000_000_u64;
    json!({"format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
        "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
        "boot_ticks":boot,"boot_time":format!("{date}+00:00")})
}

fn authority() -> Authority {
    let (storage, request, _, _) = storage_records();
    Authority {
        evidence: json!({"fixture":"read-only authority"}),
        boot: boot_proof("2026-12-01T00:00:00"),
        redis_members: [
            json!({"pid":24501,"started":"134403000000000000",
                "executable":"D:/synthetic/h-authority/redis-supervisor.exe"}),
            json!({"pid":24502,"started":"134403000000000001",
                "executable":"D:/synthetic/h-authority/redis-server.exe"}),
        ],
        storage_identity: storage["storage"]["identity"].clone(),
        storage_request: request,
        interrupted_successor: false,
    }
}

type Step = (&'static str, Value, Result<Value>);

struct Fake {
    steps: VecDeque<Step>,
    calls: Vec<(String, Value)>,
}

impl Fake {
    fn admission(authority: &Authority) -> Self {
        Self {
            steps: VecDeque::from([
                ("host-boot-proof", json!({}), Ok(authority.boot.clone())),
                ("identity", json!({"pid":24501}), Ok(Value::Null)),
                ("identity", json!({"pid":24502}), Ok(Value::Null)),
                ("redis-port-closed", json!({"port":24370}), Ok(json!(true))),
                ("host-boot-proof", json!({}), Ok(authority.boot.clone())),
            ]),
            calls: Vec::new(),
        }
    }
}

impl Runtime for Fake {
    fn call(&mut self, operation: &str, arguments: Value) -> Result<Value> {
        self.calls.push((operation.to_owned(), arguments.clone()));
        let (expected, params, response) = self.steps.pop_front().ok_or("纯测试出现未登记原语")?;
        assert_eq!(operation, expected);
        assert_eq!(arguments, params);
        response
    }

    fn now(&self) -> Duration {
        panic!("只读权威测试不应采集运行时钟")
    }

    fn pause(&mut self, _: Duration) {
        panic!("只读权威测试不应等待")
    }
}

#[test]
fn handoff_authority_binds_exact_service_and_copy_records_and_historical_prefix() {
    let valid = records();
    assert!(check_history(&valid).is_ok());
    for (ledger, index, field, value) in [
        ("service", 27, "number", json!(27)),
        ("service", 27, "mode", json!("restart")),
        ("service", 28, "stage", json!("storage-target")),
        ("service", 28, "mode", json!("close")),
        ("copy", 96, "number", json!(96)),
        ("copy", 96, "mode", json!("source-generation-stop")),
        ("copy", 97, "stage", json!("cache-target")),
        ("copy", 97, "mode", json!("initialize")),
        ("copy", 97, "status", json!("failed")),
        ("service", 28, "error_type", json!("RustError")),
    ] {
        let mut candidate = records();
        let selected = if ledger == "service" {
            &mut candidate.service
        } else {
            &mut candidate.copy
        };
        selected["attempts"][index][field] = value;
        assert!(
            check_history(&candidate).is_err(),
            "{ledger}.{index}.{field}"
        );
    }
    for (ledger, index) in [("service", 27), ("service", 28), ("copy", 96), ("copy", 97)] {
        let mut candidate = records();
        let selected = if ledger == "service" {
            &mut candidate.service
        } else {
            &mut candidate.copy
        };
        selected["attempts"][index]["result"]["sha256"] = json!("0".repeat(64));
        assert!(
            check_history(&candidate).is_err(),
            "{ledger}.{index}.result"
        );
    }
    for count in [96, 98] {
        let mut candidate = records();
        candidate.prefix_count = count;
        assert!(check_history(&candidate).is_err());
    }
    for ledger in ["service", "copy"] {
        let mut candidate = records();
        let selected = if ledger == "service" {
            &mut candidate.service
        } else {
            &mut candidate.copy
        };
        selected["attempts"].as_array_mut().unwrap().pop();
        assert!(check_history(&candidate).is_err(), "short {ledger}");
    }
    let mut candidate = records();
    candidate.copy["attempts"]
        .as_array_mut()
        .unwrap()
        .push(attempt(99, "seed-runtime", "original", &Value::Null));
    assert!(check_history(&candidate).is_ok());
    candidate.copy["attempts"][98]["stage"] = json!("storage-target");
    assert!(check_history(&candidate).is_err());
}

#[test]
fn handoff_authority_preserves_r98_identity_ports_data_and_unqualified_storage_result() {
    let (result, request, original, handoff) = storage_records();
    assert!(check_storage_record(&result, &request, &original, &handoff).is_ok());
    for (field, value) in [
        ("status", json!("storage_initialized")),
        ("attempt", json!(99)),
        ("side", json!("source")),
        ("ready", json!(true)),
        ("reconciliation_required", json!(false)),
        ("resources_deleted", json!(true)),
        ("restore_qualified", json!(true)),
        ("database_calls", json!(1)),
        ("object_api_calls", json!(1)),
        ("api_url", json!("http://127.0.0.1:24362")),
        ("console_url", json!("http://127.0.0.1:24363")),
        ("data_directory", json!("D:/synthetic/other-data")),
        ("fixture_handoff", binding("other-handoff", &"0".repeat(64))),
        (
            "storage",
            json!({"identity":{"pid":27757,"started":"134405000000000000",
            "executable":"D:/synthetic/h-authority/rustfs.exe"}}),
        ),
    ] {
        let mut candidate = result.clone();
        candidate[field] = value;
        assert!(
            check_storage_record(&candidate, &request, &original, &handoff).is_err(),
            "{field}"
        );
    }
    for field in ["api_url", "console_url", "data_directory"] {
        let mut changed = request.clone();
        changed[field] = json!("different");
        assert!(
            check_storage_record(&result, &changed, &original, &handoff).is_err(),
            "request.{field}"
        );
    }
    let mut changed = original;
    changed["data_directory"] = json!("D:/synthetic/other-data");
    assert!(check_storage_record(&result, &request, &changed, &handoff).is_err());
}

#[test]
fn handoff_authority_requires_original_windows_redis_and_two_preboot_members() {
    let authority = authority();
    let runtime = json!({"format_version":3,"redis":{"platform":"windows","port":24370,
        "pid":24502,"started":"134403000000000001",
        "executable":"D:/synthetic/h-authority/redis-server.exe"}});
    assert!(check_redis_record(&runtime, &authority.redis_members, &authority.boot).is_ok());
    for (field, value) in [
        ("platform", json!("linux")),
        ("port", json!(24371)),
        ("pid", json!(24503)),
    ] {
        let mut changed = runtime.clone();
        changed["redis"][field] = value;
        assert!(check_redis_record(&changed, &authority.redis_members, &authority.boot).is_err());
    }
    let mut changed = runtime.clone();
    changed["format_version"] = json!(2);
    assert!(check_redis_record(&changed, &authority.redis_members, &authority.boot).is_err());
    for (field, value) in [
        ("pid", authority.redis_members[0]["pid"].clone()),
        (
            "started",
            json!(boot_ticks(&authority.boot).unwrap().to_string()),
        ),
        ("started", json!("unknown")),
        ("executable", json!("relative.exe")),
    ] {
        let mut members = authority.redis_members.clone();
        members[1][field] = value;
        assert!(
            check_redis_record(&runtime, &members, &authority.boot).is_err(),
            "{field}"
        );
    }
}

#[test]
fn handoff_authority_live_admission_is_readonly_and_rejects_unknown_or_foreign_resources() {
    let authority = authority();
    let mut valid = Fake::admission(&authority);
    let observed = live_admission(&mut valid, &authority).unwrap();
    assert_eq!(observed["boot_before"], authority.boot);
    assert_eq!(observed["boot_after"], authority.boot);
    assert_eq!(observed["current_members"], json!([null, null]));
    assert!(valid.steps.is_empty());
    assert_eq!(valid.calls.len(), 5);
    for (index, calls, response) in [
        (0, 1, Err("synthetic host proof failure".into())),
        (1, 2, Err("synthetic identity query failure".into())),
        (1, 3, Ok(authority.redis_members[0].clone())),
        (
            2,
            3,
            Ok(json!({"pid":24502,"started":"134406000000000000",
            "executable":"D:/synthetic/reused.exe"})),
        ),
        (3, 4, Ok(json!(false))),
        (3, 4, Err("synthetic port query failure".into())),
        (0, 1, Ok(boot_proof("2026-12-02T00:00:00"))),
        (4, 5, Ok(boot_proof("2026-12-02T00:00:00"))),
    ] {
        let mut candidate = Fake::admission(&authority);
        candidate.steps[index].2 = response;
        assert!(
            live_admission(&mut candidate, &authority).is_err(),
            "step {index}"
        );
        assert_eq!(candidate.calls.len(), calls);
    }
    let ticks = boot_ticks(&authority.boot).unwrap() + 1;
    let foreign = json!({"pid":24502,"started":ticks.to_string(),
        "executable":"D:/synthetic/os/service-host.exe"});
    let mut reused = Fake::admission(&authority);
    reused.steps[2].2 = Ok(foreign.clone());
    let observed = live_admission(&mut reused, &authority).unwrap();
    assert_eq!(observed["current_members"], json!([null, foreign]));
    assert!(reused.steps.is_empty());
    for candidate in [
        json!({"pid":24501,"started":ticks.to_string(),"executable":"D:/synthetic/os/service-host.exe"}),
        json!({"pid":24502,"started":ticks.to_string(),"executable":"D:/synthetic/os/Redis-Server.exe"}),
        json!({"pid":24502,"started":ticks.to_string(),"executable":"D:/synthetic/os/redis-supervisor.exe"}),
        json!({"pid":24502,"started":u64::MAX.to_string(),"executable":"D:/synthetic/os/service-host.exe"}),
    ] {
        let mut invalid = Fake::admission(&authority);
        invalid.steps[2].2 = Ok(candidate);
        assert!(live_admission(&mut invalid, &authority).is_err());
    }
    let mut invalid = Fake::admission(&authority);
    let mut proof = authority.boot.clone();
    proof["source"] = json!("untrusted");
    invalid.steps[0].2 = Ok(proof);
    assert!(live_admission(&mut invalid, &authority).is_err());
    assert_eq!(invalid.calls.len(), 1);
}

#[test]
fn handoff_authority_after_start_checks_only_the_original_running_storage() {
    let authority = authority();
    let arguments =
        json!({"identity":authority.storage_identity,"request":authority.storage_request});
    for response in [
        Ok(json!(true)),
        Ok(json!(false)),
        Err("synthetic storage query failure".into()),
    ] {
        let expected = response.as_ref().is_ok_and(|value| *value == true);
        let mut runtime = Fake {
            steps: VecDeque::from([("storage-running", arguments.clone(), response)]),
            calls: Vec::new(),
        };
        assert_eq!(
            check_running_storage(&mut runtime, &authority).is_ok(),
            expected
        );
        assert!(runtime.steps.is_empty());
        assert_eq!(
            runtime.calls,
            vec![("storage-running".to_owned(), arguments.clone())]
        );
    }
}
