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
    fs::create_dir(root.join("xtask")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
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

#[test]
fn documentation_plan_and_required_recheck_the_event_and_reject_missing_security() {
    use serde_json::json;
    use std::fs;
    let temp = super::temporary_directory();
    let root = temp.path();
    let (base, head) = documentation_commits(root);
    let event = root.join("event.json");
    let outputs = root.join("plan.txt");
    let input = root.join("required.json");
    for (name, action, payload) in [
        ("push", "", json!({"before": base})),
        (
            "pull_request",
            "synchronize",
            json!({"pull_request":{"base":{"sha":base},"head":{"sha":head}}}),
        ),
    ] {
        fs::write(&event, payload.to_string()).unwrap();
        fs::write(&outputs, "").unwrap();
        let run = |args: &[&str]| {
            super::xtask_command()
                .current_dir(root)
                .args(["check", "ci"])
                .args(args)
                .env("GITHUB_OUTPUT", &outputs)
                .env("GITHUB_REF", "refs/heads/main")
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
        assert_eq!(flags.len(), 5);
        assert!(flags.values().all(|flag| flag == "false"));
        flags.insert("backend_commit".into(), head.clone());
        let mut needs = json!({"plan":{"result":"success","outputs":flags},"security-audit":{"result":"success"}});
        for job in [
            "preflight-python",
            "rust-gate",
            "resource-gate",
            "integration",
            "windows-smoke",
        ] {
            needs[job] = json!({"result":"skipped"});
        }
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
        fs::write(&event, "{}").unwrap();
        assert!(!required(&needs).status.success());
    }
}

// 两次独立运行的 metadata 耗时允许不同，仍要求各有一条合法耗时并逐字比较其余输出。
fn required_output(stdout: &str) -> (&str, &str) {
    let (before, rest) = stdout.split_once("\n✓ ").expect("缺少 metadata 成功耗时");
    assert!(before.contains("→ cargo metadata --format-version 1 --no-deps --locked --offline"));
    let (elapsed, after) = rest.split_once("s\n").expect("缺少耗时单位");
    let (seconds, tenth) = elapsed.split_once('.').expect("耗时缺少小数点");
    assert!(!seconds.is_empty() && seconds.bytes().all(|b| b.is_ascii_digit()));
    assert!(tenth.len() == 1 && tenth.as_bytes()[0].is_ascii_digit());
    assert!(!after.contains("\n✓ ") && !after.starts_with("✓ "));
    (before, after)
}

#[test]
fn required_ci_command_preserves_usage_and_task_failure_exit_codes() {
    let valid = r#"{"plan":{"result":"success","outputs":{"backend_commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","preflight":"true","rust_gate":"true","resource_gate":"true","integration":"true","consumer_contract":"false","preflight_frontend_repository":"owner/frontend","preflight_frontend_commit":"1111111111111111111111111111111111111111"}},"preflight-python":{"result":"success"},"rust-gate":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frontend_commit":"1111111111111111111111111111111111111111"}},"resource-gate":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frontend_commit":"1111111111111111111111111111111111111111"}},"integration":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},"windows-smoke":{"result":"success"},"security-audit":{"result":"success"}}"#;
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD^{commit}"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let head = String::from_utf8(output.stdout).unwrap();
    let head = head.trim();
    // 固定为无比较范围的完整推送，不继承宿主 CI 的事件和分支。
    let invoke = |args: &[&str]| {
        super::xtask_command()
            .args(args)
            .env_remove("GITHUB_OUTPUT")
            .env_remove("GITHUB_EVENT_PATH")
            .env("GITHUB_EVENT_NAME", "push")
            .env("GITHUB_REF", "refs/heads/main")
            .env("GITHUB_SHA", head)
            .output()
            .unwrap()
    };
    let valid = valid.replace("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", head);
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
    let directory = super::temporary_directory();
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

    let failed = valid.replacen(
        r#""rust-gate":{"result":"success""#,
        r#""rust-gate":{"result":"failure""#,
        1,
    );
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
