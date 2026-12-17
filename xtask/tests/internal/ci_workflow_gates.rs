use super::*;

#[test]
fn extended_scope_preserves_matrix_and_recomputes_every_required_job() {
    for file in ["ci.yml", "extended-ci.yml"] {
        let flow = workflow(file);
        assert!(flow.get("on").unwrap().get("workflow_dispatch").is_some());
        assert!(text(flow.get("concurrency").unwrap(), "group").contains("github.run_id"));
        let required = if file == "ci.yml" {
            "required"
        } else {
            "extended-required"
        };
        for name in ["plan", required] {
            let step = &steps(job(&flow, name))[0];
            assert!(uses(step, "actions/checkout@"));
            assert_eq!(
                step.get("with").unwrap().get("fetch-depth"),
                Some(&YamlValue::Integer(0))
            );
        }
    }
    let flow = workflow("extended-ci.yml");
    // 当前推送可能只改文档，上一轮取消后仍须启动 Plan 和 Required 核对累计范围。
    let push = flow.get("on").unwrap().get("push").unwrap();
    for (field, expected) in [("branches", "main"), ("tags", "v*.*.*")] {
        let values = push.get(field).unwrap().as_sequence().unwrap();
        assert!(values.iter().map(|v| v.as_str().unwrap()).eq([expected]));
    }
    for filter in ["paths", "paths-ignore"] {
        assert!(
            push.get(filter).is_none(),
            "Extended push 不应设置 {filter}"
        );
    }
    assert!(job(&flow, "full-stack-e2e").get("if").is_none());
    assert_eq!(
        text(job(&flow, "devex-cgroup"), "if"),
        "${{ needs.plan.outputs.extended_cgroup == 'true' }}"
    );
    let required = job(&flow, "extended-required");
    assert_eq!(text(required, "if"), "${{ always() }}");
    let names = required.get("needs").unwrap().as_sequence().unwrap();
    assert!(names.iter().map(|v| v.as_str().unwrap()).eq([
        "plan",
        "devex-cgroup",
        "full-stack-e2e"
    ]));
    let last = steps(required).last().unwrap();
    assert_eq!(text(last, "run"), "${{ toJSON(needs) }}");
    assert_eq!(
        text(last, "shell"),
        r#"bash --noprofile --norc -eo pipefail -c "export -n GITHUB_TOKEN; exec ./target/xtask-run/debug/xtask check ci extended-required --input \"$0\" <<<\"$GITHUB_TOKEN\"" "{0}""#
    );
}

#[test]
fn push_proof_binds_checkout_outputs_to_the_actual_gate_step() {
    let ci = workflow("ci.yml");
    let plan = job(&ci, "plan");
    assert_eq!(text(&steps(plan)[0], "id"), "backend-checkout");
    assert_eq!(
        text(plan.get("outputs").unwrap(), "backend_commit"),
        "${{ steps.backend-checkout.outputs.commit }}"
    );
    for name in ["rust-gate", "resource-gate", "integration"] {
        let gate = job(&ci, name);
        let (i, step) = command(gate, &format!("cargo xtask check ci {name}"));
        assert_eq!(text(step, "id"), "gate");
        let backend = &steps(gate)[0];
        assert!(i > 0 && uses(backend, "actions/checkout@"));
        assert_eq!(text(backend, "id"), "backend-checkout");
        assert_eq!(
            text(backend.get("with").unwrap(), "ref"),
            "${{ github.event.pull_request.head.sha || github.sha }}"
        );
        let outputs = gate.get("outputs").unwrap();
        assert_eq!(
            text(outputs, "verified_backend"),
            "${{ steps.gate.outcome == 'success' && steps.backend-checkout.outputs.commit || 'unverified' }}"
        );
        if name != "integration" {
            assert_eq!(
                text(outputs, "frontend_commit"),
                "${{ steps.frontend-checkout.outputs.commit || 'unverified' }}"
            );
            let checkout = steps(gate)[..i]
                .iter()
                .find(|s| s.get("id").and_then(YamlValue::as_str) == Some("frontend-checkout"))
                .unwrap();
            let inputs = checkout.get("with").unwrap();
            let repository = if name == "rust-gate" {
                "steps.frontend-ref.outputs.repository"
            } else {
                "steps.contract-frontend-ref.outputs.repository || steps.resource-frontend-ref.outputs.repository"
            };
            assert_eq!(
                text(outputs, "frontend_repository"),
                format!("${{{{ {repository} }}}}")
            );
            assert_eq!(
                text(inputs, "repository"),
                "${{ needs.plan.outputs.preflight_frontend_repository }}"
            );
            assert_eq!(
                text(inputs, "ref"),
                "${{ needs.plan.outputs.preflight_frontend_commit }}"
            );
        }
    }
}

