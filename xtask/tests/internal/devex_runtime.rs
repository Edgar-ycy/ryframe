use super::cli::{CheckCommand, Command, parse};
use super::devex::{CacheState, DevexCommand, DevexSuite, comparison_checks, distribution};
use super::devex::{DevexRunOptions, require_runtime_frontend_layout};
use super::devex_acceptance_tests::summary;
use serde_json::json;
use std::{fs, path::Path};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

#[test]
fn public_perf_plan_resolves_to_the_actual_runtime_driver() {
    let cli = parse(strings(&[
        "check",
        "perf",
        "run",
        "--suite",
        "runtime-api",
        "--variant",
        "10",
        "--runs",
        "6",
        "--cache",
        "warm",
    ]))
    .unwrap();
    let Command::Check(CheckCommand::Perf(DevexCommand::Run(options, None))) = cli.command else {
        panic!("应解析为 DevEx runtime run");
    };
    let definition = options.suite.definition(&options.variant).unwrap();
    assert_eq!(definition.steps.len(), 1);
    let step = &definition.steps[0];
    assert_eq!(step.program, "__devex-runtime");
    assert_eq!(step.args[0], "--suite");
    assert!(
        step.args
            .windows(2)
            .any(|pair| { pair == ["--runner-frontend", "{runner-frontend}"] })
    );

    assert!(definition.environment.is_empty());
}

#[test]
fn source_backend_only_selects_an_absolute_path_for_single_runtime_suites() {
    let source = std::env::current_dir().unwrap();
    let absolute = source.to_str().unwrap();
    for (suite, variant) in [
        ("runtime-homepage", "default"),
        ("runtime-api", "10"),
        ("runtime-jobs", "50"),
        ("runtime-tenants", "100"),
    ] {
        let cli = parse(strings(&[
            "check",
            "perf",
            "run",
            "--suite",
            suite,
            "--variant",
            variant,
            "--runs",
            "6",
            "--cache",
            "warm",
            "--source-backend",
            absolute,
        ]))
        .unwrap();
        let Command::Check(CheckCommand::Perf(DevexCommand::Run(options, source_backend))) =
            cli.command
        else {
            panic!("应解析为单侧运行测量");
        };
        assert_eq!(options.suite.as_str(), suite);
        assert_eq!(source_backend.as_deref(), Some(source.as_path()));
    }
    for (operation, suite, variant, path) in [
        ("run", "runtime-api", "10", "relative"),
        ("run", "cargo-dev-save", "config-only", absolute),
        ("paired", "runtime-api", "10", absolute),
    ] {
        let mut args = strings(&["check", "perf", operation]);
        if operation == "paired" {
            args.extend(strings(&[
                "--base-backend",
                absolute,
                "--candidate-backend",
                absolute,
            ]));
        }
        args.extend(strings(&[
            "--suite",
            suite,
            "--variant",
            variant,
            "--runs",
            "6",
            "--cache",
            "warm",
            "--source-backend",
            path,
        ]));
        let error = parse(args).unwrap_err().to_string();
        assert!(error.contains("--source-backend"), "{error}");
    }
}

