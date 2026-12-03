use super::*;

#[test]
fn s31_refuses_any_predecessor_other_than_the_original_s30() {
    let run = tempfile::tempdir().unwrap();
    let path = state::result_path(run.path(), super::super::ATTEMPT);
    let wrong = json!({"path":path,"bytes":1,"sha256":"a".repeat(64)});
    assert_eq!(
        previous_s30(run.path(), &wrong).err().unwrap().to_string(),
        "S31 只接受原 S30 成功收据"
    );
    let foreign = json!({"path":run.path().join("foreign.json"),"bytes":1,"sha256":PREVIOUS});
    assert!(previous_s30(run.path(), &foreign).is_err());
}

#[test]
fn s31_requires_unfinished_cleanup_of_the_same_s30_launch_and_supervisor() {
    let runtime = json!({
        "launch":{"path":"original","bytes":1,"sha256":"a".repeat(64)},
        "supervisor":{"pid":12,"started":"1234","executable":"original"}
    });
    let failure = json!({
        "launch":runtime["launch"],"supervisor":runtime["supervisor"],
        "spawn_attempted":true,"cleanup_completed":false
    });
    verify_failure(&failure, &runtime).unwrap();
    for (field, replacement) in [
        ("launch", json!({"path":"foreign"})),
        ("supervisor", json!({"pid":13})),
        ("spawn_attempted", json!(false)),
        ("cleanup_completed", json!(true)),
        ("cleanup_completed", json!("false")),
        ("exited", json!(true)),
    ] {
        let mut changed = failure.clone();
        changed[field] = replacement;
        assert!(verify_failure(&changed, &runtime).is_err(), "{field}");
    }
}

#[cfg(windows)]
fn boot_record(boot: u64, uptime: u64) -> Value {
    let seconds = i64::try_from(boot / 10_000_000).unwrap() - 11_644_473_600;
    let nanos = u32::try_from((boot % 10_000_000 / 10) * 1_000).unwrap();
    let encoded =
        crate::utc_timestamp::rfc3339_seconds_or_micros_from_order_key((seconds, nanos)).unwrap();
    json!({
        "format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
        "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
        "boot_ticks":boot,"boot_time":encoded
    })
}

#[cfg(windows)]
#[test]
fn s31_admission_requires_two_absent_members_created_on_the_same_boot() {
    let boot = 130_000_000_000_000_019;
    let old = boot_record(boot, 1_000_000_000);
    let original = [
        json!({"pid":12,"started":(boot+2_000_000_000).to_string(),"executable":"C:/supervisor.exe"}),
        json!({"pid":13,"started":(boot+2_000_000_010).to_string(),"executable":"C:/redis.exe"}),
    ];
    let proof = json!({
        "boot_before":boot_record(boot+100, 5_000_000_000),
        "boot_after":boot_record(boot+200, 6_000_000_000),
        "current_members":[null,null]
    });
    verify_s31_admission(&old, &original, &proof).unwrap();
    for recorded in [
        json!([original[0], null]),
        json!([null, original[1]]),
        json!([null]),
        json!([null, null, null]),
    ] {
        let mut changed = proof.clone();
        changed["current_members"] = recorded;
        assert!(verify_s31_admission(&old, &original, &changed).is_err());
    }
    for field in ["boot_before", "boot_after"] {
        let mut changed = proof.clone();
        changed[field] = boot_record(boot + 600_000_001, 7_000_000_000);
        assert!(verify_s31_admission(&old, &original, &changed).is_err());
    }
    let mut divergent_pair = proof.clone();
    divergent_pair["boot_before"] = boot_record(boot - 600_000_000, 5_000_000_000);
    divergent_pair["boot_after"] = boot_record(boot + 600_000_000, 6_000_000_000);
    assert!(verify_s31_admission(&old, &original, &divergent_pair).is_err());
    for started in [boot, boot + 200, boot + 6_000_000_201] {
        let mut changed = original.clone();
        changed[1]["started"] = json!(started.to_string());
        assert!(verify_s31_admission(&old, &changed, &proof).is_err());
    }
}
