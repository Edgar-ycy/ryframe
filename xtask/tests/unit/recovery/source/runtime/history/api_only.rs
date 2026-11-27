use super::*;

#[cfg(windows)]
#[test]
fn api_only_runtime_path_matches_the_serialized_windows_tree_directory() {
    let run = Path::new(r"D:\fixture\clone-run");
    assert_eq!(
        json!(runtime_path(run)),
        json!(r"D:\fixture\clone-run\g0089\runtime")
    );
}

#[test]
fn api_only_history_requires_the_exact_adjacent_start_and_archive() {
    let ([prior, start, interrupted], archive) = adjacent_history();
    let history = [prior.clone(), start.clone()];
    assert_eq!(
        adjacent(&history, RECOVERY, &archive).unwrap(),
        (&prior, &start, &[][..])
    );
    assert!(adjacent(&history, OBSERVATION, &archive).is_err());
    assert!(
        adjacent(
            &[prior.clone(), json!({"number":89}), start.clone()],
            RECOVERY,
            &archive
        )
        .is_err()
    );
    let mut different = start.clone();
    different["error_type"] = json!("PermissionError");
    assert!(adjacent(&[prior.clone(), different], RECOVERY, &archive).is_err());

    let suffix = [prior.clone(), start.clone(), interrupted.clone()];
    assert!(interrupted_close_applies(&interrupted));
    assert!(!observe_only(RECOVERY));
    assert!(observe_only(OBSERVATION));
    assert_eq!(
        adjacent(&suffix, OBSERVATION, &archive).unwrap(),
        (&prior, &start, &suffix[2..])
    );
    assert!(adjacent(&suffix, RECOVERY, &archive).is_err());
    assert!(adjacent(&suffix, attempts::OBSERVATION_RETRY, &archive).is_err());
    for (pointer, replacement) in [
        ("/number", json!(91)),
        ("/finished_at", json!(FINISHED)),
        ("/mode", json!(START)),
        ("/status", json!("passed")),
        ("/error_type", json!("ValueError")),
        ("/result", json!({"sha256":PRIOR_SHA})),
    ] {
        let mut forged = interrupted.clone();
        *forged.pointer_mut(pointer).unwrap() = replacement;
        assert!(!interrupted_close_applies(&forged), "{pointer}");
        assert!(
            adjacent(
                &[prior.clone(), start.clone(), forged],
                OBSERVATION,
                &archive
            )
            .is_err()
        );
    }
    let mut other_source = interrupted.clone();
    other_source["sources"]["snapshot"]["clean"] = json!(false);
    assert!(interrupted_close_applies(&other_source));
    assert!(
        adjacent(
            &[prior.clone(), start.clone(), other_source],
            OBSERVATION,
            &archive
        )
        .is_err()
    );
    let unrelated = json!({"number":91});
    assert!(
        adjacent(
            &[prior, start, interrupted, unrelated],
            OBSERVATION,
            &archive
        )
        .is_err()
    );
}

fn adjacent_history() -> ([Value; 3], Value) {
    let source = json!({"snapshot":{"head":HEAD},"worktree_fingerprint":FINGERPRINT});
    let prior = json!({
        "number":PREVIOUS,"stage":"seed-runtime","mode":RECOVER,"status":"passed",
        "error_type":null,"sources":source,"result":{"sha256":PRIOR_SHA}
    });
    let start = json!({
        "number":ATTEMPT,"stage":"seed-runtime","mode":START,"status":"failed",
        "error_type":"StageError","started_at":STARTED,"finished_at":FINISHED,
        "sources":source,"result":null
    });
    let archive =
        json!({"recovery":prior,"records":[prior],"receipt":{"status":revalidated::STATUS}});
    let interrupted = json!({
        "number":RECOVERY,"stage":"seed-runtime","mode":RECOVER,"status":"failed",
        "error_type":"StageError","started_at":RECOVERY_STARTED,"finished_at":RECOVERY_FINISHED,
        "sources":source,"result":null
    });
    ([prior, start, interrupted], archive)
}

