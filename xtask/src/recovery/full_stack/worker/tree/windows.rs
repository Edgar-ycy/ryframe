use super::*;

#[test]
fn windows_stopped_proof_only_accepts_strictly_newer_pid_for_listed_members() {
    let actual = process::current().unwrap();
    let started = actual["started"].as_str().unwrap().parse::<u64>().unwrap();
    let mut old = actual.clone();
    old["started"] = json!((started - 1).to_string());
    old["executable"] = json!(r"D:\fixture\old.exe");
    let supervisor = json!({"pid":2147482000,"started":"1","executable":old["executable"]});
    let monitor = json!({"pid":2147482004,"started":"1","executable":old["executable"]});
    let tree = json!({"role":"worker","scope_id":"test","operation_id":"a".repeat(32),
        "runtime_directory":"fixed","supervisor":supervisor,"monitor":monitor});
    let proof = json!({"format_version":1,"operation_id":tree["operation_id"],"directory":"fixed",
        "role":"worker","scope_id":"test","supervisor":supervisor,"monitor":monitor,
        "status":"stopped","members":[supervisor,old],"error_type":null});
    validate_proof(&tree, &proof).unwrap();
    assert!(proof_member_alive(&tree, &old, false).is_err());
    assert!(process::alive(&old).is_err());
    for value in [
        json!(started.to_string()),
        json!((started + 1).to_string()),
        json!("0"),
        json!("18446744073709551616"),
        Value::Null,
    ] {
        let mut invalid = proof.clone();
        invalid["members"][1]["started"] = value;
        assert!(validate_proof(&tree, &invalid).is_err());
    }
    let mut live = proof.clone();
    live["members"][1] = actual;
    assert!(validate_proof(&tree, &live).is_err());
    let mut failed = proof;
    failed["status"] = json!("failed");
    assert!(validate_proof(&tree, &failed).is_err());
}

#[test]
fn sealed_monitor_requires_original_proof_and_a_strictly_later_identity() {
    use crate::recovery::clone::native::resources::common;
    let dir = tempfile::tempdir().unwrap();
    let live = process::current().unwrap();
    let started = live["started"].as_str().unwrap().parse::<u64>().unwrap();
    let mut monitor = live.clone();
    monitor["started"] = json!((started - 1).to_string());
    let supervisor = json!({"pid":2147482000,"started":"1","executable":live["executable"]});
    let id = "b".repeat(32);
    let mut tree = json!({"role":"worker","scope_id":"sealed","operation_id":id,
        "runtime_directory":dir.path(),"supervisor":supervisor,"process":supervisor,"monitor":monitor});
    let mut proof = json!({"format_version":1,"operation_id":id,"directory":dir.path(),
        "role":"worker","scope_id":"sealed","supervisor":supervisor,"monitor":monitor,
        "status":"stopped","members":[supervisor],"error_type":null});
    let file = path(dir.path(), Role::Worker, &id, "stopped");
    let write = |value: &Value| {
        std::fs::write(&file, serde_json::to_vec(value).unwrap()).unwrap();
        common::binding(&file).unwrap()
    };
    let original = write(&proof);
    assert!(closure(&tree, Duration::ZERO, false).is_err());
    sealed_closure(&tree, &original).unwrap();
    let mut other = original.clone();
    other["path"] = json!(dir.path().join("other.json"));
    assert!(sealed_closure(&tree, &other).is_err());
    proof["scope_id"] = json!("foreign");
    let changed = write(&proof);
    assert!(sealed_closure(&tree, &original).is_err());
    assert!(sealed_closure(&tree, &changed).is_err());
    proof["scope_id"] = json!("sealed");
    tree["monitor"] = live.clone();
    proof["monitor"] = live;
    assert!(sealed_closure(&tree, &write(&proof)).is_err());
    std::fs::remove_file(file).unwrap();
    assert!(sealed_closure(&tree, &original).is_err());
}