#[test]
fn edited_pull_requests_keep_windows_and_bind_consumer_to_actual_step_and_sources() {
    let ci = workflow("ci.yml");
    assert!(
        ci.get("on")
            .unwrap()
            .get("pull_request")
            .unwrap()
            .get("types")
            .unwrap()
            .as_sequence()
            .unwrap()
            .iter()
            .any(|value| value.as_str() == Some("edited"))
    );
    let resource = job(&ci, "resource-gate");
    assert_eq!(
        text(resource, "if").split_whitespace().collect::<String>(),
        "${{needs.plan.result=='success'&&(needs.plan.outputs.resource_gate=='true'||needs.plan.outputs.consumer_contract=='true')}}"
    );
    let (_, consumer) = command(resource, "cargo xtask check ci consumer-contract");
    assert_eq!(text(consumer, "id"), "consumer");
    let selector = steps(resource)
        .iter()
        .find(|step| step.get("id").and_then(YamlValue::as_str) == Some("contract-frontend-ref"))
        .unwrap();
    assert!(
        text(selector, "run")
            .split_whitespace()
            .any(|arg| arg == "--prefer-marker")
    );
    let proof = resource.get("outputs").unwrap();
    assert_eq!(
        text(proof, "consumer_repository"),
        "${{ steps.contract-frontend-ref.outputs.repository }}"
    );
    assert_eq!(
        text(proof, "consumer_backend")
            .split_whitespace()
            .collect::<String>(),
        concat!(
            "${{steps.backend-checkout.outcome=='success'&&steps.contract-frontend-ref.outcome=='success'&&",
            "steps.frontend-checkout.outcome=='success'&&steps.consumer.outcome=='success'&&",
            "steps.backend-checkout.outputs.commit||''}}"
        )
    );
    assert_eq!(
        text(consumer, "if").split_whitespace().collect::<String>(),
        "${{needs.plan.outputs.consumer_contract=='true'}}"
    );
    assert_eq!(
        text(job(&ci, "security-audit"), "if")
            .split_whitespace()
            .collect::<String>(),
        "${{needs.plan.result=='success'}}"
    );
    assert_eq!(
        text(job(&ci, "windows-smoke"), "if")
            .split_whitespace()
            .collect::<String>(),
        "${{needs.plan.result=='success'&&needs.plan.outputs.preflight=='true'}}"
    );
    let (_, windows) = command(job(&ci, "windows-smoke"), "cargo xtask check ci rust-gate");
    assert_eq!(argument(windows, "--profile"), "windows-smoke");
    assert_eq!(argument(windows, "--test-jobs"), "4");
    assert_eq!(argument(windows, "--target-dir"), "$targetRoot");
}

