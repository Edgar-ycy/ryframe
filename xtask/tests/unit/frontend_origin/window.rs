use super::*;

fn fixture() -> Session {
    let request = Open {
        attempt: Uuid::new_v4().to_string(),
        secret: "ab".repeat(32),
        root: std::env::current_dir().unwrap(),
        binding: "12".repeat(32),
        bytes: 1024,
        token: "34".repeat(32),
        restore: None,
    };
    Session::new(&request).unwrap()
}

fn signed(session: &Session) -> Proof {
    let challenge = "0f".repeat(32);
    Proof {
        attempt: session.attempt.to_string(),
        pid: std::process::id(),
        binding: session.binding.clone(),
        token: session.token.clone(),
        mac: hex::encode(
            session
                .mac("request", &challenge)
                .unwrap()
                .finalize()
                .into_bytes(),
        ),
        challenge,
    }
}

#[test]
fn proof_is_bound_to_process_attempt_manifest_and_snapshot() {
    let mut session = fixture();
    for field in 0..6 {
        let mut claim = signed(&session);
        match field {
            0 => claim.pid += 1,
            1 => claim.attempt = Uuid::new_v4().to_string(),
            2 => claim.binding = "aa".repeat(32),
            3 => claim.token = "bb".repeat(32),
            4 => claim.challenge = "cc".repeat(32),
            _ => claim.mac = "dd".repeat(32),
        }
        assert!(
            session
                .reply(&serde_json::to_vec(&claim).unwrap(), || panic!())
                .is_err()
        );
    }
    let bytes = serde_json::to_vec(&signed(&session)).unwrap();
    let response = session.reply(&bytes, || Ok(())).unwrap();
    let proof: Proof = serde_json::from_slice(&response).unwrap();
    assert_ne!(response, bytes);
    session
        .mac("verified", &proof.challenge)
        .unwrap()
        .verify_slice(&key(&proof.mac).unwrap())
        .unwrap();
    assert!(session.reply(&bytes, || panic!()).is_err());
    assert!(session.reply(&response, || panic!()).is_err());
}

#[test]
fn checkpoint_failure_never_signs_or_reuses_a_challenge() {
    let mut session = fixture();
    let bytes = serde_json::to_vec(&signed(&session)).unwrap();
    assert!(session.reply(&bytes, || Err("drift".into())).is_err());
    assert!(session.reply(&bytes, || panic!()).is_err());
    assert!(first_line(b"{}\n".as_slice()).is_err());
    assert!(first_line(&vec![b'a'; 16385][..]).is_err());
    assert!(key(&"FF".repeat(32)).is_err());
}
