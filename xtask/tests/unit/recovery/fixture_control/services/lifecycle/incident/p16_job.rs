use super::*;

fn identity(pid: u32, born: u64, exe: &str) -> Value {
    json!({"pid":pid,"started":born.to_string(),"executable":format!(r"C:\fixture\{exe}.exe")})
}

#[test]
fn retired_handle_error_preserves_only_pid_and_os_error() {
    let error = RetiredHandleError {
        pid: 37940,
        error: co::ERROR::ACCESS_DENIED,
    };
    assert_eq!(
        error.to_string(),
        format!(
            "核对事故原进程 37940 的 Windows 句柄失败：{}",
            co::ERROR::ACCESS_DENIED
        )
    );
}

fn sample() -> Snapshot {
    let tree = json!({"scope_id":SCOPE,"operation_id":"1".repeat(32),"group_id":20,
        "runtime_directory":r"C:\fixture\rustfs","monitor":identity(19,101,"xtask"),
        "supervisor":identity(20,102,"xtask"),"process":identity(21,104,"rustfs")});
    let git = identity(22, 103, "git");
    let members = json!([tree["supervisor"], git, tree["process"]]);
    Snapshot {
        tree,
        requests: Value::Null,
        cache: json!({"supervisor":identity(27,107,"xtask"),"process":identity(28,108,"redis"),
            "process_receipt":{"sha256":"f".repeat(64)}}),
        evidence: json!({"member_identities":members}),
    }
}

#[test]
fn measurement_incident_keeps_unknown_cleanup_and_rejects_foreign_failure() {
    let original = sample();
    let tree = &original.tree;
    let failed = json!({"format_version":1,"operation_id":tree["operation_id"],
        "directory":tree["runtime_directory"],"role":"rustfs","scope_id":SCOPE,
        "supervisor":tree["supervisor"],"monitor":tree["monitor"],
        "status":"failed","error_type":"MemberCleanupFailed",
        "members":original.evidence["member_identities"]});
    let actor = json!({"operation_id":tree["operation_id"],"stage":"supervision",
        "outcome":"unknown","error_type":"SupervisionFailed"});
    let diagnostic = json!({"format_version":1,"operation_id":tree["operation_id"],
        "observation":{"category":"rejected","reason":"Job 成员句柄创建身份或归属变化"},
        "cleanup":{"category":"unknown"}});
    let ok = |f: &Value, a: &Value, d: &Value| verify_failure(tree, f, a, d).is_ok();
    assert!(ok(&failed, &actor, &diagnostic));
    for (key, value) in [
        ("scope_id", json!("other")),
        ("status", json!("stopped")),
        ("operation_id", json!("2".repeat(32))),
        ("error_type", Value::Null),
    ] {
        let mut changed = failed.clone();
        changed[key] = value;
        assert!(!ok(&changed, &actor, &diagnostic));
    }
    let mut changed = actor.clone();
    changed["outcome"] = json!("closed");
    assert!(!ok(&failed, &changed, &diagnostic));
    let mut change = diagnostic;
    change["cleanup"] = json!({"category":"io","os_code":1450});
    assert!(!ok(&failed, &actor, &change));
    assert!(!applies(&json!({"scope_id":"other"}), &failed));
    assert!(termination(original.evidence)["normal_shutdown_proof"].is_null());
}

#[test]
fn measurement_incident_requires_every_original_job_member_in_window() -> Result<()> {
    let original = sample();
    let members = json_io::array(&original.evidence["member_identities"], "测试成员")?;
    let verify =
        |items: &[Value]| validate_members(&original.tree, items, &json!({"observed_ticks":110}));
    verify(members)?;
    assert!(verify(&members[..2]).is_err());
    for changed in [
        members[0].clone(),
        original.tree["monitor"].clone(),
        identity(22, 100, "git"),
        identity(22, 111, "git"),
    ] {
        let mut drift = members.to_vec();
        drift[1] = changed;
        assert!(verify(&drift).is_err());
    }
    let mut seen = Vec::new();
    verify_retired(&original, |member| {
        seen.push(member["pid"].clone());
        Ok(())
    })?;
    assert_eq!(
        seen,
        vec![
            json!(19),
            json!(20),
            json!(22),
            json!(21),
            json!(27),
            json!(28)
        ]
    );
    for pid in seen {
        assert!(verify_retired(&original, |m| check(m["pid"] != pid, "模拟无法确认退出")).is_err());
    }
    Ok(())
}

#[test]
fn measurement_incident_requires_strictly_later_live_identity_or_confirmed_exit() {
    assert!(retired_by_handle(10, 10, 11, true, false));
    assert!(retired_by_handle(10, 12, 13, true, false));
    assert!(retired_by_handle(10, 12, 0, false, true));
    for (created, exit, signal, running) in [
        (9, 11, true, false),
        (10, 0, true, false),
        (10, 0, false, true),
        (12, 0, false, false),
        (12, 11, true, false),
        (12, 13, false, true),
    ] {
        assert!(!retired_by_handle(10, created, exit, signal, running));
    }
}

#[test]
fn measurement_incident_requires_both_redis_receipts_and_original_job() {
    let cache = sample().cache;
    let fail = json!({"sha256":"a".repeat(64)});
    let exited = json!({"sha256":"b".repeat(64)});
    let proof = json!({"kind":"windows-redis-accepted-failure","windows_closed":{
         "state":"stopped","supervisor":cache["supervisor"],"process":cache["process"],
         "failure":fail,"exit":exited},
         "bindings":{"redis_failed.json":fail,"redis_exited.json":exited}});
    let exit = json!({"process":cache["process_receipt"],"job_empty":true,"returncode":1});
    assert!(verify_cache(&cache, &proof, &exit).is_ok());
    for key in ["redis_exited.json", "redis_failed.json"] {
        let mut changed = proof.clone();
        changed["bindings"][key] = Value::Null;
        assert!(verify_cache(&cache, &changed, &exit).is_err());
    }
    for key in ["process", "job_empty", "returncode"] {
        let mut changed = exit.clone();
        changed[key] = Value::Null;
        assert!(verify_cache(&cache, &proof, &changed).is_err());
    }
}

#[test]
fn measurement_incident_live_handle_must_be_strictly_later_than_the_signed_member() -> Result<()> {
    let current = identity::current()?;
    assert!(require_retired(&current).is_err());
    let born = text(&current, "started")?.parse::<u64>()?;
    let mut older = current;
    older["started"] = json!((born - 1).to_string());
    require_retired(&older)?;
    older["started"] = json!((born + 1).to_string());
    assert!(require_retired(&older).is_err());
    Ok(())
}

#[test]
fn measurement_incident_exited_successor_requires_identical_absolute_native_paths() {
    let valid = r"\Device\HarddiskVolume8\Program Files\Git\git.exe";
    assert!(same_native_image(valid, valid));
    for other in [
        r"\Device\HarddiskVolume9\Program Files\Git\git.exe",
        r"\Device\HarddiskVolume8\Program Files\Git\GIT.exe",
    ] {
        assert!(!same_native_image(valid, other));
    }
    for invalid in [
        "",
        r"git.exe",
        r"C:\git.exe",
        r"\Device\HarddiskVolume\git.exe",
        r"\Device\HarddiskVolume0\git.exe",
        r"\Device\HarddiskVolume8\",
        r"\Device\HarddiskVolume8\a\..\git.exe",
        r"\Device\HarddiskVolume8\\git.exe",
        r"\Device\HarddiskVolume8\file:stream",
        "\u{fffd}",
    ] {
        assert!(!same_native_image(invalid, invalid));
    }
}