#[test]
fn platform_jobs_use_plan_sources_and_prove_each_mandatory_step() {
    let ci = workflow("ci.yml");
    let plan = job(&ci, "plan").get("outputs").unwrap();
    assert_eq!(
        text(plan, "windows_backend_commit"),
        "${{ steps.plan.outputs.preflight == 'true' && (github.event.pull_request.head.sha || steps.backend-checkout.outputs.commit) || '' }}"
    );
    for (name, backend, repository, gate) in [
        (
            "preflight-python",
            "backend_commit",
            "needs.plan.outputs.preflight_frontend_repository",
            "preflight",
        ),
        (
            "windows-smoke",
            "windows_backend_commit",
            "steps.windows-frontend-ref.outputs.repository",
            "rust-gate",
        ),
    ] {
        let job = job(&ci, name);
        let outputs = job.get("outputs").unwrap();
        assert_eq!(outputs.as_mapping().unwrap().len(), 3);
        assert_eq!(
            text(outputs, "frontend_repository"),
            format!("${{{{ {repository} }}}}")
        );
        assert_eq!(
            text(outputs, "frontend_commit"),
            "${{ steps.frontend-checkout.outputs.commit || 'unverified' }}"
        );
        let (index, gate) = command(job, &format!("cargo xtask check ci {gate}"));
        assert_eq!(text(gate, "id"), "gate");
        assert!(text(gate, "if").contains(&format!(
            "steps.backend-checkout.outputs.commit == needs.plan.outputs.{backend}"
        )));
        assert!(text(gate, "if").contains(
            "steps.frontend-checkout.outputs.commit == needs.plan.outputs.preflight_frontend_commit"
        ));
        let mut required = Vec::new();
        for step in &steps(job)[..=index] {
            if uses(step, "actions/cache@") {
                continue;
            }
            let id = text(step, "id");
            required.push(format!("steps.{id}.outcome=='success'"));
            if uses(step, "actions/checkout@") {
                let inputs = step.get("with").unwrap();
                match id {
                    "backend-checkout" => assert_eq!(
                        text(inputs, "ref"),
                        format!("${{{{ needs.plan.outputs.{backend} }}}}")
                    ),
                    "frontend-checkout" => {
                        assert_eq!(
                            text(inputs, "repository"),
                            "${{ needs.plan.outputs.preflight_frontend_repository }}"
                        );
                        assert_eq!(
                            text(inputs, "ref"),
                            "${{ needs.plan.outputs.preflight_frontend_commit }}"
                        );
                    }
                    _ => panic!("未登记的检出步骤 {id}"),
                }
            }
        }
        assert_eq!(
            text(outputs, "verified_backend")
                .split_whitespace()
                .collect::<String>(),
            format!(
                "${{{{{}&&steps.backend-checkout.outputs.commit||'unverified'}}}}",
                required.join("&&")
            )
        );
    }
}

#[test]
fn security_source_precedes_conditional_image_build_and_verification() {
    let ci = workflow("ci.yml");
    let job = job(&ci, "security-audit");
    let (source, _) = command(job, "cargo xtask check ci security source");
    let (deployment, decision) = command(job, "cargo xtask check ci security deployment source");
    let (build, image) = command(job, "docker build");
    let (verify, check) = command(job, "cargo xtask check ci security deployment image");
    assert!(source < deployment && deployment < build && build < verify);
    assert_eq!(text(decision, "id"), "deployment");
    assert_eq!(
        text(image, "if"),
        "steps.deployment.outputs.required == 'true'"
    );
    assert_eq!(text(check, "if"), text(image, "if"));
}