#[test]
fn stable_b0_paired_runtime_plan_binds_both_products_and_the_shared_runner_argument() {
    let cli = parse(strings(&[
        "check",
        "perf",
        "paired",
        "--base-backend",
        "D:/worktrees/b0-adapter",
        "--candidate-backend",
        "D:/worktrees/b1-backend",
        "--base-frontend",
        "D:/worktrees/b0-frontend",
        "--candidate-frontend",
        "D:/worktrees/b1-frontend",
        "--baseline-contract",
        "legacy-stable-readiness-b0-v1",
        "--suite",
        "runtime-api",
        "--variant",
        "10",
        "--runs",
        "6",
        "--cache",
        "warm",
    ]))
    .unwrap();
    let Command::Check(CheckCommand::Perf(DevexCommand::Paired(options))) = cli.command else {
        panic!("应解析为 stable-readiness B0/B1 runtime paired");
    };
    assert_eq!(
        options.baseline_backend,
        Path::new("D:/worktrees/b0-adapter")
    );
    assert_eq!(
        options.baseline_frontend.as_deref(),
        Some(Path::new("D:/worktrees/b0-frontend"))
    );
    assert_eq!(
        options.candidate_frontend.as_deref(),
        Some(Path::new("D:/worktrees/b1-frontend"))
    );
    let definitions = [
        options
            .run
            .suite
            .paired_definition(
                &options.run.variant,
                options.baseline_contract,
                super::devex::PairedArm::Baseline,
            )
            .unwrap(),
        options
            .run
            .suite
            .paired_definition(
                &options.run.variant,
                options.baseline_contract,
                super::devex::PairedArm::Candidate,
            )
            .unwrap(),
    ];
    for definition in definitions {
        assert_eq!(definition.steps.len(), 1);
        assert_eq!(definition.steps[0].program, "__devex-runtime");
        assert!(
            definition.steps[0]
                .args
                .windows(2)
                .any(|pair| pair == ["--frontend", "{frontend}"])
        );
        assert!(
            definition.steps[0]
                .args
                .windows(2)
                .any(|pair| pair == ["--runner-frontend", "{runner-frontend}"])
        );
    }
}

#[test]
fn runtime_preflight_separates_product_from_versioned_runner_frontend() {
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&parent).unwrap();
    let root = tempfile::Builder::new()
        .prefix("runtime-frontend-preflight-")
        .tempdir_in(parent)
        .unwrap();
    let root = root.path();
    let product = root.join("product");
    let runner = root.join("ryframe-vue3");
    let configured_runner = product.join("../ryframe-vue3");
    fs::create_dir_all(&product).unwrap();
    fs::create_dir_all(runner.join("node_modules")).unwrap();
    fs::write(product.join("package.json"), "{}\n").unwrap();
    fs::write(runner.join("package.json"), "{}\n").unwrap();
    let options = DevexRunOptions {
        suite: DevexSuite::RuntimeApi,
        variant: "10".into(),
        cache_state: CacheState::Warm,
        runs: 6,
    };
    let error = require_runtime_frontend_layout(&product, &runner, &options)
        .unwrap_err()
        .to_string();
    assert!(error.contains("browser-login-budget.mjs"));
    assert!(error.contains("browser-login-budget.ts"));
    let scripts = runner.join("scripts");
    fs::create_dir(&scripts).unwrap();
    let names = [
        "browser-login-budget",
        "browser-login-budget-model",
        "browser-login-ledger",
    ];
    for extension in ["mjs", "ts"] {
        for name in names {
            fs::write(scripts.join(format!("{name}.{extension}")), "// fixture\n").unwrap();
        }
        require_runtime_frontend_layout(&product, &runner, &options).unwrap();
        require_runtime_frontend_layout(&product, &configured_runner, &options).unwrap();
        for name in names {
            fs::remove_file(scripts.join(format!("{name}.{extension}"))).unwrap();
        }
    }
    for name in &names[..2] {
        fs::write(scripts.join(format!("{name}.ts")), "// fixture\n").unwrap();
    }
    let error = require_runtime_frontend_layout(&product, &runner, &options).unwrap_err();
    assert!(error.to_string().contains("browser-login-ledger.ts"));
    fs::write(scripts.join("browser-login-ledger.mjs"), "// fixture\n").unwrap();
    let error = require_runtime_frontend_layout(&product, &runner, &options).unwrap_err();
    assert!(error.to_string().contains("同一后缀"));
    fs::write(scripts.join("browser-login-budget.mjs"), "// fixture\n").unwrap();
    let error = require_runtime_frontend_layout(&product, &runner, &options).unwrap_err();
    assert!(error.to_string().contains("两个入口"));
    assert!(!product.join("node_modules").exists());
    assert!(!product.join("scripts/browser-login-budget.mjs").exists());
    assert!(!product.join("scripts/browser-login-budget.ts").exists());
}

