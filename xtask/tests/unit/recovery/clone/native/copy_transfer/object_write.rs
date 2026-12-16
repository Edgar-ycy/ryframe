use super::*;
use std::{
    cell::Cell,
    io,
    net::{Ipv4Addr, Shutdown, TcpListener},
    path::PathBuf,
    sync::mpsc,
    thread,
    time::Duration,
};

use crate::recovery::clone::native::copy_ledger::{
    self,
    session::{Mode, tests::Fixture as LedgerFixture},
};

const ENDPOINT: &str = "http://127.0.0.1:9473";
const GENERATION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECRET: &str = "TEST_SECRET_MUST_NOT_APPEAR";
const PAYLOAD: &[u8] = b"bound original bytes";
const CHANGED_PAYLOAD: &[u8] = b"Bound original bytes";

struct Fixture {
    _temp: tempfile::TempDir,
    backend: PathBuf,
    artifacts: PathBuf,
    output: PathBuf,
    endpoint: String,
    configuration: Value,
    item: Value,
}

impl Fixture {
    fn new() -> Self {
        Self::with_endpoint(ENDPOINT)
    }

    fn with_endpoint(endpoint: &str) -> Self {
        let managed = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&managed).unwrap();
        let temp = tempfile::tempdir_in(&managed).unwrap();
        let backend = crate::recovery::fixture_control::portable_path(
            &fs::canonicalize(temp.path()).unwrap(),
        );
        let local = backend.join(".local-tests");
        let config = local.join("config");
        let artifacts = local.join("export");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir(&artifacts).unwrap();
        fs::write(config.join("app.test.toml"), format!(
            "[object_storage]\nendpoint = \"{endpoint}\"\nregion = \"us-east-1\"\naccess_key = \"test-access\"\nsecret_key = \"{SECRET}\"\n"
        )).unwrap();
        let configuration =
            s3::app_configuration::configuration_value(&backend, &config, "test").unwrap();
        let file = artifacts.join("payload.bin");
        fs::write(&file, PAYLOAD).unwrap();
        let artifact = digest::file(&file).unwrap();
        let item = json!({
            "bucket":"uploads", "source_key":"source-scope/item", "target_key":"target-scope/item",
            "artifact":{"file":"payload.bin","bytes":artifact.bytes,"sha256":artifact.sha256},
            "metadata":{"CacheControl":null,"ContentDisposition":null,"ContentEncoding":null,
                "ContentLanguage":null,"ContentType":"application/octet-stream","Expires":null,
                "WebsiteRedirectLocation":null,"Metadata":{}}
        });
        let work = local.join("copy-work");
        fs::create_dir(&work).unwrap();
        let output = work.join("object-write");
        Self {
            _temp: temp,
            backend,
            artifacts,
            output,
            endpoint: endpoint.to_owned(),
            configuration,
            item,
        }
    }

    fn spec(&self) -> Create<'_> {
        Create {
            backend: &self.backend,
            configuration_root: &self.backend,
            artifact_root: &self.artifacts,
            work: self.output.parent().unwrap(),
            directory: &self.output,
            object: TargetObject {
                scope: "target-scope",
                endpoint: &self.endpoint,
                item: &self.item,
            },
            configuration: &self.configuration,
            generation: GENERATION,
            step: "object-first",
        }
    }

    fn artifact(&self) -> input::ArtifactBinding {
        input::bound_file(&self.artifacts, &self.item["artifact"]).unwrap()
    }

    fn diagnostic(&self) -> Value {
        document::read(&self.output.join("diagnostic.json")).unwrap()
    }
}

fn with_loopback(test: impl FnOnce(&Fixture)) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let fixture = Fixture::with_endpoint(&format!("http://{}", listener.local_addr().unwrap()));
    thread::scope(|scope| {
        let (done, finished) = mpsc::channel::<()>();
        let observer = scope.spawn(move || {
            let mut connections = 0;
            let mut draining = false;
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        connections += 1;
                        // 若回归导致请求发出，立即结束连接，避免等待客户端超时。
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if draining {
                            return connections;
                        }
                        draining = finished.recv_timeout(Duration::from_millis(5))
                            == Err(mpsc::RecvTimeoutError::Disconnected);
                    }
                    Err(error) => panic!("无法观察回环连接：{error}"),
                }
            }
        });
        test(&fixture);
        drop(done);
        assert_eq!(observer.join().unwrap(), 0);
    });
}

