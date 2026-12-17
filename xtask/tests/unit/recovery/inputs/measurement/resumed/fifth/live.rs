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
    fs::write(&path, vec![7_u8; 8 * 1024 * 1024])?;
    let coordinator = root.path().join("supervisor.exe");
    let program = root.path().join("redis-server.exe");
    let library = root.path().join("dep.dll");
    fs::write(&coordinator, b"generation-five")?;
    fs::write(&program, b"service")?;
    fs::write(&library, b"library")?;
    let signed = common::binding(&coordinator)?;
    let package = json!({"platform":"windows","path":program.to_string_lossy().replace('\\',"/"),
        "version":"Redis server v=7.4.11 bits=64","sha256":common::binding(&program)?["sha256"],
        "dlls":{"dep.dll":common::binding(&library)?["sha256"]}});
    let launch = json!({"coordinator":signed,"output":root.path(),"request":{"tool":package}});
    let runtime = json!({"output":root.path(),"supervisor":{"executable":signed["path"]},
        "process":{"executable":program},"redis":{"tool":package,"executable":package["path"]}});
    fs::write(&other, b"before")?;
    let descriptor = common::binding(&path)?;
    let mut changed = descriptor.clone();
    changed["bytes"] = json!(1);
    assert!(Monitor::open(&changed, &launch, &runtime).is_err());
    for pointer in [
        "/supervisor/executable",
        "/output",
        "/process/executable",
        "/redis/tool/version",
        "/redis/executable",
    ] {
        let mut wrong = runtime.clone();
        *wrong.pointer_mut(pointer).unwrap() = json!("changed");
        assert!(
            Monitor::open(&descriptor, &launch, &wrong).is_err(),
            "{pointer}"
        );
    }
    let monitor = Monitor::open(&descriptor, &launch, &runtime)?;
    for file in [&coordinator, &program, &library] {
        assert!(fs::write(file, b"changed").is_err());
    }
    let projection = (json!({"review":{"sha256":"original"}}), service().1);
    monitor.verify_projection(&projection, || Ok(projection.clone()))?;
    for first in [true, false] {
        let mut drift = projection.clone();
        if first {
            drift.0["review"]["sha256"] = json!("private-value");
        } else {
            drift.1["requests"]["redis"]["configuration"]["sha256"] = json!("private-value");
        }
        let error = monitor
            .verify_projection(&projection, || Ok(drift))
            .unwrap_err()
            .to_string();
        assert!(error.contains(if first {
            "服务上下文"
        } else {
            "服务登记"
        }));
        assert!(!error.contains("private-value"));
    }
    assert!(
        monitor
            .verify_projection(&projection, || Err("projection failure".into()))
            .unwrap_err()
            .to_string()
            .contains("projection failure")
    );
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
    monitor.observe(|| {
        for _ in 0..15 {
            read()?;
        }
        Ok(())
    })?;
    eprintln!(
        "监督器 8 MiB 同一守卫共 15 次，原路径 {full:?}，持有原件 {:?}",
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
    fs::write(&library, b"changed")?;
    assert!(Monitor::open(&descriptor, &launch, &runtime).is_err());
    fs::write(&library, b"library")?;
    fs::write(&path, vec![8_u8; 8 * 1024 * 1024])?;
    assert!(Monitor::open(&descriptor, &launch, &runtime).is_err());
    assert_ne!(common::binding(&path)?, descriptor);
    Ok(())
}

#[cfg(windows)]
#[test]
fn runtime_services_require_the_same_lock_and_live_pair_even_on_failure() {
    use std::cell::Cell;
    for fault in [
        "before",
        "configuration",
        "offline",
        "after",
        "both",
        "none",
    ] {
        let (bound, mut current) = service();
        if fault == "configuration" {
            current["requests"]["redis"]["port"] = json!(12002);
        }
        let checks = Cell::new(0);
        let calls = Cell::new(0);
        let guard = || -> Result<()> {
            checks.set(checks.get() + 1);
            if matches!((fault, checks.get()), ("before", 1) | ("after" | "both", 2)) {
                return Err("owner drift".into());
            }
            Ok(())
        };
        let result = checked_runtime(&guard, || {
            calls.set(calls.get() + 1);
            bound.requests(&current)?;
            if matches!(fault, "offline" | "both") {
                return Err("offline".into());
            }
            Ok(())
        });
        assert_eq!(result.is_ok(), fault == "none", "{fault}");
        assert_eq!(checks.get(), 2);
        assert_eq!(calls.get(), i32::from(fault != "before"));
        if fault == "both" {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("offline") && error.contains("owner drift"));
        }
    }
}

#[test]
fn postcheck_failure_rejects_and_preserves_the_first_error() {
    assert!(finish(Ok(()), Err("post".into())).is_err());
    let error = finish(Err("primary".into()), Err("post".into()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("primary") && error.contains("post"));
}
