use super::*;

#[test]
fn pacing_initializes_authority_with_only_absolute_login_budget_state() {
    let base = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&base).unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("runtime-pacing-")
        .tempdir_in(base)
        .unwrap();
    let root = fixture.path();
    fs::create_dir(root.join("config")).unwrap();
    fs::write(
        root.join("config/app.toml"),
        "[rate_limit]\ncapacity = 100\nwindow_secs = 60\napi_window_secs = 60\n",
    )
    .unwrap();
    fs::write(
        root.join("config/app.test.toml"),
        "[rate_limit.api_limits]\n\"POST /api/v1/auth/login\" = 5\n",
    )
    .unwrap();
    fs::create_dir(root.join("openapi")).unwrap();
    fs::write(
        root.join("openapi/openapi.json"),
        json!({"x-ryframe-api-prefix":{"value":"/api/v1"},
            "paths":{"/api/v1/auth/login":{"post":{"operationId":"post_auth_login"}}}})
        .to_string(),
    )
    .unwrap();
    let input = input(root);
    let authority =
        serde_json::to_value(crate::rate_limit::authority(root, None, &input.app_env).unwrap())
            .unwrap();
    let digest = configuration::hash(&authority).unwrap();
    let budget = root.join("budget/login-budget.json");
    let config = json!({
        "contract":{"pacing":{"authority_sha256":digest,
            "request_interval_ms":601,"sample_prepare_wait_ms":60250,
            "operation_intervals_ms":{"post_auth_login":12001}}},
        "bindings":{"pacing":{"login_budget_state":budget}}
    });
    let output = root.join("valid");
    pacing::Pacing::new(&config, &input, &output).unwrap();
    let receipt = |directory: &Path| -> Value {
        serde_json::from_slice(&fs::read(directory.join("pacing-authority.json")).unwrap()).unwrap()
    };
    let successful = receipt(&output);
    assert_eq!(successful["success"], true);
    assert_eq!(successful["failure"], Value::Null);
    assert_eq!(successful["authority"], authority);
    assert_eq!(successful["actual_sha256"], digest);
    assert_eq!(successful["expected_sha256"], digest);

    for (name, binding) in [
        (
            "legacy-python",
            json!({"login_budget_state":budget,"python":root.join("unused-python.exe")}),
        ),
        ("relative", json!({"login_budget_state":"relative.json"})),
        ("wrong-type", json!({"login_budget_state":42})),
    ] {
        let mut invalid = config.clone();
        invalid["bindings"]["pacing"] = binding;
        let output = root.join(name);
        let Err(error) = pacing::Pacing::new(&invalid, &input, &output) else {
            panic!("错误 pacing 绑定必须拒绝 {name}");
        };
        assert_eq!(error.category, "pacing_binding");
        let failed = receipt(&output);
        assert_eq!(failed["success"], false);
        assert_eq!(failed["failure"], "pacing_binding");
        assert_eq!(failed["authority"], Value::Null);
        assert_eq!(failed["actual_sha256"], Value::Null);
        assert!(!output.join("pacing-summary.json").exists());
    }
    assert!(!budget.parent().unwrap().exists());
}

#[test]
fn response_streams_keep_downloads_bounded_and_binary_media_strict() {
    asynchronous(async {
        crate::http_session::install_crypto_provider().unwrap();
        for (headers, bytes, binary, expected) in [
            (
                "Content-Type: application/octet-stream\r\n",
                20 * 1024 * 1024,
                false,
                Some(20 * 1024 * 1024),
            ),
            (
                "Content-Type: application/json\r\n",
                17 * 1024 * 1024,
                false,
                None,
            ),
            (
                "Content-Type: application/octet-stream\r\n",
                512 * 1024 + 1,
                true,
                None,
            ),
            ("Content-Type: application/JSON\r\n", 10, true, None),
        ] {
            let (address, _, worker) = server(vec![("200 OK", headers, "x".repeat(bytes))]);
            let response = reqwest::Client::new().get(address).send().await.unwrap();
            let result = request::read_response(response, binary).await;
            match expected {
                Some(bytes) => assert_eq!(result.unwrap()["bytes"], bytes),
                None => assert!(result.is_err()),
            }
            worker.join().unwrap();
        }
    });
}

