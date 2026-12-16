use super::*;

fn service() -> (Service, Value) {
    let services = json!({"requests":{"rustfs":{"api_url":"http://127.0.0.1:12000","data_directory":"a"},"redis":{"port":12001,"configuration":{"sha256":"original"}}}});
    let bound = Service {
        backend: "backend".into(),
        endpoint: "http://127.0.0.1:12000".into(),
        rustfs_request: document::hash(&services["requests"]["rustfs"]).unwrap(),
        redis_request: document::hash(&services["requests"]["redis"]).unwrap(),
    };
    (bound, services)
}

#[test]
fn only_current_state_replaces_the_signed_predecessor() {
    let (bound, _) = service();
    let prior = json!({"review":{"sha256":"a"},"bootstrap":{"sha256":"b"},"manifest":{"sha256":"c"},"environment":{"sha256":"d"},"state_before":{"sha256":"four"}});
    let state = json!({"sha256":"five"});
    let mut context = json!({"backend":"backend","sources":prior});
    assert!(bound.sources(&context, &prior, &state).is_err());
    context["sources"]["state_before"] = state.clone();
    bound.sources(&context, &prior, &state).unwrap();
    for field in [
        "review",
        "bootstrap",
        "manifest",
        "environment",
        "state_before",
    ] {
        let mut changed = context.clone();
        changed["sources"][field]["sha256"] = json!("changed");
        assert!(bound.sources(&changed, &prior, &state).is_err(), "{field}");
    }
    context["backend"] = json!("different");
    assert!(bound.sources(&context, &prior, &state).is_err());
}

#[test]
fn endpoint_and_both_registered_requests_must_match() {
    let (mut bound, services) = service();
    bound.requests(&services).unwrap();
    for (role, key) in [
        ("rustfs", "data_directory"),
        ("redis", "configuration"),
        ("redis", "port"),
    ] {
        let mut changed = services.clone();
        changed["requests"][role][key] = Value::Null;
        assert!(bound.requests(&changed).is_err(), "{role}/{key}");
    }
    bound.endpoint = "http://127.0.0.1:12002".into();
    assert!(bound.requests(&services).is_err());
}

#[cfg(windows)]
#[test]
fn measurement_monitor_limits_digest_reuse_to_the_signed_file_and_observation() -> Result<()> {
    use crate::recovery::clone::native::resources::common;
    use std::{fs, time::Instant};

    let root = tempfile::tempdir()?;
    let path = root.path().join("monitor.exe");
    let other = root.path().join("runtime.json");
    fs::write(&path, vec![7_u8; 1024 * 1024])?;
    fs::write(&other, b"before")?;
    let descriptor = common::binding(&path)?;
    let mut changed = descriptor.clone();
    changed["bytes"] = json!(1);
    assert!(Monitor::open(&changed).is_err());
    let monitor = Monitor::open(&descriptor)?;
    let original = common::binding(&other)?;
    let read = || -> Result<()> {
        assert_eq!(common::binding(&path)?, descriptor);
        Ok(())
    };
    let start = Instant::now();
    for _ in 0..15 {
        read()?;
    }
    let full = start.elapsed();
    let start = Instant::now();
    for _ in 0..15 {
        monitor.observe(read)?;
    }
    eprintln!(
        "监督器 1 MiB 共 15 次，原路径 {full:?}，持有原件 {:?}",
        start.elapsed()
    );
    assert!(fs::write(&path, b"changed").is_err());
    let failure = monitor.observe(|| {
        fs::write(&other, b"after!")?;
        assert_ne!(common::binding(&other)?, original);
        assert!(monitor.observe(read).is_err());
        Err("live failure".into())
    });
    assert!(failure.unwrap_err().to_string().contains("live failure"));
    monitor.observe(read)?;
    monitor.finish(Ok(()), Ok(()))?;
    let error = monitor
        .finish::<()>(Err("capture".into()), Err("terminal".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("capture") && error.contains("terminal"));
    let ((), fence) =
        crate::recovery::runtime::dataset_authority::reads::history::Fence::capture(|| {
            monitor.observe(read)
        })?;
    drop(monitor);
    assert!(fs::write(&path, b"changed").is_err());
    fence.check()?;
    drop(fence);
    fs::write(&path, vec![8_u8; 1024 * 1024])?;
    assert!(Monitor::open(&descriptor).is_err());
    assert_ne!(common::binding(&path)?, descriptor);
    Ok(())
}

#[test]
fn postcheck_failure_rejects_and_preserves_the_first_error() {
    assert!(finish(Ok(()), Err("post".into())).is_err());
    let error = finish(Err("primary".into()), Err("post".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("primary") && error.contains("post"));
}