#[test]
fn homepage_failure_is_counted_once_across_metrics_and_session_failures_block_success() {
    let run = super::devex_tests::fake_run("runtime-cycles", "sha256:same", &[100.0, 100.0]);
    let path = run.join("metadata.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    metadata["suite"] = json!("runtime-homepage");
    metadata["variant"] = json!("default");
    metadata["runtime"] = json!({"input_sha256":"a".repeat(64),"concurrency":0});
    fs::write(path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let path = run.join("samples.jsonl");
    let mut samples = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let mut sample: serde_json::Value = serde_json::from_str(line).unwrap();
            let failed = index as u64;
            let metric = json!({"http_429":0,"business_limits":0,"completed": 10 - failed, "failed": failed, "elapsed_ms": 100,
            "p50_ms": 10, "p95_ms": 20, "p99_ms": 30, "throughput": 100,
            "queue_p95_ms": null, "execution_p95_ms": null});
            sample["runtime"] = json!({"input_sha256": "a".repeat(64), "cache_state": "cold",
            "network_requests": 20, "completed_cycles": 10 - failed, "failed_cycles": failed,
            "session_failures": 0, "peak_resident_memory_bytes": 100, "cpu_seconds": 1,
            "peak_database_connections": 5, "collector_failures": 0,
            "scenarios": {"navigation": metric, "lcp": metric, "content": metric}});
            if failed != 0 {
                sample["status"] = json!("failed");
                sample["exit_code"] = json!(1);
            }
            sample
        })
        .collect::<Vec<_>>();
    let save = |samples: &[serde_json::Value]| {
        fs::write(
            &path,
            samples
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
    };
    save(&samples);
    super::devex::summarize(&run).unwrap();
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(run.join("summary.json")).unwrap()).unwrap();
    assert_eq!(summary["runtime"]["completed_cycles"], 19);
    assert_eq!(summary["runtime"]["failed_cycles"], 1);
    assert_eq!(summary["runtime"]["cycle_failure_rate"], 0.05);
    assert_eq!(summary["failed"], 1);
    let report = fs::read_to_string(run.join("summary.md")).unwrap();
    assert!(report.contains("业务周期成功 19、失败 1，周期失败率 5.00%"));
    assert!(!report.contains("失败请求"));
    for pointer in ["/runtime/failed_cycles", "/runtime/scenarios/lcp/failed"] {
        let mut inconsistent = samples.clone();
        *inconsistent[1].pointer_mut(pointer).unwrap() = json!(0);
        save(&inconsistent);
        assert!(
            super::devex::summarize(&run)
                .unwrap_err()
                .to_string()
                .contains("场景计数不一致")
        );
    }
    for (pointer, value, expected) in [
        ("/runtime/network_requests", json!(0), "真实网络请求"),
        ("/runtime/scenarios/lcp/throughput", json!(0), "端到端指标"),
    ] {
        let mut invalid = samples.clone();
        *invalid[0].pointer_mut(pointer).unwrap() = value;
        save(&invalid);
        let error = super::devex::summarize(&run).unwrap_err().to_string();
        assert!(error.contains(expected), "{pointer}: {error}");
    }
    samples[0]["runtime"]["session_failures"] = json!(1);
    save(&samples);
    assert!(
        super::devex::summarize(&run)
            .unwrap_err()
            .to_string()
            .contains("会话失败")
    );
    fs::remove_dir_all(run).unwrap();
}

fn confirmed_capacity_limit() -> serde_json::Value {
    json!({
        "before":{"global_ip":2,"tenant_user":0,"api_ip":0,"tenant":0},
        "after":{"global_ip":2,"tenant_user":0,"api_ip":0,"tenant":1},
        "delta":{"global_ip":0,"tenant_user":0,"api_ip":0,"tenant":1},
        "observations":2,"count":1,"expected":1
    })
}