fn created() -> Value {
    json!({"status":"created_unverified","http_status":200,"remote_write_may_have_occurred":true,
        "automatic_retry_permitted":false,"response":{"ETag":"\"object\""}})
}

#[test]
fn records_pending_intent_before_put_and_requires_independent_observation() {
    let fixture = Fixture::new();
    let source = fixture.artifact();
    send_once(&fixture.spec(), &source, &|| Ok(()), |request| {
        assert_eq!(request.bucket, "uploads");
        assert_eq!(request.key, "target-scope/item");
        assert_eq!(request.source, fixture.artifacts.join("payload.bin"));
        assert_eq!(request.expected_sha256, source.digest.sha256);
        assert_eq!(fixture.diagnostic()["reason"], "write_result_not_recorded");
        let intent_path = fixture.output.join("intent.json");
        let intent = document::read(&intent_path).unwrap();
        assert_eq!(intent["step"], "object-first");
        assert_eq!(intent["generation_sha256"], GENERATION);
        assert!(!fs::read_to_string(intent_path).unwrap().contains(SECRET));
        Ok(created())
    })
    .unwrap();
    let diagnostic = fixture.diagnostic();
    assert_eq!(diagnostic["outcome"], "created_unverified");
    assert_eq!(diagnostic["reason"], "independent_observation_required");
    assert_eq!(
        diagnostic["response_sha256"],
        digest::plan_hash(&created()).unwrap()
    );
}

