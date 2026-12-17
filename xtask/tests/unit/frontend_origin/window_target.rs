use super::*;
use hmac::KeyInit;
use std::cell::Cell;

fn fixture() -> Session {
    Session {
        attempt: uuid::Uuid::new_v4(),
        binding: "12".repeat(32),
        token: "34".repeat(32),
        key: [0xab; 32],
        seen: Default::default(),
    }
}

fn request(session: &Session, action: &str, job: &str) -> Message {
    let mut item = Message {
        attempt: session.attempt.to_string(),
        pid: std::process::id(),
        binding: session.binding.clone(),
        token: session.token.clone(),
        challenge: "ef".repeat(32),
        action: action.into(),
        job: job.into(),
        result: None,
        mac: String::new(),
    };
    item.mac = sign(session, &item);
    item
}

// 按 Node 端的帧顺序独立生成签名，完整结果用原字节的摘要。
fn sign(session: &Session, item: &Message) -> String {
    let mut fields = vec![
        if item.result.is_some() {
            "result"
        } else {
            "target"
        }
        .into(),
        item.attempt.clone(),
        item.pid.to_string(),
        item.binding.clone(),
        item.token.clone(),
        item.challenge.clone(),
        item.action.clone(),
        item.job.clone(),
    ];
    if let Some(value) = &item.result {
        fields.push(hex::encode(Sha256::digest(value.as_bytes())));
    }
    let mut mac = SimpleHmac::<Sha256>::new_from_slice(&session.key).unwrap();
    mac.update(fields.join("\n").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

#[test]
fn target_requires_canonical_identity_operation_and_one_use_challenge() -> Result<()> {
    let mut session = fixture();
    for (action, job) in [
        ("authority", "1"),
        ("snapshot", ""),
        ("snapshot", "01"),
        ("snapshot", "-1"),
        ("snapshot", "0"),
        ("snapshot", "+2"),
        ("snapshot", "9223372036854775808"),
        ("verify-deleted", "1.0"),
        ("login", "1"),
    ] {
        let item = request(&session, action, job);
        assert!(
            item.admit(&mut session, &serde_json::to_vec(&item)?)
                .is_err()
        );
    }
    for index in 0..8 {
        let mut item = request(&session, "snapshot", "123");
        match index {
            0 => item.attempt = uuid::Uuid::new_v4().to_string(),
            1 => item.pid += 1,
            2 => item.binding = "13".repeat(32),
            3 => item.token = "56".repeat(32),
            4 => item.challenge = "ab".repeat(32),
            5 => item.job = "234".into(),
            6 => item.action = "verify-deleted".into(),
            _ => item.result = Some("{}".into()),
        }
        assert!(
            item.admit(&mut session, &serde_json::to_vec(&item)?)
                .is_err()
        );
    }
    let item = request(&session, "snapshot", "123");
    let bytes = serde_json::to_vec(&item)?;
    let mut extended = bytes.clone();
    extended.push(b' ');
    assert!(item.admit(&mut session, &extended).is_err());
    assert!(session.seen.is_empty());
    assert_eq!(item.admit(&mut session, &bytes)?, Operation::Snapshot(123));
    assert!(item.admit(&mut session, &bytes).is_err());
    let other = request(&session, "authority", "");
    assert!(
        other
            .admit(&mut session, &serde_json::to_vec(&other)?)
            .is_err()
    );
    Ok(())
}

#[test]
fn target_checks_both_boundaries_and_signs_only_the_original_complete_result() -> Result<()> {
    let mut session = fixture();
    let bytes = serde_json::to_vec(&request(&session, "authority", ""))?;
    let checks = Cell::new(0);
    let value = json!({"value":{"sample":"岗位\n\"2\""}});
    let reply = respond(
        &mut session,
        &bytes,
        &mut || {
            checks.set(checks.get() + 1);
            Ok(())
        },
        |op| {
            assert_eq!(op, Operation::Authority);
            assert_eq!(checks.get(), 1);
            Ok(value.clone())
        },
    )?;
    assert_eq!(checks.get(), 2);
    let mut response: Message = serde_json::from_slice(&reply)?;
    assert_eq!(response.result, Some(serde_json::to_string(&value)?));
    assert_eq!(response.mac, sign(&session, &response));
    response.result = Some("{}".into());
    assert_ne!(response.mac, sign(&session, &response));
    assert!(respond(&mut session, &bytes, &mut || panic!(), |_| panic!()).is_err());
    Ok(())
}

#[test]
fn no_response_on_checkpoint_failure_unknown_result_or_excess_payload() -> Result<()> {
    for mode in 0..5 {
        let mut session = fixture();
        let bytes =
            serde_json::to_vec(&request(&session, "verify-deleted", "9223372036854775807"))?;
        let mut checks = 0;
        let result = respond(
            &mut session,
            &bytes,
            &mut || {
                checks += 1;
                if (mode == 0 && checks == 1) || (matches!(mode, 1 | 2) && checks == 2) {
                    Err("checkpoint".into())
                } else {
                    Ok(())
                }
            },
            |op| {
                assert_ne!(mode, 0);
                assert_eq!(op, Operation::Deleted(i64::MAX));
                match mode {
                    2 | 3 => Err("private sql".into()),
                    4 => Ok(json!("x".repeat(65536))),
                    _ => Ok(json!({"state":"deleted"})),
                }
            },
        );
        assert_eq!(checks, if mode == 0 { 1 } else { 2 });
        let failure = result.unwrap_err().to_string();
        assert!(!failure.contains("private sql"));
        assert!(respond(&mut session, &bytes, &mut || panic!(), |_| panic!()).is_err());
    }
    Ok(())
}

#[test]
fn opening_without_restore_is_distinct_from_null_or_unbound_paths() -> Result<()> {
    use super::super::Open;
    let mut raw = json!({"attempt":"fixture","secret":"secret","root":"root","binding":"binding","bytes":1,"token":"token"});
    assert!(
        serde_json::from_value::<Open>(raw.clone())?
            .restore
            .is_none()
    );
    raw["restore"] = Value::Null;
    assert!(serde_json::from_value::<Open>(raw.clone()).is_err());
    raw["restore"] = json!({"backend":"a","runtime":"b","target":"c","directory":"d"});
    let setup = serde_json::from_value::<Open>(raw.clone())?;
    assert!(with_proofs::<()>(setup.restore.as_ref(), |_| panic!()).is_err());
    raw["restore"]["other"] = json!("junk");
    assert!(serde_json::from_value::<Open>(raw).is_err());
    Ok(())
}