#[test]
fn capacity_requires_the_exact_route_locale_id_and_error_envelope() {
    const HEADERS: &str = "Content-Type: application/json\r\nContent-Language: en-US\r\nRetry-After: 3\r\nX-Request-Id: 018f5a21-5678-7abc-8def-0123456789ab\r\n";
    const REPLAY: &str = "Content-Type: application/json\r\nContent-Language: en-US\r\nRetry-After: 3\r\nX-Idempotency-Replay: true\r\n";
    const BODY: &str = r#"{"code":429,"request_id":"018f5a21-5678-7abc-8def-0123456789ab","error_key":"rate_limited","details":null,"message":"Too many requests","data":null}"#;
    asynchronous(async {
        let id = uuid::Uuid::parse_str("018f5a21-5678-7abc-8def-0123456789ab").unwrap();
        let route = "/api/v1/system/posts";
        let name = "post_system_posts";
        for (op, path, headers, body, expected) in [
            (name, route, HEADERS, BODY.to_owned(), true),
            ("post_auth_login", route, HEADERS, BODY.to_owned(), false),
            (name, "/api/v1/auth/login", HEADERS, BODY.to_owned(), false),
            (name, route, REPLAY, BODY.to_owned(), false),
            (name, route, HEADERS, BODY.replace("9ab", "9ac"), false),
            (
                name,
                route,
                HEADERS,
                BODY.replace("Too many requests", "请求过于频繁"),
                false,
            ),
            (
                name,
                route,
                HEADERS,
                BODY.replace("rate_limited", "unknown"),
                false,
            ),
            (
                name,
                route,
                HEADERS,
                BODY.replacen('{', r#"{"code":429,"#, 1),
                false,
            ),
            (name, route, HEADERS, " ".repeat(513) + BODY, false),
            (
                name,
                route,
                HEADERS,
                "请求过于频繁，请稍后再试".to_owned(),
                false,
            ),
        ] {
            let (address, _, worker) = server(vec![("429 Too Many Requests", headers, body)]);
            let response = reqwest::Client::new()
                .post(format!("{address}{path}"))
                .send()
                .await
                .unwrap();
            let operation = json!({"method":"POST","path":path});
            assert_eq!(
                request::middleware_limit(response, op, &operation, id).await,
                expected
            );
            worker.join().unwrap();
        }
    });
}

#[test]
fn capacity_distinguishes_middleware_rejection_from_unverified_http_429() {
    const JSON: &str = "Content-Type: application/json\r\n";
    const LIMIT: &str = "Content-Type: application/json\r\nContent-Language: zh-CN\r\nRetry-After: 3\r\nX-Request-Id: 018f5a21-5678-7abc-8def-0123456789ab\r\n";
    let ok = ("200 OK", JSON, r#"{"code":200}"#);
    let (address, _, worker) = server(vec![
        ok,
        (
            "200 OK",
            JSON,
            r#"{"code":200,"data":{"access_token":"fixture"}}"#,
        ),
        ok,
        (
            "429 Too Many Requests",
            LIMIT,
            r#"{"code":429,"message":"请求过于频繁","data":null,"request_id":"018f5a21-5678-7abc-8def-0123456789ab","error_key":"rate_limited","details":null}"#,
        ),
        ("429 Too Many Requests", LIMIT, "private-error-detail"),
        ok,
        ("204 No Content", JSON, ""),
    ]);
    asynchronous(async {
        let base = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&base).unwrap();
        let output = tempfile::tempdir_in(base).unwrap();
        let measured = measure_http_fixture(address, output.path()).await;
        assert_eq!(
            (
                measured.completed_cycles,
                measured.failed_cycles,
                measured.session_failures
            ),
            (1, 2, 0)
        );
        let metric = &measured.scenarios["list"];
        assert_eq!(metric["http_429"], 2);
        assert_eq!(metric["business_limits"], 1);
        let rows = fs::read_to_string(output.path().join("cycles.jsonl")).unwrap();
        assert!(!rows.contains("private-error-detail"));
        assert_eq!(rows.matches("middleware_limit").count(), 1);
        assert_eq!(rows.matches("http_status").count(), 1);
    });
    worker.join().unwrap();
}

#[test]
fn capacity_counters_follow_the_api_role_and_capture_both_endpoints() {
    asynchronous(async {
        let api = |n: u64| {
            format!(
                "{}ryframe_rate_limit_rejections_total{{scope=\"tenant\"}} {n}\n",
                service(1.0, 10.0, 50.0)
            )
        };
        let pair = |a: String, b: String| server(vec![("200 OK", "", a), ("200 OK", "", b)]);
        let (url, _, api_thread) = pair(api(3), api(5));
        let (worker, _, worker_thread) = pair(api(8), api(99));
        let (db, _, db_thread) = pair(database("1"), database("3"));
        let config = json!({"bindings":{"metrics_urls":{"worker":worker,"api":url},"database_metrics_urls":[db]}});
        let observer = telemetry::Observer::start(&config, process::Cancellation::default(), true)
            .await
            .unwrap();
        let (resource, limits) = observer.stop().await.unwrap();
        assert_eq!(resource["collector_failures"], 0);
        assert_eq!(limits.evidence(2).unwrap()["delta"]["tenant"], 2);
        assert!(limits.evidence(1).is_err());
        for thread in [api_thread, worker_thread, db_thread] {
            thread.join().unwrap();
        }
    });
}

#[test]
fn first_metric_failure_stops_before_dispatching_the_workload() {
    asynchronous(async {
        let base = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&base).unwrap();
        let fixture = tempfile::tempdir_in(base).unwrap();
        let root = fixture.path();
        fs::create_dir(root.join("openapi")).unwrap();
        fs::write(
            root.join("openapi/openapi.json"),
            json!({"x-ryframe-api-prefix":{"value":"/api/v1"},"paths":{
                "/csrf":{"get":{"operationId":"get_auth_csrf"}},
                "/login":{"post":{"operationId":"post_auth_login"}},
                "/logout":{"post":{"operationId":"post_auth_logout"}},
                "/api/v1/system/posts":{"get":{"operationId":"get_system_posts"}}
            }})
            .to_string(),
        )
        .unwrap();
        let mut input = input(root);
        let service_metrics = service(1.0, 10.0, 50.0);
        let bad_limit = format!(
            "{service_metrics}ryframe_rate_limit_rejections_total{{scope=\"tenant\"}} -1\n"
        );
        for (role, malformed, capacity, category) in [
            ("api", String::new(), false, "telemetry_metric"),
            ("worker", String::new(), false, "telemetry_metric"),
            ("db", database("1.5"), false, "database_metric_count"),
            ("limits", bad_limit, true, "limit_metric_value"),
        ] {
            let directory = root.join(role);
            fs::create_dir(&directory).unwrap();
            let sink = TcpListener::bind("127.0.0.1:0").unwrap();
            sink.set_nonblocking(true).unwrap();
            let mut metrics = [
                service_metrics.clone(),
                service_metrics.clone(),
                database("1"),
            ];
            metrics[match role {
                "worker" => 1,
                "db" => 2,
                _ => 0,
            }] = malformed;
            let [(api, _, a), (worker, _, w), (db, _, d)] =
                metrics.map(|body| server(vec![("200 OK", "", body)]));
            input.capacity = capacity;
            input.concurrency = if capacity { 50 } else { 10 };
            let mut config = pool(input.concurrency);
            config["contract"]["cycles"] = json!(1);
            config["contract"]["timeout_ms"] = json!(1000);
            config["contract"]["workloads"]["api"][0]["steps"] =
                json!([{"operation":"get_system_posts"}]);
            config["bindings"]["api_url"] = json!(format!("http://{}", sink.local_addr().unwrap()));
            config["bindings"]["metrics_urls"] = json!({"api":api,"worker":worker});
            config["bindings"]["database_metrics_urls"] = json!([db]);
            let mut pacing = pacer(&directory);
            let result = measure(
                &config,
                &input,
                &directory,
                &mut pacing,
                &process::Cancellation::default(),
            )
            .await;
            pacing.close().unwrap();
            assert_eq!(result.unwrap_err().category, category, "{role}");
            assert_eq!(
                sink.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            let summary: Value =
                serde_json::from_slice(&fs::read(directory.join("pacing-summary.json")).unwrap())
                    .unwrap();
            assert_eq!(summary["measurement"], json!({}));
            assert!(!directory.join("cycles.jsonl").exists());
            for thread in [a, w, d] {
                thread.join().unwrap();
            }
        }
    });
}

#[test]
fn a_failed_periodic_read_still_collects_the_terminal_image() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{Notify, oneshot};

    asynchronous(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new()
            .route(
                "/service",
                axum::routing::get(|| async { service(1.0, 10.0, 50.0) }),
            )
            .route(
                "/db",
                axum::routing::get({
                    let arrived = arrived.clone();
                    let release = release.clone();
                    let calls = calls.clone();
                    move || {
                        let arrived = arrived.clone();
                        let release = release.clone();
                        let index = calls.fetch_add(1, Ordering::SeqCst);
                        async move {
                            match index {
                                0 => database("7"),
                                1 => {
                                    arrived.notify_one();
                                    release.notified().await;
                                    database("1.5")
                                }
                                _ => database("11"),
                            }
                        }
                    }
                }),
            );
        let (shutdown, finish) = oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move { finish.await.unwrap() })
                .await
                .unwrap();
        });
        let config = json!({"bindings":{"metrics_urls":{"api":format!("{address}/service"),"worker":format!("{address}/service")},
            "database_metrics_urls":[format!("{address}/db")]}});
        let observer = telemetry::Observer::start(&config, process::Cancellation::default(), false)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), arrived.notified())
            .await
            .unwrap();
        // 当前线程运行时在下一次让出执行权前已经设置了停止标志。
        release.notify_one();
        let (metrics, _) = observer.stop().await.unwrap();
        shutdown.send(()).unwrap();
        server.await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(metrics["collector_failures"], 1);
        assert_eq!(metrics["peak_database_connections"], 11.0);
        assert_eq!(metrics["peak_resident_memory_bytes"], 100.0);
    });
}

