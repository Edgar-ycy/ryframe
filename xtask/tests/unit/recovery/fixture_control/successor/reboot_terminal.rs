use super::*;

const BOOT: u64 = 10_000_000_000;

fn member(pid: u32, started: u64) -> Value {
    json!({"executable":r"D:\test\fixture.exe","pid":pid,"started":started.to_string()})
}

fn addresses() -> [String; 3] {
    [23410, 23411, 23412].map(|port| format!("http://127.0.0.1:{port}"))
}

#[test]
fn exact_scope_and_terminal_summary_never_grant_restart_or_seal_a_normal_stop() {
    let root = Path::new(r"D:\not-a-live-checkout");
    let base = root
        .join(".local-tests/g4b/backend/.local-tests/p4/backend/.local-tests/reference-fixture");
    for case in [&RESTORE, &MEASUREMENT] {
        let run = base.join(case.fixture).join("service-run");
        let chosen = Case::select(root, &run).unwrap();
        assert_eq!(chosen.scope, case.scope);
        assert!(Case::select(root, &run.join("copy")).is_err());
        assert!(Case::select(&base, &run).is_err());
        let result = summary(case, 8);
        assert_eq!(result["remote_writes"], 0);
        assert_eq!(result["restart_authorized"], false);
        assert_eq!(result["resources_deleted"], false);
        assert_eq!(result["automatic_retry_permitted"], false);
        assert_eq!(result["marker_write_authorized"], false);
        assert_eq!(result["normal_shutdown_proof"], Value::Null);
        assert_eq!(result["redis_job_exit_proof"], Value::Null);
        assert_eq!(result["rustfs_stopped_members"], json!(case.stopped));
        assert!(!result.to_string().contains(r"D:"));
    }
    assert!(Case::select(root, &base.join("r4next/service-run")).is_err());
}

#[test]
fn the_terminal_fingerprint_covers_file_names_empty_logs_and_bytes() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("a");
    let second = root.path().join("b");
    fs::write(&first, b"").unwrap();
    fs::write(&second, b"{}").unwrap();
    let mut files = Inventory::from([
        ("rustfs/stdout.log".into(), first.clone()),
        ("results/0001.json".into(), second.clone()),
    ]);
    let initial = inventory_hash(&files).unwrap();
    assert_eq!(
        initial,
        "0dd00285aaeb35bee0fd145e04722fd6cba6ae477e520953635f5827836b9cf4"
    );
    fs::write(&first, b"!").unwrap();
    assert_ne!(initial, inventory_hash(&files).unwrap());
    fs::write(&first, b"").unwrap();
    files.remove("rustfs/stdout.log");
    assert_ne!(initial, inventory_hash(&files).unwrap());
    files.insert("rustfs/stderr.log".into(), first);
    assert_ne!(initial, inventory_hash(&files).unwrap());
    fs::remove_file(second).unwrap();
    assert!(inventory_hash(&files).is_err());
}

#[test]
fn member_only_stop_must_cover_the_same_product_supervisor_and_operation() {
    let tree = json!({"operation_id":"a".repeat(32),"runtime_directory":"fixed","role":"rustfs",
        "scope_id":"fixture","supervisor":member(10,100),"monitor":member(11,111),
        "process":member(12,123)});
    let proof = json!({"format_version":1,"operation_id":tree["operation_id"],
        "directory":"fixed","role":"rustfs","scope_id":"fixture","status":"stopped","error_type":null,
        "supervisor":tree["supervisor"],"monitor":tree["monitor"],
        "members":[tree["supervisor"],tree["process"],member(13,134)]});
    assert_eq!(completion(&tree, &proof, 3).unwrap().len(), 3);
    assert!(completion(&tree, &proof, 4).is_err());
    for (field, value) in [
        ("operation_id", json!("b".repeat(32))),
        ("format_version", json!(2)),
        ("monitor", member(11, 112)),
        ("error_type", json!("MemberCleanupFailed")),
        ("status", json!("failed")),
        (
            "members",
            json!([tree["supervisor"], member(13, 134), member(14, 135)]),
        ),
        (
            "members",
            json!([tree["process"], member(13, 134), member(14, 135)]),
        ),
        (
            "members",
            json!([tree["supervisor"], tree["process"], tree["monitor"]]),
        ),
    ] {
        let mut altered = proof.clone();
        altered[field] = value;
        assert!(completion(&tree, &altered, 3).is_err(), "{field}");
    }
}

#[test]
fn both_samples_cover_every_member_and_all_three_ports() {
    let members = [member(10, 1), member(11, 2), member(12, 3)];
    let mut sampled = Vec::new();
    let mut checked = Vec::new();
    let ports = addresses();
    exits(
        &members,
        &ports,
        BOOT,
        |pid| {
            sampled.push(pid);
            Ok((pid == 12).then(|| member(12, BOOT + 1)))
        },
        |address| {
            checked.push(address.to_string());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(sampled, [10, 11, 12, 10, 11, 12]);
    assert_eq!(
        checked,
        ports.iter().chain(&ports).cloned().collect::<Vec<_>>()
    );
    for busy in &ports {
        assert!(
            exits(
                &members,
                &ports,
                BOOT,
                |_| Ok(None),
                |url| {
                    if busy == url {
                        Err("busy".into())
                    } else {
                        Ok(())
                    }
                }
            )
            .is_err()
        );
    }
}

#[test]
fn old_identity_uncertain_reuse_and_drift_are_not_absence() {
    let ids = [member(10, 100)];
    let ports = addresses();
    for invalid in [
        member(10, 100),
        member(10, 99),
        member(10, BOOT - 1),
        member(11, BOOT + 1),
        json!({"pid":10,"started":"10000000001","executable":""}),
    ] {
        assert!(
            exits(
                &ids,
                &ports,
                BOOT,
                |_| Ok(Some(invalid.clone())),
                |_| Ok(())
            )
            .is_err()
        );
    }
    assert!(exits(&ids, &ports, BOOT, |_| Err("access".into()), |_| Ok(())).is_err());
    assert!(
        exits(
            &[member(10, BOOT - 1)],
            &ports,
            BOOT,
            |_| Ok(None),
            |_| Ok(())
        )
        .is_err()
    );
    assert!(
        exits(
            &[member(10, 100), member(10, 100)],
            &ports,
            BOOT,
            |_| Ok(None),
            |_| Ok(())
        )
        .is_err()
    );
    let mut n = 0;
    assert!(
        exits(
            &ids,
            &ports,
            BOOT,
            |_| {
                n += 1;
                Ok((n > 1).then(|| member(10, BOOT + 1)))
            },
            |_| Ok(())
        )
        .is_err()
    );
    let mut same = addresses();
    same[2] = same[0].clone();
    assert!(exits(&ids, &same, BOOT, |_| Ok(None), |_| Ok(())).is_err());
}

#[test]
fn inspecting_this_process_does_not_grant_an_exit_and_final_check_keeps_both_errors() {
    let pid = std::process::id();
    let observed = current_process(pid).unwrap().unwrap();
    assert_eq!(observed["pid"], pid);
    assert_eq!(common::process_identity(pid).unwrap().unwrap(), observed);
    let detail = finish::<()>(Err("initial".into()), Err("after".into()))
        .unwrap_err()
        .to_string();
    assert!(detail.contains("initial") && detail.contains("after"));
    assert!(finish(Ok(()), Err("after".into())).is_err());
}
