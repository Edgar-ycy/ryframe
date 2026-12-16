use super::*;

fn reviewed() -> (Value, Value) {
    let target = json!({"sha256":markers::PLAN});
    let report = json!({"sha256":markers::REPORT});
    let state = json!({"sha256":markers::STATE});
    let bound = json!({"target_plan":target,"report":report,"state":state,"restart":"fifth"});
    let image = json!({"binding":bound,"generation_sha256":"a".repeat(64),"tasks_sha256":"b".repeat(64),
        "redis":{"owner":"original","sentinel":"existing"},"contents":[{"key":"item"}],"objects":{"uploads":{}},
        "files_sha256":"c".repeat(64),"remote_writes":0,
        "inventory":{"report":report,"target_plan":target,"remote_writes":0,"files_sha256":"d".repeat(64),
        "observations":{"db":1}}});
    let close = json!({"target_plan":target,"runtime_registration":{},"state":state,"report":report,
        "operation":{"current":{"image":image}}});
    let summary = json!({"binding_sha256":hash(&bound).unwrap(),"image_sha256":hash(&image).unwrap(),
        "inventory_sha256":hash(&image["inventory"]).unwrap(),"files_sha256":image["files_sha256"],
        "inventory_files_sha256":image["inventory"]["files_sha256"],
        "redis_sha256":hash(&image["redis"]).unwrap(),"generation_sha256":image["generation_sha256"],
        "redis_state":"registered_markers","marker_write_authorized":false,"databases":4,"buckets":5,
        "present":39,"absent":217,"remote_writes":0,"restore_qualified":false,"measurement_qualified":false});
    (
        close,
        json!({"image":image,"binding":bound,"summary":summary}),
    )
}

#[test]
fn current_fingerprint_cannot_switch_to_historical_generation_or_empty_cache() {
    let (close, current) = reviewed();
    check_current(&close, &current).unwrap();
    for key in [
        "generation_sha256",
        "contents",
        "redis",
        "tasks_sha256",
        "objects",
        "binding",
        "inventory",
    ] {
        let mut changed = close.clone();
        changed["operation"]["current"]["image"][key] = Value::Null;
        assert!(check_current(&changed, &current).is_err());
    }
    for (key, value) in [
        ("redis_state", json!("empty")),
        ("absent", json!(218)),
        ("present", json!(38)),
        ("remote_writes", json!(1)),
        ("marker_write_authorized", json!(true)),
    ] {
        let mut changed = current.clone();
        changed["summary"][key] = value;
        assert!(check_current(&close, &changed).is_err());
    }
}