#[test]
fn devex_http_request_evidence_correlates_only_safe_response_metadata() {
    const ID: &str = "018f5a21-5678-7abc-8def-0123456789ab";
    const ERROR_ID: &str = "018f5a21-5678-7abc-9def-0123456789ac";
    const JSON: &str = "Content-Type: application/json\r\n";
    for login_success in [true, false] {
        let mut replies = vec![(
            "200 OK",
            "Content-Type: application/json\r\nX-Request-Id: 018f5a21-5678-7abc-8def-0123456789ab\r\n",
            r#"{"code":200}"#,
        )];
        let mut expected = vec![("get_auth_csrf", Some(200), Some(ID))];
        let denied = (
            "403 Forbidden",
            "Content-Type: application/json\r\nX-Request-Id: 018f5a21-5678-7abc-9def-0123456789ac\r\n",
            r#"{"detail":"private-response-body"}"#,
        );
        if login_success {
            replies.extend([
                ("200 OK", JSON, r#"{"code":200,"data":{"access_token":"private-access-token"}}"#),
                (
                    "200 OK",
                    "Content-Type: application/json\r\nX-Request-Id: private-response-header\r\n",
                    "private-invalid-json",
                ),
                denied,
                ("invalid", JSON, ""),
                (
                    "200 OK",
                    "Content-Type: application/json\r\nX-Request-Id: 018f5a21-5678-7abc-8def-0123456789ab\r\nX-Request-Id: 018f5a21-5678-7abc-8def-0123456789ab\r\n",
                    r#"{"code":200}"#,
                ),
                (
                    "204 No Content",
                    "X-Request-Id: 018F5A21-5678-7ABC-8DEF-0123456789AB\r\n",
                    "",
                ),
            ]);
            expected.extend([
                ("post_auth_login", Some(200), None),
                ("get_system_posts", Some(200), None),
                ("get_system_posts", Some(403), Some(ERROR_ID)),
                ("get_system_posts", None, None),
                ("get_auth_csrf", Some(200), None),
                ("post_auth_logout", Some(204), None),
            ]);
        } else {
            replies.push(denied);
            expected.push(("post_auth_login", Some(403), Some(ERROR_ID)));
        }
        let (address, calls, server_thread) = server(replies);
        asynchronous(async {
            let base = crate::workspace::root_dir().join(".local-tests");
            fs::create_dir_all(&base).unwrap();
            let output = tempfile::Builder::new()
                .prefix("devex-http-evidence-")
                .tempdir_in(base)
                .unwrap();
            let measured = measure_http_fixture(address, output.path()).await;
            assert_eq!(measured.network_requests, expected.len() as u64);
            assert_eq!(calls.lock().unwrap().len(), expected.len());
            assert_eq!(measured.completed_cycles, 0);
            assert_eq!(measured.failed_cycles, 3);
            assert_eq!(measured.session_failures, u64::from(!login_success));
            let evidence = fs::read_to_string(output.path().join("http-requests.jsonl")).unwrap();
            assert!(!evidence.contains("private-"));
            assert!(!evidence.contains("file-only-fixture"));
            assert_eq!(evidence.lines().count(), expected.len());
            for (index, (line, (operation, status, id))) in
                evidence.lines().zip(expected).enumerate()
            {
                let row: Value = serde_json::from_str(line).unwrap();
                assert_eq!(row.as_object().unwrap().len(), 7);
                assert_eq!(row["scenario"], "list");
                assert_eq!(row["worker"], 0);
                assert_eq!(row["sequence"], index + 1);
                assert_eq!(row["operation"], operation);
                assert_eq!(row["status"], json!(status));
                assert_eq!(row["request_id"], json!(id));
                assert!(
                    row["duration_ms"]
                        .as_f64()
                        .is_some_and(|value| value >= 0.0)
                );
            }
        });
        server_thread.join().unwrap();
    }
}

async fn measure_http_fixture(address: String, directory: &Path) -> load::Measurement {
    let mut config = pool(1);
    config["contract"]["cycles"] = json!(3);
    config["contract"]["timeout_ms"] = json!(1000);
    config["bindings"]["api_url"] = json!(address);
    config["contract"]["workloads"]["api"][0]["steps"] = json!([{"operation":"get_system_posts"}]);
    let catalog = BTreeMap::from([
        (
            "get_auth_csrf".into(),
            json!({"method":"GET","path":"/csrf"}),
        ),
        (
            "post_auth_login".into(),
            json!({"method":"POST","path":"/login"}),
        ),
        (
            "post_auth_logout".into(),
            json!({"method":"POST","path":"/logout"}),
        ),
        (
            "get_system_posts".into(),
            json!({"method":"GET","path":"/api/v1/system/posts"}),
        ),
    ]);
    let mut input = input(directory);
    input.concurrency = 1;
    let pacing = pacer(directory);
    let cancel = process::Cancellation::default();
    let mut measured = load::run(&config, &catalog, &input, directory, None, &pacing, &cancel)
        .await
        .unwrap();
    assert!(!directory.join("http-requests.jsonl").exists());
    measured
        .finalize(&config, directory, &cancel)
        .await
        .unwrap();
    measured
}

#[test]
fn import_manifest_rejects_duplicate_escaped_foreign_and_changed_samples() {
    use crate::devex::import_samples::{
        ImportSampleManifest, ManifestFile, PerformanceRequest, model, model_sha256,
        performance_username,
    };
    let temp = tempfile::tempdir().unwrap();
    let namespace = "a".repeat(20);
    let content = b"fixture";
    fs::write(temp.path().join("0-0.xlsx"), content).unwrap();
    let request = PerformanceRequest {
        template: temp.path().join("template.xlsx"),
        template_sha256: "b".repeat(64),
        model_sha256: model_sha256().unwrap(),
        directory: temp.path().into(),
        namespace: namespace.clone(),
        concurrency: 1,
        cycles: 1,
    };
    let manifest = ImportSampleManifest {
        format_version: 1,
        namespace: namespace.clone(),
        template_sha256: request.template_sha256.clone(),
        model: model(),
        model_sha256: request.model_sha256.clone(),
        concurrency: 1,
        cycles: 1,
        files: vec![ManifestFile {
            sample: "0:0".into(),
            filename: "0-0.xlsx".into(),
            username: performance_username(&namespace, 0, 0),
            sha256: artifacts::sha(content),
        }],
    };
    let reader = imports::Samples::verify(temp.path(), &manifest, &request).unwrap();
    assert_eq!(reader.read("0:0").unwrap(), content);
    assert!(reader.read("1:0").is_err());
    let mut invalid = manifest.clone();
    invalid.namespace = "c".repeat(20);
    assert!(imports::Samples::verify(temp.path(), &invalid, &request).is_err());
    let mut invalid = manifest.clone();
    invalid.files[0].filename = "../outside.xlsx".into();
    assert!(imports::Samples::verify(temp.path(), &invalid, &request).is_err());
    let mut invalid = manifest;
    invalid.files.push(invalid.files[0].clone());
    assert!(imports::Samples::verify(temp.path(), &invalid, &request).is_err());
    fs::write(temp.path().join("0-0.xlsx"), b"changed").unwrap();
    assert!(reader.read("0:0").is_err());
}

#[test]
fn source_descriptors_and_runner_identity_are_mandatory_before_any_process() {
    let temp = tempfile::tempdir().unwrap();
    let input = input(temp.path());
    let mut config = pool(10);
    let descriptor =
        json!({"path":temp.path().join("receipt.json"),"bytes":1,"sha256":"a".repeat(64)});
    config["contract"]["environment_sha256"] = json!("b".repeat(64));
    config["bindings"]["source_fingerprints"] = json!(input.source_fingerprints);
    config["bindings"]["provenance"] = json!({"runtime_receipt":descriptor,"target_plan":descriptor,
        "runtime_registration":descriptor,"runtime_launch":descriptor,"environment_document":temp.path().join("environment.json")});
    assert!(provenance::specification(&config, &input).is_ok());
    let specification = provenance::specification(&config, &input).unwrap();
    assert!(specification.get("native_tool").is_none());
    for field in [
        "runtime_receipt",
        "target_plan",
        "runtime_registration",
        "runtime_launch",
    ] {
        let mut invalid = config.clone();
        invalid["bindings"]["provenance"][field]["sha256"] = json!("bad");
        assert!(provenance::specification(&invalid, &input).is_err());
    }
    config["bindings"]["source_fingerprints"]["runner_frontend"] =
        json!(format!("sha256:{}", "f".repeat(64)));
    assert!(provenance::specification(&config, &input).is_err());
}

#[test]
fn task_client_uses_managed_plaintext_options_without_password_argv_or_environment() {
    let temp = tempfile::tempdir().unwrap();
    let executable = temp
        .path()
        .join(if cfg!(windows) { "mysql.exe" } else { "mysql" });
    let header: &[u8] = if cfg!(windows) {
        b"MZ\0\0"
    } else if cfg!(target_os = "linux") {
        b"\x7fELF"
    } else {
        &[0xfe, 0xed, 0xfa, 0xcf]
    };
    fs::write(&executable, header).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let binding = json!({"control":{"host":"127.0.0.1","port":3307,"database":"ryframe_native_fixture","username":"fixture","password":"file-secret-quote\"-slash\\-line\n","tls_mode":"required"},
        "mysql_client":executable,"server_uuid":"baf03c60-671c-47f1-8504-d55640cc108e"});
    let (command, options) = mysql::command(&binding).unwrap();
    let arguments = command
        .get_args()
        .map(|value| value.to_string_lossy())
        .collect::<Vec<_>>();
    assert!(arguments[0].starts_with("--defaults-extra-file="));
    assert!(arguments.iter().all(|value| !value.contains("file-secret")));
    assert!(command.get_envs().all(|(_, value)| {
        value.is_none_or(|value| !value.to_string_lossy().contains("file-secret"))
    }));
    let content = fs::read_to_string(options.path()).unwrap();
    assert!(content.contains("password=\"file-secret-quote\\\"-slash\\\\-line\\n\""));
    let path = options.path().to_owned();
    drop(options);
    assert!(!path.exists());
    let mut invalid = binding;
    invalid["control"]
        .as_object_mut()
        .unwrap()
        .remove("password");
    invalid["control"]["password_env"] = json!("OLD_SECRET");
    assert!(mysql::command(&invalid).is_err());
}

#[test]
fn job_artifact_binding_is_explicit_and_rejects_a_different_controller() {
    let temp = tempfile::tempdir().unwrap();
    let mut input = input(temp.path());
    let config = json!({"contract":{"workloads":{"api":[{"job":{"kind":"export"}}]}}});
    let mut invalid = input.native_tool.clone();
    invalid.sha256 = "0".repeat(64);
    input.native_tool = invalid;
    let error = jobs::ArtifactGuard::before(&config, &input, temp.path())
        .err()
        .unwrap();
    assert_eq!(error.category, "native_tool_binding");
    assert!(!temp.path().join("native-tool-before.json").exists());
    input.native_tool = super::super::super::job_evidence::artifact::current_binding().unwrap();
    let mut guard = jobs::ArtifactGuard::before(&config, &input, temp.path()).unwrap();
    guard.after().unwrap();
    let before: Value =
        serde_json::from_slice(&fs::read(temp.path().join("native-tool-before.json")).unwrap())
            .unwrap();
    let after: Value =
        serde_json::from_slice(&fs::read(temp.path().join("native-tool-after.json")).unwrap())
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(before, json!(input.native_tool));
}