#[test]
fn full_stack_native_stages_keep_failure_collection_and_required_artifacts() {
    let extended = workflow("extended-ci.yml");
    assert!(extended.get("on").unwrap().get("schedule").is_some());
    assert!(
        extended
            .get("on")
            .unwrap()
            .get("workflow_dispatch")
            .is_some()
    );
    let job = job(&extended, "full-stack-e2e");
    let configured = assert_full_stack_configuration(job);
    let tool_target = "$RUNNER_TEMP/ryframe-full-stack-tool";
    let backend = "${{ matrix.backend }}";
    let (built, tool_build) = command(job, "cargo build --locked -p xtask --bin xtask");
    assert_eq!(argument(tool_build, "--target-dir"), tool_target);
    assert_eq!(text(tool_build, "working-directory"), backend);

    let native_stage = |mode: &str| {
        let invocation = format!(r#""{tool_target}/debug/xtask" check recovery full-stack {mode}"#);
        let (index, step) = command(job, &invocation);
        assert_eq!(text(step, "run").trim(), invocation);
        assert_eq!(text(step, "working-directory"), backend);
        (index, step)
    };
    let (prepare, _) = native_stage("prepare");
    let (start, _) = native_stage("start");
    let (core, core_frontend) = command(job, "corepack pnpm build");
    let (business, business_frontend) = native_stage("frontend");
    let (verify, verifier) = command(job, "cargo xtask check release ci verify-pair");
    let (collect, collector) = native_stage("collect");

    assert_eq!(text(core_frontend, "if"), "${{ matrix.fixture == 'core' }}");
    assert_eq!(
        text(core_frontend, "working-directory"),
        "${{ matrix.frontend }}"
    );
    assert_eq!(
        text(business_frontend, "if"),
        "${{ matrix.fixture == 'business' }}"
    );
    assert_eq!(
        argument(verifier, "--input"),
        "$RUNNER_TEMP/ryframe-full-stack/source-pair.json"
    );
    assert_eq!(
        argument(verifier, "--frontend-dir"),
        "$GITHUB_WORKSPACE/frontend"
    );
    assert!(configured < built && built < prepare && prepare < start);
    assert!(start < core && core < verify);
    assert!(start < business && business < verify);
    assert!(verify < collect);
    assert_eq!(
        text(collector, "if"),
        "${{ always() && steps.full-stack-tool.outcome == 'success' }}"
    );
    let upload = steps(job)[collect + 1..]
        .iter()
        .find(|step| uses(step, "actions/upload-artifact@"))
        .unwrap();
    assert_eq!(text(upload, "if"), "${{ always() }}");
    let upload_inputs = upload.get("with").unwrap();
    assert_eq!(text(upload_inputs, "if-no-files-found"), "error");
    assert_eq!(
        upload_inputs.get("include-hidden-files"),
        Some(&YamlValue::Bool(true))
    );
    assert!(
        text(upload_inputs, "path")
            .lines()
            .any(|path| path.trim() == "${{ runner.temp }}/ryframe-full-stack")
    );
}

fn assert_full_stack_configuration(job: &YamlValue) -> usize {
    let (configured, configuration) = fixture_configuration(job);
    assert_eq!(configuration["api_docs"]["enabled"].as_bool(), Some(false));
    assert_eq!(
        configuration["reset"]["legacy_mysql_exclusive"].as_bool(),
        Some(true)
    );
    let (_, configuration_step) = command(job, "cargo xtask check ci full-stack-config");
    assert_eq!(
        argument(configuration_step, "--runtime-dir"),
        "$RUNNER_TEMP/ryframe-full-stack"
    );
    assert_eq!(
        argument(configuration_step, "--source-backend"),
        "$GITHUB_WORKSPACE/backend"
    );
    assert_eq!(
        argument(configuration_step, "--source-frontend"),
        "$GITHUB_WORKSPACE/frontend"
    );
    for (flag, expected) in [
        ("--run-id", "${{github.run_id}}"),
        ("--attempt", "${{github.run_attempt}}"),
        ("--source-sha", "${{github.sha}}"),
        ("--mysql-container", "${{job.services.mysql.id}}"),
        ("--redis-container", "${{job.services.redis.id}}"),
        ("--s3-container", "${{job.services.rustfs.id}}"),
    ] {
        assert_eq!(
            argument(configuration_step, flag)
                .split_whitespace()
                .collect::<String>(),
            expected
        );
    }
    assert!(
        text(configuration_step, "run")
            .split_whitespace()
            .any(|v| v == "--write")
    );
    configured
}

#[test]
fn service_file_configuration_precedes_its_gate_and_uses_only_app_env() {
    let ci = workflow("ci.yml");
    for name in ["resource-gate", "integration"] {
        let job = job(&ci, name);
        let env = job.get("env").unwrap();
        assert_eq!(env.as_mapping().unwrap().len(), 1);
        assert_eq!(text(env, "APP_ENV"), "test");
        let configuration = steps(job)
            .iter()
            .position(|step| {
                step.get("name").and_then(YamlValue::as_str) == Some("准备隔离服务文件配置")
            })
            .unwrap();
        let (execution, _) = command(job, &format!("cargo xtask check ci {name}"));
        assert!(configuration < execution);
    }
    let root = crate::workspace::root_dir();
    let profile: toml::Value = toml::from_str(
        &fs::read_to_string(root.join("tools/fixtures/integration/app.test.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        profile["database"]["primary"]["tls_mode"].as_str(),
        Some("required")
    );
    assert_eq!(profile["redis"]["database"].as_integer(), Some(15));
    assert_eq!(profile["redis"]["mode"].as_str(), Some("required"));
}

#[test]
fn extended_push_proofs_require_both_matrix_sources_and_read_only_scope() {
    let flow = workflow("extended-ci.yml");
    let plan = job(&flow, "plan");
    let outputs = plan.get("outputs").unwrap();
    assert_eq!(
        text(outputs, "frontend_repository"),
        "${{ steps.extended-frontend-ref.outputs.repository }}"
    );
    assert_eq!(
        text(outputs, "frontend_commit"),
        "${{ steps.extended-frontend-ref.outcome == 'success' && steps.extended-frontend-checkout.outcome == 'success' && steps.extended-frontend-checkout.outputs.commit || 'unverified' }}"
    );
    let (index, selector) = command(
        plan,
        "./target/xtask-run/debug/xtask check ci frontend-source",
    );
    assert_eq!(text(selector, "id"), "extended-frontend-ref");
    let checkout = &steps(plan)[index + 1];
    assert_eq!(text(checkout, "id"), "extended-frontend-checkout");
    assert!(uses(checkout, "actions/checkout@"));
    assert_eq!(
        checkout.get("with").unwrap().get("persist-credentials"),
        Some(&YamlValue::Bool(false))
    );
    for id in ["plan", "extended-required"] {
        let task = job(&flow, id);
        let perms = task.get("permissions").unwrap();
        assert_eq!(perms.as_mapping().unwrap().len(), 2);
        for key in ["contents", "actions"] {
            assert_eq!(text(perms, key), "read");
        }
        let all = steps(task);
        for (index, step) in all.iter().enumerate() {
            let token = step
                .get("env")
                .and_then(|v| v.get("GITHUB_TOKEN"))
                .and_then(YamlValue::as_str);
            assert_eq!(token,(index+1==all.len()).then_some("${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && github.repository == 'Edgar-ycy/ryframe' && github.token || '' }}"));
            if token.is_some() {
                let invocation = text(step, if id == "plan" { "run" } else { "shell" });
                assert!(invocation.contains("export -n GITHUB_TOKEN"));
                assert!(!invocation.contains("cargo "));
            }
        }
    }
    let matrix = job(&flow, "full-stack-e2e");
    let outputs = matrix.get("outputs").unwrap();
    assert_eq!(outputs.as_mapping().unwrap().len(), 2);
    for fixture in ["core", "business"] {
        let expr = text(outputs, &format!("{fixture}_pair"));
        assert!(expr.starts_with(&format!("${{{{ matrix.fixture == '{fixture}' &&")));
        assert!(expr.ends_with("|| '' }}"));
        for field in [
            "steps.backend-checkout.outputs.commit",
            "steps.frontend-ref.outputs.repository",
            "steps.frontend-checkout.outputs.commit",
        ] {
            assert!(expr.contains(field));
        }
        for step in steps(matrix) {
            let guard = step.get("if").and_then(YamlValue::as_str).unwrap_or("");
            if guard.contains("failure()") {
                continue;
            }
            let needed =
                !guard.contains("matrix.fixture") || guard.contains(&format!("'{fixture}'"));
            let key = text(step, "id");
            assert_eq!(
                expr.contains(&format!("steps.{key}.outcome == 'success'")),
                needed,
                "{fixture} {key}"
            );
        }
    }
}