#[test]
fn api_only_observation_retry_requires_both_exact_failed_predecessors() {
    use attempts::{
        OBSERVATION_FINISHED, OBSERVATION_RETRY, OBSERVATION_STARTED, failed_observation_applies,
        observation_follows,
    };

    let ([prior, start, interrupted], archive) = adjacent_history();
    let observed = json!({
        "number":OBSERVATION,"stage":"seed-runtime","mode":RECOVER,"status":"failed",
        "error_type":"StageError","started_at":OBSERVATION_STARTED,
        "finished_at":OBSERVATION_FINISHED,"sources":start["sources"],"result":null
    });
    let suffix = [
        prior.clone(),
        start.clone(),
        interrupted.clone(),
        observed.clone(),
    ];
    assert!(observe_only(OBSERVATION_RETRY));
    assert!(!observe_only(OBSERVATION_RETRY + 1));
    assert!(observation_follows(OBSERVATION_RETRY, &observed));
    assert!(!observation_follows(OBSERVATION_RETRY, &interrupted));
    assert_eq!(
        attempts::read_failed_observation(Path::new("unused"), Path::new("unused"), &observed)
            .unwrap_err()
            .to_string(),
        "第 91 次原观察失败终态不同"
    );
    assert_eq!(
        adjacent(&suffix, OBSERVATION_RETRY, &archive).unwrap(),
        (&prior, &start, &suffix[2..])
    );
    assert!(adjacent(&suffix, RECOVERY, &archive).is_err());
    assert!(adjacent(&suffix, OBSERVATION, &archive).is_err());
    assert!(adjacent(&suffix, OBSERVATION_RETRY + 1, &archive).is_err());
    assert!(
        adjacent(
            &[prior.clone(), start.clone(), observed.clone()],
            OBSERVATION_RETRY,
            &archive
        )
        .is_err()
    );
    for (pointer, replacement) in [
        ("/number", json!(OBSERVATION_RETRY)),
        ("/started_at", json!(RECOVERY_STARTED)),
        ("/finished_at", json!(RECOVERY_FINISHED)),
        ("/mode", json!(START)),
        ("/status", json!("passed")),
        ("/error_type", json!("ValueError")),
        ("/result", json!({"sha256":PRIOR_SHA})),
        ("/sources/snapshot/head", json!("other")),
    ] {
        let mut forged = observed.clone();
        *forged.pointer_mut(pointer).unwrap() = replacement;
        assert!(!failed_observation_applies(&forged), "{pointer}");
        assert!(
            adjacent(
                &[prior.clone(), start.clone(), interrupted.clone(), forged],
                OBSERVATION_RETRY,
                &archive
            )
            .is_err()
        );
    }
    let mut other_source = observed;
    other_source["sources"]["snapshot"]["clean"] = json!(false);
    assert!(failed_observation_applies(&other_source));
    assert!(
        adjacent(
            &[prior, start, interrupted, other_source],
            OBSERVATION_RETRY,
            &archive
        )
        .is_err()
    );
}

#[test]
fn api_only_stop_requires_normal_original_control_and_all_original_job_members() {
    let identity = |pid| {
        json!({
            "pid":pid,"started":"1001",
            "executable":crate::workspace::root_dir().join("fixture.exe")
        })
    };
    let tree = json!({
        "operation_id":API_OPERATION,"runtime_directory":"fixed","role":"api","scope_id":"fixture",
        "supervisor":identity(101),"process":identity(102),"monitor":identity(103)
    });
    let control = json!({
        "format_version":1,"kind":"full-stack-process-tree-control","operation_id":API_OPERATION,
        "mode":"normal","requested_at_ns":1_900_000_000_000_000_000_u64
    });
    let members = json!({
        "format_version":1,"operation_id":API_OPERATION,"directory":"fixed","role":"api",
        "scope_id":"fixture","supervisor":tree["supervisor"],"monitor":tree["monitor"],
        "status":"stopped","members":[tree["supervisor"],tree["process"],identity(104)],"error_type":null
    });
    assert!(validate_stop(&tree, &control, &members).is_ok());

    let mut changed = control.clone();
    changed["mode"] = json!("crash");
    assert!(validate_stop(&tree, &changed, &members).is_err());
    changed["mode"] = control["mode"].clone();
    changed["operation_id"] = json!("b".repeat(32));
    assert!(validate_stop(&tree, &changed, &members).is_err());
    changed["operation_id"] = control["operation_id"].clone();
    changed["requested_at_ns"] = json!(1);
    assert!(validate_stop(&tree, &changed, &members).is_err());

    for wrong in [
        json!([tree["supervisor"], identity(104)]),
        json!([tree["supervisor"], tree["process"], identity(102)]),
        json!([tree["supervisor"], tree["process"], tree["monitor"]]),
    ] {
        let mut changed = members.clone();
        changed["members"] = wrong;
        assert!(validate_stop(&tree, &control, &changed).is_err());
    }
    let mut failed = members;
    failed["status"] = json!("failed");
    failed["error_type"] = json!("MemberCleanupFailed");
    assert!(validate_stop(&tree, &control, &failed).is_err());
}

#[test]
fn interrupted_api_stop_requires_the_original_product_result_in_the_recovery_window() {
    let tree = json!({
        "operation_id":API_OPERATION,
        "process":{"pid":102,"started":"1001","executable":crate::workspace::root_dir().join("fixture.exe")}
    });
    let control = json!({"requested_at_ns":1_795_782_769_670_844_100_u64});
    let result = json!({"format_version":1,"kind":"full-stack-process-tree-result","operation_id":API_OPERATION,
        "process":tree["process"],"exit_code":1,"termination":"forced"});
    assert!(validate_interrupted_stop(&tree, &control, &result).is_ok());
    for requested in [
        timestamp_ns(RECOVERY_STARTED).unwrap() - 1,
        timestamp_ns(RECOVERY_FINISHED).unwrap(),
    ] {
        assert!(
            validate_interrupted_stop(&tree, &json!({"requested_at_ns":requested}), &result)
                .is_err()
        );
    }
    for (field, value) in [
        ("operation_id", json!(WORKER_RESERVATION)),
        (
            "process",
            json!({"pid":102,"started":"999","executable":tree["process"]["executable"]}),
        ),
        ("exit_code", json!(0)),
        ("termination", json!("normal")),
        ("extra", json!(true)),
    ] {
        let mut changed = result.clone();
        changed[field] = value;
        assert!(
            validate_interrupted_stop(&tree, &control, &changed).is_err(),
            "{field}"
        );
    }
}