#[test]
fn conditional_http_without_independent_observation_leaves_one_unknown_copy_intent() {
    for (status, outcome, reason) in [
        (
            200,
            "created_unverified",
            "independent_observation_required",
        ),
        (409, "needs_reconciliation", "native_put_unconfirmed"),
        (412, "already_exists", "precondition_rejected"),
    ] {
        let response = if status == 200 {
            "HTTP/1.1 200 OK\r\nETag: \"created\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                .to_owned()
        } else {
            format!("HTTP/1.1 {status} Conflict\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        };
        let (endpoint, received, server) = s3::tests::put_server(response.into_bytes(), || {});
        let mut fixture = Fixture::with_endpoint(&endpoint);
        let copy = LedgerFixture::in_root(&fixture.backend, &json!({"target":true}));
        fixture.output = copy.copy.join("object-write");
        let binding = document::read(&copy.copy.join("session.json")).unwrap();
        let mut spec = fixture.spec();
        let generation = binding["generation_sha256"].as_str().unwrap();
        spec.generation = generation;
        let artifact = fixture.artifact();
        let (before, after) = images::object_pair(spec.generation, fixture.spec().object).unwrap();
        let published = Cell::new(false);
        let result = copy.run_with_publication(
            Mode::New,
            |session, _| {
                session.intent(spec.step, &before, &after, &artifact.digest.sha256)?;
                create(&spec, session, &|| Ok(()))?;
                // 真实条件 PUT 已成功，但尚未取得独立后像。
                Err::<(), _>("模拟对象后像采集失败".into())
            },
            |_| {
                published.set(true);
                Ok(())
            },
        );
        let request = received.recv_timeout(Duration::from_secs(10));
        server.join().unwrap();
        assert_conditional_request(&request.unwrap());
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert_eq!(
            result.unwrap_err().to_string(),
            if status == 200 {
                "模拟对象后像采集失败".to_owned()
            } else {
                let category = if status == 412 {
                    "对象已存在"
                } else {
                    "条件创建结果未确认"
                };
                format!(
                    "条件创建返回 {outcome}；条件创建请求；{category}；保持原 intent，必须显式核对"
                )
            }
        );
        assert!(!published.get());
        let diagnostic = fixture.diagnostic();
        assert_eq!(diagnostic["outcome"], outcome);
        assert_eq!(diagnostic["reason"], reason);
        assert_eq!(diagnostic["http_status"], status);
        assert_eq!(diagnostic["automatic_retry_permitted"], false);

        let ledger = copy.copy.join("ledger");
        let plan = binding["plan_sha256"].as_str().unwrap();
        let saved = copy_ledger::inspect(&copy.backend, &ledger, plan, spec.generation).unwrap();
        assert_eq!(saved["status"], "needs_reconciliation");
        assert!(saved["completed_at"].is_null());
        assert_eq!(saved["steps"].as_object().unwrap().len(), 1);
        let step = &saved["steps"][spec.step];
        assert_eq!(step["phase"], "unknown");
        assert_eq!(step["attempt"], 1);
        assert_eq!((&step["before"], &step["after"]), (&before, &after));
        assert_eq!(step["artifact_sha256"], artifact.digest.sha256);
        assert!(!copy.copy.join("result.json").exists());
        let files = [ledger.join("events.ndjson"), ledger.join("head.json")];
        let read = || files.each_ref().map(|file| fs::read(file).unwrap());
        let original = read();
        assert_eq!(
            copy_ledger::check_continuation(&copy.backend, &ledger, plan, generation, Mode::Resume)
                .unwrap_err()
                .to_string(),
            "原复制会话未正常关闭或有未知写入，必须先显式核对"
        );
        assert_eq!(read(), original);
        if status == 409 {
            resume_after_verified_absence(&fixture, &copy, generation).unwrap();
            assert_eq!(fixture.diagnostic(), diagnostic);
        }
    }
}

fn resume_after_verified_absence(
    fixture: &Fixture,
    copy: &LedgerFixture,
    generation: &str,
) -> Result<()> {
    let directory = copy.copy.join("object-resume");
    let spec = Create {
        generation,
        directory: &directory,
        ..fixture.spec()
    };
    let artifact = fixture.artifact();
    let (before, after) = images::object_pair(generation, fixture.spec().object)?;
    let observation = copy.copy.join("target-absent.json");
    document::write_new(
        &observation,
        &json!({
            "format_version":1, "status":"object_absent", "capture":null, "remote_writes":0,
            "resource":{"kind":"object","scope_id":spec.object.scope,"endpoint":spec.object.endpoint,
                "bucket":fixture.item["bucket"],"key":fixture.item["target_key"]}
        }),
    )?;
    let descriptor = common::binding(&observation)?;
    let observe = || {
        images::object_observed(
            generation,
            fixture.spec().object,
            images::ObjectObservation::Absent {
                receipt: &document::read(&observation)?,
                descriptor: &descriptor,
                raw_sha256: &digest::file(&observation)?.sha256,
            },
        )
    };
    let reconciled = copy.run(Mode::Reconcile, |session, _| {
        let observed = observe()?;
        assert_eq!(observed, before);
        assert_eq!(
            session.reconcile(spec.step, &observed)?,
            "reconciled_before"
        );
        Ok(())
    })?;
    assert_eq!(reconciled["steps"][spec.step]["attempt"], 1);
    assert!(!directory.exists());
    let sends = Cell::new(0);
    let resumed = copy.run(Mode::Resume, |session, _| {
        session.resume(spec.step, &observe()?)?;
        session.write_once(
            spec.step,
            &before,
            &after,
            &artifact.digest.sha256,
            |check| {
                send_once(&spec, &artifact, check, |request| {
                    sends.set(sends.get() + 1);
                    assert_eq!(request.bucket, "uploads");
                    assert_eq!(request.key, "target-scope/item");
                    assert_eq!(request.expected_sha256, artifact.digest.sha256);
                    Ok(created())
                })
            },
        )?;
        assert!(
            session
                .write_once::<()>(
                    spec.step,
                    &before,
                    &after,
                    &artifact.digest.sha256,
                    |_| panic!("同一续跑会话不得再次 PUT")
                )
                .is_err()
        );
        // 未采集独立后像，不能凭条件 PUT 回执确认成功。
        Ok(())
    })?;
    assert_eq!(sends.get(), 1);
    assert_eq!(resumed["steps"][spec.step]["attempt"], 2);
    assert_eq!(resumed["steps"][spec.step]["phase"], "unknown");
    assert!(!copy.copy.join("result.json").exists());
    Ok(())
}

fn assert_conditional_request(request: &[u8]) {
    let header_end = request
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let headers = std::str::from_utf8(&request[..header_end]).unwrap();
    assert_eq!(
        headers.lines().next(),
        Some("PUT /uploads/target-scope/item HTTP/1.1")
    );
    assert!(
        headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("if-none-match: *"))
    );
    assert_eq!(&request[header_end..], PAYLOAD);
}

#[test]
fn changed_payload_after_binding_stops_before_creating_intent() {
    with_loopback(|fixture| {
        let source = fixture.artifact();
        let payload = fixture.artifacts.join(&source.file);
        let checks = Cell::new(0);
        let check = || {
            checks.set(checks.get() + 1);
            fs::write(&payload, CHANGED_PAYLOAD)?;
            let changed = digest::file(&payload)?;
            assert_eq!(changed.bytes, source.digest.bytes);
            assert_ne!(changed.sha256, source.digest.sha256);
            Ok(())
        };
        let sends = Cell::new(0);
        let error = send_once(&fixture.spec(), &source, &check, |request| {
            sends.set(sends.get() + 1);
            s3::put_if_absent(request)
        })
        .unwrap_err();

        assert_eq!(error.to_string(), "原对象载荷在保护句柄建立前变化");
        assert_eq!(checks.get(), 1);
        assert_eq!(sends.get(), 0);
        assert_eq!(fs::read(&payload).unwrap(), CHANGED_PAYLOAD);
        assert!(!fixture.output.exists());
    });
}

#[cfg(any(windows, unix))]
#[test]
fn payload_change_at_final_check_preserves_intent_without_a_connection() {
    with_loopback(|fixture| {
        let source = fixture.artifact();
        let payload = fixture.artifacts.join(&source.file);
        let intent_path = fixture.output.join("intent.json");
        let original_intent = std::cell::OnceCell::new();
        let checks = Cell::new(0);
        let check = || {
            checks.set(checks.get() + 1);
            if checks.get() != 2 {
                return Ok(());
            }
            assert_eq!(fixture.diagnostic()["reason"], "write_result_not_recorded");
            original_intent.set(fs::read(&intent_path)?).unwrap();
            #[cfg(windows)]
            {
                let error = fs::write(&payload, CHANGED_PAYLOAD).unwrap_err();
                assert_eq!(error.raw_os_error(), Some(32));
                Err(error.into())
            }
            #[cfg(unix)]
            {
                fs::write(&payload, CHANGED_PAYLOAD)?;
                let changed = digest::file(&payload)?;
                assert_eq!(changed.bytes, source.digest.bytes);
                assert_ne!(changed.sha256, source.digest.sha256);
                Ok(())
            }
        };
        let sends = Cell::new(0);
        let error = send_once(&fixture.spec(), &source, &check, |request| {
            sends.set(sends.get() + 1);
            assert_eq!(request.expected_bytes, source.digest.bytes);
            assert_eq!(request.expected_sha256, source.digest.sha256);
            let result = s3::put_if_absent(request);
            #[cfg(unix)]
            assert_eq!(
                result.as_ref().unwrap_err().to_string(),
                "条件创建来源与计划字节数或 SHA256 不同；未执行写请求"
            );
            result
        })
        .unwrap_err();

        let diagnostic = fixture.diagnostic();
        assert_eq!(diagnostic["automatic_retry_permitted"], false);
        let intent = document::read(&intent_path).unwrap();
        assert_eq!(intent["expected"]["bytes"], source.digest.bytes);
        assert_eq!(intent["expected"]["sha256"], source.digest.sha256);
        assert_eq!(
            fs::read(&intent_path).unwrap(),
            original_intent.into_inner().unwrap()
        );
        #[cfg(windows)]
        {
            assert_eq!(
                error.to_string(),
                "发送前核验失败；现场与授权；文件共享冲突；未启动写请求"
            );
            assert_eq!(sends.get(), 0);
            assert_eq!(fs::read(&payload).unwrap(), PAYLOAD);
            assert_eq!(diagnostic["outcome"], "not_started");
            assert_eq!(diagnostic["reason"], "preconditions_changed");
            assert_eq!(diagnostic["remote_write_may_have_occurred"], false);
        }
        #[cfg(unix)]
        {
            assert_eq!(sends.get(), 1);
            assert_eq!(fs::read(&payload).unwrap(), CHANGED_PAYLOAD);
            assert_eq!(diagnostic["outcome"], "needs_reconciliation");
            assert_eq!(diagnostic["reason"], "post_write_binding_changed");
            assert_eq!(diagnostic["remote_write_may_have_occurred"], true);
            assert_eq!(
                error.to_string(),
                "条件创建返回 needs_reconciliation；发送后核验失败；载荷保护；未分类错误；条件创建请求；未分类错误；保持原 intent，必须显式核对"
            );
        }
    });
}

#[test]
fn changed_guard_before_send_and_during_send_have_distinct_receipts() {
    let first = Fixture::new();
    let calls = Cell::new(0);
    let check = || {
        let next = calls.get() + 1;
        calls.set(next);
        if next == 2 {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, SECRET).into())
        } else {
            Ok(())
        }
    };
    let error = send_once(&first.spec(), &first.artifact(), &check, |_| {
        panic!("前置证据变化时不能写")
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "发送前核验失败；现场与授权；访问被拒绝；未启动写请求"
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(first.diagnostic()["outcome"], "not_started");
    assert_eq!(first.diagnostic()["remote_write_may_have_occurred"], false);

    let second = Fixture::new();
    let changed = Cell::new(false);
    let check = || {
        if changed.get() {
            Err(SECRET.into())
        } else {
            Ok(())
        }
    };
    let error = send_once(&second.spec(), &second.artifact(), &check, |_| {
        changed.set(true);
        let mut response = created();
        response["response"]["ETag"] = json!(SECRET);
        Ok(response)
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "条件创建返回 needs_reconciliation；发送后核验失败；现场与授权；未分类错误；条件创建请求；创建响应待核验；保持原 intent，必须显式核对"
    );
    assert!(!second.diagnostic().to_string().contains(SECRET));
    assert_eq!(second.diagnostic()["outcome"], "needs_reconciliation");
    assert_eq!(second.diagnostic()["remote_write_may_have_occurred"], true);
    assert_eq!(second.diagnostic()["http_status"], 200);
}

#[test]
fn conflict_and_transport_failure_preserve_unknown_write_boundary_without_leaking_errors() {
    let first = Fixture::new();
    assert!(send_once(&first.spec(), &first.artifact(), &|| Ok(()), |_| {
        Ok(json!({"status":"already_exists","http_status":412,"remote_write_may_have_occurred":false}))
    }).is_err());
    assert_eq!(first.diagnostic()["outcome"], "already_exists");
    assert_eq!(first.diagnostic()["automatic_retry_permitted"], false);

    let second = Fixture::new();
    let error = send_once(&second.spec(), &second.artifact(), &|| Ok(()), |_| {
        Err(SECRET.into())
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "条件创建返回 needs_reconciliation；条件创建请求；未分类错误；保持原 intent，必须显式核对"
    );
    assert!(!error.to_string().contains(SECRET));
    assert_eq!(second.diagnostic()["outcome"], "needs_reconciliation");
    assert!(
        !fs::read_to_string(second.output.join("diagnostic.json"))
            .unwrap()
            .contains(SECRET)
    );
}

#[test]
fn failed_put_and_post_check_preserve_both_categories_without_retry() {
    let fixture = Fixture::new();
    let checks = Cell::new(0);
    let check = || {
        checks.set(checks.get() + 1);
        if checks.get() == 3 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, SECRET).into());
        }
        Ok(())
    };
    let error = send_once(&fixture.spec(), &fixture.artifact(), &check, |_| {
        assert_eq!(checks.get(), 2);
        Err(io::Error::new(io::ErrorKind::TimedOut, SECRET).into())
    })
    .unwrap_err();
    assert_eq!(checks.get(), 3);
    assert_eq!(
        error.to_string(),
        "条件创建返回 needs_reconciliation；发送后核验失败；现场与授权；数据无效；条件创建请求；操作超时；保持原 intent，必须显式核对"
    );
    assert_eq!(
        fixture.diagnostic(),
        evidence("needs_reconciliation", "post_write_binding_changed", true)
    );
}

#[test]
fn changed_diagnostic_does_not_hide_request_failure_or_expose_private_fields() {
    let fixture = Fixture::new();
    let diagnostic = fixture.output.join("diagnostic.json");
    let error = send_once(&fixture.spec(), &fixture.artifact(), &|| Ok(()), |_| {
        fs::write(&diagnostic, SECRET)?;
        Ok(json!({"status":"needs_reconciliation","reason":SECRET,"response":SECRET,"remote_write_may_have_occurred":true}))
    }).unwrap_err();
    assert_eq!(
        error.to_string(),
        "条件创建返回 needs_reconciliation；条件创建请求；条件创建结果未确认；保持原 intent，必须显式核对；条件创建诊断发布失败：条件创建诊断已变化；保留原现场，不发布替代结果"
    );
    assert_eq!(fs::read_to_string(&diagnostic).unwrap(), SECRET);
    assert!(fixture.output.join("intent.json").is_file());
}