#[test]
fn completed_runtime_checks_each_original_and_the_entire_warmup_sequence() {
    for (suite, cache, variant, concurrency) in [
        (DevexSuite::RuntimeHomepage, CacheState::Cold, "default", 0),
        (DevexSuite::RuntimeHomepage, CacheState::Warm, "default", 0),
        (DevexSuite::RuntimeJobs, CacheState::Warm, "50", 50),
        (DevexSuite::RuntimeJobs, CacheState::Warm, "100", 100),
    ] {
        let run = super::devex_tests::fake_run("runtime-sequence", "sha256:same", &[100.; 6]);
        let path = run.join("metadata.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        meta["suite"] = json!(suite.as_str());
        meta["variant"] = json!(variant);
        meta["cache_state"] = json!(cache);
        meta["runtime"] = json!({"input_sha256":"a".repeat(64),"concurrency":concurrency});
        fs::write(path, meta.to_string()).unwrap();
        let path = run.join("samples.jsonl");
        let mut rows: Vec<serde_json::Value> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if cache == CacheState::Warm {
            let mut warm = rows[0].clone();
            warm["sequence"] = json!(0);
            warm["kind"] = json!("warmup");
            rows.insert(0, warm);
        }
        let metric = json!({"http_429":0,"business_limits":0,"completed":1,"failed":0,"elapsed_ms":100,"p50_ms":10,"p95_ms":20,"p99_ms":30,"throughput":10});

        for row in &mut rows {
            let sequence = row["sequence"].as_u64().unwrap() as usize;
            row["cache_state"] = json!(cache);
            row["runtime"] = json!({"input_sha256":"a".repeat(64),"cache_state":cache,"network_requests":5,"completed_cycles":1,"failed_cycles":0,"session_failures":0,"peak_resident_memory_bytes":100,"cpu_seconds":1,"peak_database_connections":5,"collector_failures":0,"scenarios":{"navigation":metric,"lcp":metric,"content":metric}});
            if suite == DevexSuite::RuntimeJobs {
                let mut job = metric.clone();
                job["completed"] = json!(concurrency);
                job["queue_p95_ms"] = json!(5);
                job["execution_p95_ms"] = json!(15);
                let evidence = &mut row["runtime"];
                evidence["network_requests"] = json!(concurrency * 8);
                evidence["completed_cycles"] = json!(concurrency * 4);
                evidence["scenarios"] =
                    json!({"export":job,"import":job,"message":job,"schedule":job});
                if sequence == 1 {
                    evidence["completed_cycles"] = json!(concurrency * 4 - 1);
                    evidence["failed_cycles"] = json!(1);
                    evidence["capacity_limits"] = confirmed_capacity_limit();
                    let export = &mut evidence["scenarios"]["export"];
                    export["completed"] = json!(concurrency - 1);
                    for field in ["failed", "http_429", "business_limits"] {
                        export[field] = json!(1);
                    }
                }
            }
            let target = super::devex::sample_target(&run, suite, cache, sequence);
            fs::create_dir_all(&target).unwrap();
            let label = if sequence == 0 {
                "warmup".to_string()
            } else {
                format!("sample-{sequence:03}")
            };
            fs::write(
                target.join(format!("runtime-{label}.json")),
                row["runtime"].to_string(),
            )
            .unwrap();
        }
        let verify = |samples: &[serde_json::Value]| {
            fs::write(
                &path,
                samples
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .unwrap();
            super::devex::completed_runtime(&run, suite, variant, cache, 6)
        };
        assert_eq!(verify(&rows).unwrap().samples, 6);
        if suite == DevexSuite::RuntimeJobs {
            let target = super::devex::sample_target(&run, suite, cache, 0);
            // 预热原件与记录同时含已核实限流，不能借容量例外通过。
            let warmup = target.join("runtime-warmup.json");
            let mut limited = rows.clone();
            limited[0]["runtime"] = rows[1]["runtime"].clone();
            fs::write(&warmup, limited[0]["runtime"].to_string()).unwrap();
            let error = verify(&limited).unwrap_err().to_string();
            assert!(error.contains("运行时样本含失败周期"), "{error}");
            fs::write(warmup, rows[0]["runtime"].to_string()).unwrap();
            // 删除最后一份正式记录，保留预热和全部原件。
            assert!(verify(&rows[..6]).is_err());
            let sample = target.join("runtime-sample-001.json");
            let mut tampered = rows[1]["runtime"].clone();
            tampered["capacity_limits"]["observations"] = json!(3);
            fs::write(&sample, tampered.to_string()).unwrap();
            let error = verify(&rows).unwrap_err().to_string();
            assert!(error.contains("sample-001 与原始测量证据不一致"), "{error}");
            let mut tampered = rows[1]["runtime"].clone();
            tampered["network_requests"] = json!(concurrency * 8 + 1);
            fs::write(&sample, tampered.to_string()).unwrap();
            let error = verify(&rows).unwrap_err().to_string();
            assert!(error.contains("sample-001 与原始测量证据不一致"), "{error}");
            fs::write(sample, rows[1]["runtime"].to_string()).unwrap();
            assert_eq!(verify(&rows).unwrap().passed, 6);
        }
        assert!(verify(&rows[1..]).is_err());
        assert!(super::devex::summarize(&run).is_ok());
        rows.swap(0, 1);
        assert!(verify(&rows).is_err());
        rows.swap(0, 1);
        rows[0]["runtime"]["network_requests"] = json!(7);
        assert!(verify(&rows).is_err());
        fs::remove_dir_all(run).unwrap();
    }
}

#[test]
fn partial_queue_measurements_cannot_disappear_from_success_summary() {
    let run = super::devex_tests::fake_run("runtime-partial", "sha256:same", &[100.0, 100.0]);
    let path = run.join("metadata.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    metadata["suite"] = json!("runtime-jobs");
    metadata["variant"] = json!("10");
    metadata["cache_state"] = json!("warm");
    metadata["runtime"] = json!({"input_sha256":"a".repeat(64),"concurrency":10});
    fs::write(path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let path = run.join("samples.jsonl");
    let samples = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut sample: serde_json::Value = serde_json::from_str(line).unwrap();
            sample["cache_state"] = json!("warm");
            let metric = json!({"http_429":0,"business_limits":0,"completed": 10, "failed": 0, "elapsed_ms": 100,
                "p50_ms": 10, "p95_ms": 20, "p99_ms": 30, "throughput": 100,
                "queue_p95_ms": 5, "execution_p95_ms": 15});
            sample["runtime"] = json!({
                "input_sha256": "a".repeat(64), "cache_state": "warm",
                "network_requests": 20, "completed_cycles": 40, "failed_cycles": 0, "session_failures": 0,
                "peak_resident_memory_bytes": 100, "cpu_seconds": 1,
                "peak_database_connections": 5, "collector_failures": 0,
                "scenarios": {"export": metric, "import": metric, "message": metric,
                    "schedule": metric}
            });
            sample
        })
        .collect::<Vec<_>>();
    let save = |samples: &[serde_json::Value]| {
        fs::write(
            &path,
            samples
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
    };
    save(&samples);
    assert!(super::devex::summarize(&run).is_ok());
    let report = fs::read_to_string(run.join("summary.md")).unwrap();
    assert!(report.contains("周期 P99 的样本 P95 ms"));
    assert!(report.contains("不是合并全部周期后的分位数"));
    assert!(report.contains("服务 RSS 采样峰值"));
    let mut limited = samples.clone();
    let evidence = &mut limited[0]["runtime"];
    evidence["completed_cycles"] = json!(39);
    evidence["failed_cycles"] = json!(1);
    let metric = &mut evidence["scenarios"]["export"];
    metric["completed"] = json!(9);
    metric["failed"] = json!(1);
    metric["http_429"] = json!(1);
    metric["business_limits"] = json!(1);
    evidence["capacity_limits"] = confirmed_capacity_limit();
    save(&limited);
    assert!(super::devex::summarize(&run).is_err());
    let meta = run.join("metadata.json");
    for count in [50, 100] {
        metadata["variant"] = json!(count.to_string());
        metadata["runtime"]["concurrency"] = json!(count);
        fs::write(&meta, serde_json::to_vec(&metadata).unwrap()).unwrap();
        super::devex::summarize(&run).unwrap();
        assert!(
            fs::read_to_string(run.join("summary.md"))
                .unwrap()
                .contains("| export | 1 | 1 | 1 |")
        );
        for (field, value) in [
            ("/runtime/scenarios/export/business_limits", json!(0)),
            ("/runtime/scenarios/export/http_429", json!(2)),
            ("/runtime/capacity_limits", json!(null)),
            ("/runtime/capacity_limits/before/global_ip", json!(3)),
            ("/runtime/capacity_limits/after/tenant", json!(2)),
            ("/runtime/capacity_limits/delta/tenant", json!(0)),
            ("/runtime/capacity_limits/observations", json!(1)),
            ("/runtime/capacity_limits/count", json!(2)),
            ("/runtime/session_failures", json!(1)),
            ("/runtime/collector_failures", json!(1)),
            ("/kind", json!("warmup")),
        ] {
            let mut invalid = limited.clone();
            *invalid[0].pointer_mut(field).unwrap() = value;
            save(&invalid);
            assert!(super::devex::summarize(&run).is_err(), "{field}");
        }
        save(&limited);
    }
    metadata["variant"] = json!("10");
    metadata["runtime"]["concurrency"] = json!(10);
    fs::write(&meta, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let mut inconsistent = samples.clone();
    inconsistent[1]["status"] = json!("failed");
    inconsistent[1]["exit_code"] = json!(1);
    inconsistent[1]["runtime"]["scenarios"]
        .as_object_mut()
        .unwrap()
        .remove("import");
    save(&inconsistent);
    assert!(
        super::devex::summarize(&run)
            .unwrap_err()
            .to_string()
            .contains("场景计数不一致")
    );
    for field in ["queue_p95_ms", "execution_p95_ms"] {
        let mut missing = samples.clone();
        for index in [1, 0] {
            missing[index]["runtime"]["scenarios"]["export"][field] = json!(null);
            save(&missing);
            let error = super::devex::summarize(&run).unwrap_err().to_string();
            assert!(
                error.contains("任务场景 export 的排队或执行指标缺失"),
                "{error}"
            );
        }
    }
    fs::remove_dir_all(run).unwrap();
}

#[test]
fn runtime_variants_reject_undefined_concurrency_and_unmeasured_cold_server_state() {
    assert!(DevexSuite::RuntimeApi.definition("20").is_err());
    for suite in [
        DevexSuite::RuntimeApi,
        DevexSuite::RuntimeJobs,
        DevexSuite::RuntimeTenants,
    ] {
        for variant in ["10", "50", "100"] {
            assert!(suite.definition(variant).is_ok());
        }
        assert!(suite.validate_cache_state(CacheState::Cold).is_err());
        assert_eq!(suite.minimum_runs("10"), 6);
    }
    assert!(
        DevexSuite::RuntimeHomepage
            .validate_cache_state(CacheState::Cold)
            .is_ok()
    );
    assert!(
        DevexSuite::RuntimeHomepage
            .validate_cache_state(CacheState::Warm)
            .is_ok()
    );
}

#[test]
fn runtime_comparison_rejects_hidden_regression_missing_metrics_and_failures() {
    let stats = distribution(&[100.0, 100.0, 100.0, 100.0, 100.0]).unwrap();
    let mut base = summary(DevexSuite::RuntimeJobs, "10");
    let mut candidate = base.clone();
    let document = json!({ "failures_by_scenario":{}, "input_sha256": "a".repeat(64), "network_requests": 100,
        "completed_cycles": 100, "failed_cycles": 0, "cycle_failure_rate": 0, "session_failures": 0,
        "scenarios": {"export": {"p50_ms": stats, "p95_ms": stats, "p99_ms": stats,
        "throughput": stats, "queue_p95_ms": stats, "execution_p95_ms": stats}},
        "peak_resident_memory_bytes": 1000, "cpu_seconds": stats,
        "peak_database_connections": 10, "collector_failures": 0 });
    base.runtime = Some(serde_json::from_value(document.clone()).unwrap());
    candidate.runtime = base.runtime.clone();
    assert!(
        comparison_checks(&base, &candidate, &stats, &stats)
            .unwrap()
            .iter()
            .all(|v| v.passed)
    );
    for (pointer, value) in [
        ("/scenarios/export/p95_ms/p95", json!(111.0)),
        ("/scenarios/export/queue_p95_ms/p95", json!(111.0)),
        ("/failed_cycles", json!(1)),
        ("/session_failures", json!(1)),
        ("/collector_failures", json!(1)),
    ] {
        let mut changed = document.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        candidate.runtime = Some(serde_json::from_value(changed).unwrap());
        assert!(
            comparison_checks(&base, &candidate, &stats, &stats)
                .unwrap()
                .iter()
                .any(|v| !v.passed)
        );
    }
    let mut changed = document;
    *changed
        .pointer_mut("/scenarios/export/queue_p95_ms")
        .unwrap() = json!(null);
    candidate.runtime = Some(serde_json::from_value(changed).unwrap());
    assert!(comparison_checks(&base, &candidate, &stats, &stats).is_err());
    base.runtime = candidate.runtime.clone();
    assert!(comparison_checks(&base, &candidate, &stats, &stats).is_err());
}

#[test]
fn fixed_suite_whitelist_is_complete_and_closed() {
    let names = DevexSuite::ALL.map(DevexSuite::as_str);
    assert_eq!(
        names,
        [
            "rust-cold-build",
            "rust-incremental",
            "cargo-dev-save",
            "resource-generator",
            "resource-gate",
            "rust-gate",
            "rust-sccache",
            "frontend-fast",
            "frontend-build",
            "runtime-homepage",
            "runtime-api",
            "runtime-jobs",
            "runtime-tenants",
        ]
    );
    assert!(
        names
            .into_iter()
            .all(|name| DevexSuite::parse(name).is_some())
    );
    assert!(DevexSuite::parse("backend-check").is_none());
}

#[test]
fn runtime_reports_require_explicit_contract_and_reject_legacy_environment_fallback() {
    let run = super::devex_tests::fake_run("runtime-typed-contract", "sha256:same", &[100.0]);
    let path = run.join("metadata.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    metadata["suite"] = json!("runtime-homepage");
    metadata["variant"] = json!("default");
    metadata["environment"]["RYFRAME_DEVEX_RUNTIME_INPUT_SHA256"] = json!("a".repeat(64));
    metadata["runtime"] = serde_json::Value::Null;
    fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    assert!(
        super::devex::summarize(&run)
            .unwrap_err()
            .to_string()
            .contains("契约与 suite 不一致")
    );
    for contract in [
        json!({"input_sha256":"a".repeat(64),"concurrency":10}),
        json!({"input_sha256":"invalid", "concurrency":0}),
    ] {
        metadata["runtime"] = contract;
        fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
        assert!(
            super::devex::summarize(&run)
                .unwrap_err()
                .to_string()
                .contains("负载或并发契约无效")
        );
    }
    fs::remove_dir_all(run).unwrap();
}
