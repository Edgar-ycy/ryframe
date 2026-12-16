use super::*;
use std::cell::Cell;

fn services() -> Value {
    json!({
        "requests":{"rustfs":{"api_url":"http://127.0.0.1:33210","console_url":"http://127.0.0.1:33211"}},
        "tree":{"supervisor":{"pid":11},"monitor":{"pid":12},"process":{"pid":13}},
        "runtime":{"supervisor":{"pid":14},"process":{"pid":15},"redis":{"port":33212}}
    })
}

#[test]
fn session_rechecks_both_trees_and_exclusive_listeners_without_reusing_results() {
    let current = services();
    let observed = Cell::new(0usize);
    let listeners = Cell::new(0usize);
    let verify = || {
        check_members(
            &current,
            |identity| {
                assert_eq!(identity["pid"], 11 + observed.get() % 5);
                observed.set(observed.get() + 1);
                Ok(())
            },
            |owner, port| {
                let (pid, expected) = [(13, 33210), (13, 33211), (15, 33212)][listeners.get() % 3];
                assert_eq!(owner["pid"], pid);
                assert_eq!(port, expected);
                listeners.set(listeners.get() + 1);
                Ok(true)
            },
        )
    };
    verify().unwrap();
    verify().unwrap();
    assert_eq!(observed.get(), 10);
    assert_eq!(listeners.get(), 6);
    for missing in 11..=15 {
        assert!(
            check_members(
                &current,
                |identity| if identity["pid"] == missing {
                    Err("身份变更".into())
                } else {
                    Ok(())
                },
                |_, _| Ok(true)
            )
            .is_err()
        );
    }
    for missing in 33210..=33212 {
        assert!(check_members(&current, |_| Ok(()), |_, port| Ok(port != missing)).is_err());
    }
}

#[test]
fn session_rejects_partial_service_projection_terminal_receipts_and_aliases() {
    let valid = json!({"rustfs":"running","redis":"running","termination":null});
    running(&valid).unwrap();
    for field in ["rustfs", "redis", "termination"] {
        let mut invalid = valid.clone();
        invalid[field] = json!("stopped");
        assert!(running(&invalid).is_err());
        invalid.as_object_mut().unwrap().remove(field);
        assert!(running(&invalid).is_err());
    }
    let check = |value: &Value| check_members(value, |_| Ok(()), |_, _| Ok(true));
    let mut duplicate = services();
    duplicate["runtime"]["supervisor"]["pid"] = json!(13);
    assert!(check(&duplicate).is_err());
    for port in [json!(0), json!(33211), json!(65536), Value::Null] {
        let mut bad = services();
        bad["runtime"]["redis"]["port"] = port;
        assert!(check(&bad).is_err());
    }
    let mut endpoint = services();
    endpoint["requests"]["rustfs"]["api_url"] = json!("http://192.0.2.1:33210");
    assert!(check(&endpoint).is_err());
    assert!(check_members(&services(), |_| Ok(()), |_, _| Err("监听不可核实".into())).is_err());
}

#[test]
fn session_requires_entry_and_checks_exit_even_when_live_capture_failed() {
    let calls = Cell::new(0usize);
    let failed = || {
        calls.set(calls.get() + 1);
        Err("独占权变化".into())
    };
    assert!(
        checked(&failed, || -> Result<()> {
            panic!("前置失败不应采集")
        })
        .is_err()
    );
    assert_eq!(calls.get(), 1);
    let boundary = || {
        calls.set(calls.get() + 1);
        if !calls.get().is_multiple_of(2) {
            Err("终检拒绝".into())
        } else {
            Ok(())
        }
    };
    assert!(checked(&boundary, || Ok(())).is_err());
    assert_eq!(calls.get(), 3);
    let result: Result<()> = checked(&boundary, || Err("采集失败".into()));
    assert!(result.is_err());
    assert_eq!(calls.get(), 5);
}
