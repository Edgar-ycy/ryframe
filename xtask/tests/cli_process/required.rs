use super::invoke;

#[test]
fn required_file_rejects_ambiguous_malformed_or_unbounded_input_without_echo() {
    let directory = super::temporary_directory();
    let file = directory.path().join("required.json");
    let sentinel = "PRIVATE-REQUIRED-SENTINEL";
    let samples = [
        b"".to_vec(),
        vec![0xff],
        vec![b' '; 1024 * 1024 + 1],
        br#"{"event":"push","needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{},"extra":1}"#.to_vec(),
        br#"{"event":"push","event":"push","action":null,"needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"action":null,"needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success"},"plan":{"result":"success"}}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success","outputs":{"x":"a","x":"b"}}}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success","extra":1}}}"#.to_vec(),
        br#"{"event":"push","action":false,"needs":{}}"#.to_vec(),
        format!(r#"{{"event":"push","action":null,"needs":{{"plan":{{"result":"{sentinel}"}}}}}}"#).into_bytes(),
        format!(r#"{{"event":"push","action":null,"needs":{{}},"{sentinel}":1}}"#).into_bytes(),
    ];
    for bytes in samples {
        std::fs::write(&file, bytes).unwrap();
        let result = invoke(&["check", "ci", "required", "--input", file.to_str().unwrap()]);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&result.stderr).contains(sentinel));
    }
    for arguments in [
        vec!["check", "ci", "required", "--input", "relative.json"],
        vec![
            "check",
            "ci",
            "required",
            "--input",
            file.to_str().unwrap(),
            "--event",
            "push",
        ],
        vec![
            "check",
            "ci",
            "required",
            "--input",
            file.to_str().unwrap(),
            "--input",
            file.to_str().unwrap(),
        ],
    ] {
        let result = invoke(&arguments);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
    }
    std::fs::remove_file(&file).unwrap();
    let missing = invoke(&["check", "ci", "required", "--input", file.to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
}

fn documentation_commits(root: &std::path::Path) -> (String, String) {
    use std::{fs, process::Command};
    fs::create_dir_all(root.join("xtask/src")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"xtask\"]\nresolver = \"3\"\n[workspace.package]\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("xtask/Cargo.toml"),
        "[package]\nname = \"ci-fixture\"\nversion = \"1.0.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("xtask/src/lib.rs"), "").unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"ci-fixture\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    for name in [
        "README",
        "CHANGELOG",
        "docs/api",
        "docs/architecture",
        "docs/development",
        "docs/operations",
        "docs/data",
    ] {
        let file = name.rsplit('/').next().unwrap();
        fs::write(
            root.join(format!("{name}.md")),
            format!("# 说明\n[English]({file}.en.md)\n"),
        )
        .unwrap();
        fs::write(
            root.join(format!("{name}.en.md")),
            format!("# Guide\n[简体中文]({file}.md)\n"),
        )
        .unwrap();
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "--quiet"]);
    let commit = || {
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=CI",
            "-c",
            "user.email=ci@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ]);
        git(&["rev-parse", "HEAD"])
    };
    let base = commit();
    fs::write(
        root.join("README.md"),
        "# 新说明\n[English](README.en.md)\n",
    )
    .unwrap();
    (base, commit())
}

fn execution_proof(head: &str, full: bool) -> serde_json::Value {
    use serde_json::json;
    let image = if full { "success" } else { "skipped" };
    let mut needs = json!({
        "security-audit":{"result":"success","outputs":{
            "verified_backend":head, "supply_chain":"success", "deployment_source":"success",
            "deployment_required":full.to_string(), "deployment_build":image, "deployment_image":image
        }}
    });
    for job in [
        "preflight-python",
        "rust-gate",
        "resource-gate",
        "integration",
        "windows-smoke",
    ] {
        if !full {
            needs[job] = json!({"result":"skipped"});
            continue;
        }
        let mut proof = json!({"verified_backend":head});
        if job != "integration" {
            proof["frontend_commit"] = json!("1".repeat(40));
            proof["frontend_repository"] = json!("owner/ryframe-vue3");
        }
        needs[job] = json!({"result":"success","outputs":proof});
    }
    needs
}

fn bind_plan(head: &str, full: bool, mut outputs: serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    outputs["backend_commit"] = json!(head);
    outputs["language_check"] = json!("success");
    for field in ["workflow_check", "preflight_check"] {
        outputs[field] = json!(if full { "success" } else { "skipped" });
    }
    if full {
        outputs["windows_backend_commit"] = json!(head);
        outputs["preflight_frontend_repository"] = json!("owner/ryframe-vue3");
        outputs["preflight_frontend_commit"] = json!("1".repeat(40));
    }
    let mut needs = execution_proof(head, full);
    needs["plan"] = json!({"result":"success","outputs":outputs});
    needs
}

#[test]
fn documentation_plan_and_required_recheck_the_event_and_reject_missing_security() {
    use serde_json::json;
    use std::fs;
    let temp = super::temporary_directory();
    let root = temp.path().join("checkout");
    let (base, head) = documentation_commits(&root);
    let event = temp.path().join("event.json");
    let outputs = temp.path().join("plan.txt");
    let input = temp.path().join("required.json");
    for (name, action, payload) in [
        ("push", "", json!({"before": base})),
        (
            "pull_request",
            "synchronize",
            json!({"action":"synchronize","pull_request":{"base":{"sha":base},"head":{"sha":head}}}),
        ),
    ] {
        fs::write(&event, payload.to_string()).unwrap();
        fs::write(&outputs, "").unwrap();
        let run = |args: &[&str]| {
            super::xtask_command()
                .current_dir(&root)
                .args(["check", "ci"])
                .env_remove("GITHUB_ACTIONS")
                .env_remove("GITHUB_WORKFLOW")
                .env_remove("GITHUB_TOKEN")
                .env("GITHUB_REPOSITORY_OWNER", "owner")
                .args(args)
                .env("GITHUB_OUTPUT", &outputs)
                .env(
                    "GITHUB_REF",
                    if name == "push" {
                        "refs/heads/main"
                    } else {
                        "refs/pull/1/merge"
                    },
                )
                .env("GITHUB_EVENT_PATH", &event)
                .env("GITHUB_EVENT_NAME", name)
                .env("GITHUB_EVENT_ACTION", action)
                .env("GITHUB_SHA", &head)
                .output()
                .unwrap()
        };
        let plan = run(&["plan", "--base-sha", &base]);
        assert!(plan.status.success(), "{plan:?}");
        let mut flags = fs::read_to_string(&outputs)
            .unwrap()
            .lines()
            .map(|line| {
                let (key, value) = line.split_once('=').unwrap();
                (key.to_owned(), value.to_owned())
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(flags.remove("extended_cgroup").as_deref(), Some("true"));
        assert_eq!(flags.remove("extended_full_stack").as_deref(), Some("true"));
        let full = name == "push";
        if full {
            // 无可信历史时，main 的说明文字也必须完整回退。
            assert_eq!(flags.remove("scope_base").as_deref(), Some("full"));
            assert_eq!(flags.remove("scope_digest").as_deref(), Some("full"));
            assert_eq!(flags["consumer_contract"], "false");
            for job in ["preflight", "rust_gate", "resource_gate", "integration"] {
                assert_eq!(flags[job], "true");
            }
        } else {
            assert!(flags.values().all(|flag| flag == "false"));
        }
        assert_eq!(flags.len(), 5);
        let mut plan = json!(flags);
        if full {
            plan["scope_base"] = json!("full");
            plan["scope_digest"] = json!("full");
        }
        let needs = bind_plan(&head, full, plan);
        let required = |needs: &serde_json::Value| {
            fs::write(
                &input,
                json!({"event":name,"action":action,"needs":needs}).to_string(),
            )
            .unwrap();
            run(&["required", "--input", input.to_str().unwrap()])
        };
        let ok = required(&needs);
        assert!(ok.status.success(), "{ok:?}");
        let mut missing = needs.clone();
        missing.as_object_mut().unwrap().remove("security-audit");
        assert!(!required(&missing).status.success());
        for result in ["skipped", "failure", "cancelled"] {
            let mut failed = needs.clone();
            failed["security-audit"]["result"] = json!(result);
            assert_eq!(required(&failed).status.code(), Some(1));
        }
        if full {
            let mut stale = needs.clone();
            stale["plan"]["outputs"]["scope_digest"] = json!("stale");
            assert!(!required(&stale).status.success());
            let mut forged = needs;
            forged["plan"]["outputs"]["preflight_frontend_repository"] =
                json!("other/ryframe-vue3");
            for job in ["preflight-python", "windows-smoke"] {
                forged[job]["outputs"]["frontend_repository"] = json!("other/ryframe-vue3");
            }
            assert!(!required(&forged).status.success());
        } else {
            fs::write(
                &event,
                json!({"action":"edited","pull_request":{"base":{"sha":base},"head":{"sha":head}}})
                    .to_string(),
            )
            .unwrap();
            assert!(!required(&needs).status.success());
            fs::write(&event, "{}").unwrap();
            assert!(!required(&needs).status.success());
        }
    }
}

// 每个进程独立探测 sccache。仅两种已知探测结果和合法的 metadata 耗时可不同。
fn required_output(stdout: &str) -> (&str, &str) {
    let (before, rest) = stdout.split_once("\n✓ ").expect("缺少 metadata 成功耗时");
    assert!(before.contains("→ cargo metadata --format-version 1 --no-deps --locked --offline"));
    let (elapsed, after) = rest.split_once("s\n").expect("缺少耗时单位");
    let (seconds, tenth) = elapsed.split_once('.').expect("耗时缺少小数点");
    assert!(!seconds.is_empty() && seconds.bytes().all(|b| b.is_ascii_digit()));
    assert!(tenth.len() == 1 && tenth.as_bytes()[0].is_ascii_digit());
    assert!(!after.contains("\n✓ ") && !after.starts_with("✓ "));
    let normalized = [
        "\n使用 sccache 复用 Rust 编译缓存。",
        "\n未检测到可正常运行的 sccache，使用 Cargo 本地缓存继续执行。",
    ]
    .into_iter()
    .find_map(|suffix| before.strip_suffix(suffix));
    (normalized.unwrap_or(before), after)
}

#[test]
fn required_output_only_normalizes_known_cache_probes_and_elapsed_time() {
    let make = |probe: &str, elapsed: &str| {
        format!(
            "→ cargo metadata --format-version 1 --no-deps --locked --offline\n{probe}\n✓ {elapsed}s\nRequired"
        )
    };
    let first = make("使用 sccache 复用 Rust 编译缓存。", "0.1");
    let second = make(
        "未检测到可正常运行的 sccache，使用 Cargo 本地缓存继续执行。",
        "1.5",
    );
    assert_eq!(required_output(&first), required_output(&second));
    assert_ne!(
        required_output(&first),
        required_output(&make("未知结果", "0.1"))
    );
    assert_ne!(
        required_output(&first),
        required_output(&second.replace("Required", "missing"))
    );
}

#[test]
fn required_ci_command_preserves_usage_and_task_failure_exit_codes() {
    let directory = super::temporary_directory();
    let root = directory.path().join("checkout");
    let (_, head) = documentation_commits(&root);
    let valid = bind_plan(
        &head,
        true,
        serde_json::json!({
            "preflight":"true","rust_gate":"true","resource_gate":"true",
            "integration":"true","consumer_contract":"false"
        }),
    )
    .to_string();
    // 无比较范围的标签推送保留完整计划和 metadata 路径。main 无证据回退由上例覆盖。
    let invoke = |args: &[&str]| {
        super::xtask_command()
            .current_dir(&root)
            .args(args)
            .env_remove("GITHUB_ACTIONS")
            .env_remove("GITHUB_WORKFLOW")
            .env_remove("GITHUB_TOKEN")
            .env("GITHUB_REPOSITORY_OWNER", "owner")
            .env_remove("GITHUB_OUTPUT")
            .env_remove("GITHUB_EVENT_PATH")
            .env("GITHUB_EVENT_NAME", "push")
            .env("GITHUB_REF", "refs/tags/v1.0.0")
            .env("GITHUB_SHA", &head)
            .output()
            .unwrap()
    };
    let success = invoke(&[
        "check",
        "ci",
        "required",
        "--event",
        "push",
        "--action",
        "",
        "--needs-json",
        &valid,
    ]);
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    let stdout = String::from_utf8(success.stdout).unwrap();
    assert!(
        stdout.contains("开始 CI 原子任务：ci.required-jobs"),
        "{stdout}"
    );
    assert!(stdout.contains("Required 汇总校验通过"), "{stdout}");
    let input = directory.path().join("required 中文.json");
    std::fs::write(
        &input,
        format!(r#"{{"event":"push","action":null,"needs":{valid}}}"#),
    )
    .unwrap();
    let file_success = invoke(&[
        "check",
        "ci",
        "required",
        "--input",
        input.to_str().unwrap(),
    ]);
    assert!(
        file_success.status.success(),
        "{}",
        String::from_utf8_lossy(&file_success.stderr)
    );
    let file_stdout = String::from_utf8(file_success.stdout).unwrap();
    assert_eq!(required_output(&file_stdout), required_output(&stdout));

    let mut invalid: serde_json::Value = serde_json::from_str(&valid).unwrap();
    invalid["rust-gate"]["result"] = serde_json::json!("failure");
    let failed = invalid.to_string();
    let failure = invoke(&[
        "check",
        "ci",
        "required",
        "--event",
        "push",
        "--needs-json",
        &failed,
    ]);
    assert_eq!(failure.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&failure.stderr).contains("rust-gate 期望 success，实际 failure")
    );
    std::fs::write(
        &input,
        format!(r#"{{"event":"push","action":"","needs":{failed}}}"#),
    )
    .unwrap();
    let file_failure = invoke(&[
        "check",
        "ci",
        "required",
        "--input",
        input.to_str().unwrap(),
    ]);
    assert_eq!(file_failure.status.code(), Some(1));
    assert_eq!(file_failure.stderr, failure.stderr);
}
