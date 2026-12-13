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
