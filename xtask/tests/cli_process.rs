//! 通过实际二进制验证公开入口，避免解析测试遗漏 main 的退出码。

#[path = "cli_process/check_scope.rs"]
mod check_scope;

#[path = "cli_process/security_reports.rs"]
mod security_reports;

#[path = "cli_process/frontend_source.rs"]
mod frontend_source;
#[path = "cli_process/required.rs"]
mod required;

use std::process::{Command, Output};

fn temporary_directory() -> tempfile::TempDir {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local-tests/cli-process");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn xtask_command() -> Command {
    let command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    #[cfg(windows)]
    {
        let mut command = command;
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
        command
    }
    #[cfg(not(windows))]
    command
}

fn invoke(arguments: &[&str]) -> Output {
    xtask_command()
        .args(arguments)
        .env_remove("GITHUB_OUTPUT")
        .output()
        .unwrap()
}

#[test]
fn default_backend_plan_does_not_require_frontend_checkout() {
    let output = invoke(&[
        "check",
        "--full",
        "--plan",
        "--frontend-dir",
        ".local-tests/frontend-absent-for-plan",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("rust.backend-workspace-gates"));
    assert!(!text.contains("任务 frontend.dependencies"));
    assert!(!text.contains("任务 contract.consumer"));
    let all = invoke(&[
        "check",
        "--scope",
        "all",
        "--plan",
        "--frontend-dir",
        ".local-tests/frontend-absent-for-plan",
    ]);
    assert!(!all.status.success());
    let error = String::from_utf8_lossy(&all.stderr);
    assert!(error.contains("config/tools.toml"));
    assert!(error.contains("frontend-absent-for-plan"));
}

#[test]
fn full_plan_exposes_rust_deployment_and_permission_policy_nodes() {
    let output = invoke(&["check", "--full", "--plan"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("任务 policy.deployment-assets"), "{text}");
    assert!(text.contains("任务 policy.permission-routes"), "{text}");
    assert!(text.contains("调用=check_deployment_assets"), "{text}");
    assert!(text.contains("调用=check_permission_routes"), "{text}");
    assert!(text.contains("任务 policy.backend-complete"), "{text}");
    assert!(text.contains("供应链"), "{text}");
    assert!(!text.contains("tools/python/check_deployment_assets.py"));
    assert!(!text.contains("tools/python/check_permission_routes.py"));
    assert!(!text.contains("tools/python/check_supply_chain.py"));
}

#[test]
fn full_plan_lists_the_rust_python_environment_without_spawning_it() {
    let output = xtask_command()
        .args(["check", "--full", "--plan"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("任务 python.environment"), "{text}");
    assert!(text.contains("调用=validate_python_environment"), "{text}");
    assert!(!text.contains("无法执行一次性子进程输出协议"), "{text}");
}

#[test]
fn rust_gate_plan_reports_exact_workspace_commands_without_running_the_gate() {
    let fixture = temporary_directory();
    let target = fixture.path().join("new cargo target");
    let frontend = fixture.path().join("absent frontend");
    let output = xtask_command()
        .args([
            "check",
            "ci",
            "rust-gate",
            "--jobs",
            "6",
            "--test-jobs",
            "4",
            "--target-dir",
            target.to_str().unwrap(),
            "--frontend-dir",
            frontend.to_str().unwrap(),
            "--plan",
        ])
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let backend = target.join("backend");
    let resource = target.join("resource");
    let backend = backend.to_str().unwrap();
    assert_eq!(
        plan,
        serde_json::json!({
            "profile":"standard",
            "jobs":{"total":6,"backend":4,"resource":2,"test":4},
            "targets":{"backend":backend,"resource":resource},
            "workspace_commands":{
                "clippy":["clippy","--locked","--target-dir",backend,"--workspace","--all-targets",
                    "--all-features","--jobs","4","--","-D","warnings","-D","clippy::redundant_clone"],
                "minimal":["check","--locked","--target-dir",backend,"--workspace","--no-default-features",
                    "--all-targets","--jobs","4"],
                "test":["test","--locked","--target-dir",backend,"--workspace","--all-features","--jobs","4"],
                "worker_lib":["test","--locked","--target-dir",backend,"-p","ryframe","--no-default-features",
                    "--features","bin-worker","--lib","--jobs","4"]
            }
        })
    );
    assert!(!target.exists());
    assert!(!frontend.exists());
}

fn invoke_with_environment(arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    xtask_command()
        .args(arguments)
        .envs(environment.iter().copied())
        .env_remove("GITHUB_OUTPUT")
        .env_remove("RYFRAME_CI_FRONTEND_REF")
        .output()
        .unwrap()
}

#[test]
fn invalid_public_arguments_exit_two_before_running_tasks() {
    for arguments in [
        ["verify"].as_slice(),
        ["verify", "--help"].as_slice(),
        ["help", "unknown"].as_slice(),
        ["check", "--scope", "unknown"].as_slice(),
        ["build", "--write"].as_slice(),
        ["build", "--plan", "--plan"].as_slice(),
        ["generate", "api", "--commit", "HEAD"].as_slice(),
        ["data", "unknown"].as_slice(),
        ["check", "recovery", "runtime", "restart"].as_slice(),
        [
            "check",
            "recovery",
            "monitoring",
            "start",
            "--binding",
            "binding.json",
        ]
        .as_slice(),
        [
            "check",
            "recovery",
            "monitoring",
            "status",
            "--binding",
            "binding.json",
            "--write",
        ]
        .as_slice(),
        ["check", "ci", "required"].as_slice(),
        ["check", "ci", "security"].as_slice(),
        ["check", "ci", "security", "source", "extra"].as_slice(),
        ["check", "release"].as_slice(),
        ["check", "release", "--tag", "v0.12.1"].as_slice(),
        ["check", "perf", "cgroup", "run"].as_slice(),
        [
            "check",
            "perf",
            "cgroup",
            "cleanup",
            "--output",
            "../outside",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "deployment",
            "source",
            "--base",
            "base",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "deployment",
            "image",
            "--base",
            "",
            "--head",
            "",
            "--image",
            "invalid image",
            "--expected-commit",
            "0123456789abcdef0123456789abcdef01234567",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "required",
            "--event",
            "push",
            "--needs-json",
            "not-json",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "required",
            "--event",
            "pull_request",
            "--action",
            "closed",
            "--needs-json",
            "{}",
        ]
        .as_slice(),
    ] {
        let result = invoke(arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn resource_gate_replay_invalid_manifest_exits_two_before_loading_roles() {
    let fixture = temporary_directory();
    let manifest = fixture.path().join("manifest.json");
    std::fs::write(
        &manifest,
        r#"{"formatVersion":2,"targetedCommand":["targeted"],"fullCommand":["full"],"cases":[]}"#,
    )
    .unwrap();
    let output = xtask_command()
        .args([
            "check",
            "ci",
            "resource-gate",
            "replay",
            "--manifest",
            manifest.to_str().unwrap(),
            "--work-dir",
            ".local-tests/resource-gate-replay/configuration-error",
            "--report",
            ".local-tests/resource-gate-replay/configuration-error.json",
            "--frontend-dir",
            ".",
        ])
        .env_remove("GITHUB_OUTPUT")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("至少需要 20"), "{error}");
    assert!(error.contains("配置错误"), "{error}");
}

#[test]
fn migration_history_invalid_arguments_exit_two_before_running_tasks() {
    for arguments in [
        ["data", "migrate", "reconcile"].as_slice(),
        ["data", "migrate", "check", "--trusted-ref"].as_slice(),
        [
            "data",
            "migrate",
            "check",
            "--require-frozen",
            "--require-frozen",
        ]
        .as_slice(),
    ] {
        let result = invoke(arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn migration_history_cli_preserves_read_only_success_and_failure_exit_codes() {
    let data_help = invoke(&["data", "--help"]);
    assert!(data_help.status.success());
    let help = String::from_utf8(data_help.stdout).unwrap();
    assert!(help.contains("data migrate check"), "{help}");
    assert!(help.contains("data migrate freeze"), "{help}");
    assert!(help.contains("data migrate reconcile --write"), "{help}");

    let lock_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("catalog/migrations.lock.toml");
    let before = std::fs::read(&lock_path).unwrap();
    let checked = invoke(&["data", "migrate", "check", "--require-frozen"]);
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let stdout = String::from_utf8(checked.stdout).unwrap();
    assert!(
        stdout.contains("迁移历史校验通过：源码、注册与迁移锁文件一致"),
        "{stdout}"
    );
    assert_eq!(std::fs::read(lock_path).unwrap(), before);

    let failed = invoke(&[
        "data",
        "migrate",
        "check",
        "--require-frozen",
        "--trusted-ref",
        "bad ref",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("迁移历史校验失败"),
        "{}",
        String::from_utf8_lossy(&failed.stderr)
    );
}

#[test]
fn invalid_data_arguments_exit_two_before_starting_cargo() {
    for arguments in [
        ["data", "backup", "register", "--manifest", "relative.json"].as_slice(),
        [
            "data",
            "reset",
            "execute",
            "--plan-hash",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "--confirm-reset",
            "RESET scope database",
        ]
        .as_slice(),
    ] {
        let result = invoke(arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn invalid_release_values_exit_two_before_running_tasks() {
    let output = std::env::temp_dir().join("release-cli-invalid.json");
    let output = output.to_string_lossy().into_owned();
    let common = [
        "check",
        "release",
        "ci",
        "--backend-repository",
        "owner/backend",
        "--frontend-repository",
        "owner/frontend",
        "--backend-sha",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "--frontend-sha",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "--tag",
        "v0.12.1",
        "--timeout",
        "5400",
        "--output",
        output.as_str(),
    ];
    for (index, invalid) in [
        (4, "owner/backend/extra"),
        (4, "_owner/backend"),
        (8, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        (8, "0000000000000000000000000000000000000000"),
        (12, "v01.2.3"),
        (12, "v1.2.3-rc.1"),
        (14, "0"),
        (14, "not-a-timeout"),
        (14, "14401"),
        (16, "relative.json"),
    ] {
        let mut arguments = common;
        arguments[index] = invalid;
        let result = invoke(&arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
        assert!(result.stdout.is_empty());
    }
    let unpaired_oid = [
        common.as_slice(),
        [
            "--backend-tag-oid",
            "cccccccccccccccccccccccccccccccccccccccc",
        ]
        .as_slice(),
    ]
    .concat();
    let result = invoke(&unpaired_oid);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));

    let relative_frontend = [
        common.as_slice(),
        ["--frontend-dir", "relative-frontend"].as_slice(),
    ]
    .concat();
    let result = invoke(&relative_frontend);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
}

#[test]
fn release_plan_uses_registered_tasks_without_spawning_or_writing() {
    let output = std::env::temp_dir().join(format!(
        "ryframe-release-plan-{}-不存在/source.json",
        std::process::id()
    ));
    assert!(!output.parent().unwrap().exists());
    let missing_frontend = std::env::temp_dir().join(format!(
        "ryframe-release-frontend-{}-不存在",
        std::process::id()
    ));
    let result = xtask_command()
        .args([
            "check",
            "release",
            "source",
            "--tag",
            "v0.12.1",
            "--backend-repository",
            "owner/backend",
            "--backend-commit",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--frontend-repository",
            "owner/frontend",
            "--frontend-commit",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "--manifest-path",
            output.to_str().unwrap(),
            "--frontend-dir",
            missing_frontend.to_str().unwrap(),
            "--plan",
        ])
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(stdout.contains("发布核验计划：source"), "{stdout}");
    assert!(stdout.contains("任务 release.source"), "{stdout}");
    assert!(!stdout.contains("python.environment"), "{stdout}");
    assert!(!output.parent().unwrap().exists());
    assert!(!missing_frontend.exists());
}

#[test]
fn invalid_security_report_arguments_exit_two_before_running_tasks() {
    for arguments in [
        ["check", "ci", "security", "report", "cyclonedx"].as_slice(),
        [
            "check",
            "ci",
            "security",
            "report",
            "cyclonedx",
            "--unknown",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "report",
            "cyclonedx",
            "--input",
            "one",
            "--input",
            "two",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "report",
            "cyclonedx",
            "--require-reproducible",
            "--require-reproducible",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "report",
            "trivy",
            "--input",
            "relative.json",
        ]
        .as_slice(),
        [
            "check",
            "ci",
            "security",
            "report",
            "trivy",
            "--input",
            "report.json",
            "--require-reproducible",
        ]
        .as_slice(),
    ] {
        let result = invoke(arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误"));
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn required_ci_command_preserves_usage_and_task_failure_exit_codes() {
    let valid = r#"{"plan":{"result":"success","outputs":{"backend_commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","preflight":"true","rust_gate":"true","resource_gate":"true","integration":"true","consumer_contract":"false","preflight_frontend_repository":"owner/frontend","preflight_frontend_commit":"1111111111111111111111111111111111111111"}},"preflight-python":{"result":"success"},"rust-gate":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frontend_commit":"1111111111111111111111111111111111111111"}},"resource-gate":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frontend_commit":"1111111111111111111111111111111111111111"}},"integration":{"result":"success","outputs":{"verified_backend":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},"windows-smoke":{"result":"success"},"security-audit":{"result":"success"}}"#;
    let success = invoke(&[
        "check",
        "ci",
        "required",
        "--event",
        "push",
        "--action",
        "",
        "--needs-json",
        valid,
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
    let directory = temporary_directory();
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
    assert_eq!(file_success.stdout, stdout.as_bytes());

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

#[test]
fn recovery_help_uses_the_actual_stage_parser_without_creating_requested_output() {
    let output = std::env::temp_dir().join(format!(
        "ryframe-recovery-help-{}-未创建/output.json",
        std::process::id()
    ));
    assert!(!output.parent().unwrap().exists());
    let result = xtask_command()
        .env("PYTHONIOENCODING", "utf-8")
        .args(["check", "recovery", "runtime", "register", "--output"])
        .arg(&output)
        .arg("--help")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("--target-plan"), "{text}");
    assert!(text.contains("--output"), "{text}");
    assert!(!output.parent().unwrap().exists());
    for (arguments, expected) in [
        (
            ["check", "recovery", "runtime", "--help"].as_slice(),
            "cargo xtask check recovery runtime",
        ),
        (
            ["check", "recovery", "fresh-target", "-h"].as_slice(),
            "首个缺失操作为只读 verify",
        ),
        (
            ["check", "recovery", "clone", "-h"].as_slice(),
            "cargo xtask check recovery clone",
        ),
        (
            ["check", "recovery", "source", "comparison-verify", "--help"].as_slice(),
            "--receipt",
        ),
        (
            ["check", "recovery", "dataset-prepare", "--help"].as_slice(),
            "--verify-existing <绝对文件>",
        ),
        (
            ["check", "recovery", "monitoring", "start", "--help"].as_slice(),
            "--binding <绝对文件>",
        ),
    ] {
        let result = invoke_with_environment(arguments, &[("PYTHONIOENCODING", "utf-8")]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(text.contains(expected), "{text}");
    }
}

#[test]
fn fresh_target_rejects_invalid_public_arguments_before_any_write() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local-tests/fresh-target-cli-process-未创建")
        .to_string_lossy()
        .into_owned();
    assert!(!std::path::Path::new(&workspace).exists());
    let command = |values: &[&str]| values.iter().map(ToString::to_string).collect::<Vec<_>>();
    let invalid = [
        command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--operation",
            "status",
            "--write",
        ]),
        command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--operation",
            "prepare",
            "--write",
        ]),
        command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--workspace",
            &workspace,
            "--operation",
            "status",
        ]),
        command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--operation",
            "status",
            "--unknown",
        ]),
        command(&[
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--operation",
        ]),
    ];
    for arguments in invalid {
        let result = xtask_command().args(&arguments).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误："));
        assert!(!std::path::Path::new(&workspace).exists());
    }

    let status = xtask_command()
        .env("PYTHONIOENCODING", "utf-8")
        .args([
            "check",
            "recovery",
            "fresh-target",
            "--workspace",
            &workspace,
            "--operation",
            "status",
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let stdout = String::from_utf8(status.stdout).unwrap();
    assert!(stdout.contains("fresh_target_unregistered"));
    assert!(
        !stdout.contains(&workspace),
        "路径不应作为 argv 出现在进程日志中"
    );
    assert!(!std::path::Path::new(&workspace).exists());
}

#[test]
fn reference_and_restore_inputs_reject_public_argument_errors_with_exit_two() {
    for arguments in [
        ["check", "recovery", "dataset", "--plan", "outside.json"].as_slice(),
        [
            "check",
            "recovery",
            "check-existing",
            "--plan",
            ".local-tests/missing.json",
            "--write",
        ]
        .as_slice(),
        [
            "check",
            "recovery",
            "damage",
            "--plan",
            ".local-tests/missing.json",
            "--backup-root",
            ".local-tests",
            "--artifact",
            "../control.sql",
            "--write",
        ]
        .as_slice(),
        ["check", "recovery", "inputs", "reference", "--side", "base"].as_slice(),
        [
            "check",
            "recovery",
            "inputs",
            "bindings",
            "--reference-plan",
            ".local-tests/missing.json",
            "--reference-plan",
            ".local-tests/other.json",
        ]
        .as_slice(),
    ] {
        let result = invoke(arguments);
        assert_eq!(result.status.code(), Some(2), "参数：{arguments:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("参数错误："));
    }

    for (arguments, expected) in [
        (
            ["check", "recovery", "plan", "--help"].as_slice(),
            "check recovery restore",
        ),
        (
            ["check", "recovery", "inputs", "product", "--help"].as_slice(),
            "inputs product",
        ),
    ] {
        let result = invoke_with_environment(arguments, &[("PATH", "")]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains(expected));
    }
}

#[test]
fn build_plan_preserves_effective_parameters_without_spawning_or_writing() {
    let missing_frontend = std::env::temp_dir().join(format!(
        "ryframe-build-plan-{}-不存在 空格",
        std::process::id()
    ));
    assert!(!missing_frontend.exists());
    let missing_frontend = missing_frontend.to_string_lossy().into_owned();
    let result = xtask_command()
        .args([
            "build",
            "--profile",
            "dev",
            "--real",
            "--plan",
            "--frontend-dir",
            missing_frontend.as_str(),
        ])
        .env("PATH", "")
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(
        output.contains("构建计划：profile=dev，real=true"),
        "{output}"
    );
    assert!(output.contains("任务 backend-api：角色=API"), "{output}");
    assert!(
        output.contains("任务 backend-worker：角色=Worker"),
        "{output}"
    );
    assert!(output.contains("--target-dir target/build"), "{output}");
    assert!(
        output.contains("--features bin-api --bin ryframe"),
        "{output}"
    );
    assert!(
        output.contains("--features bin-worker --bin ryframe-worker"),
        "{output}"
    );
    assert!(output.contains("jobs=继承 Cargo 有效配置"), "{output}");
    assert!(output.contains("输入=Cargo 工作区清单"), "{output}");
    assert!(output.contains("角色=前端生产产物"), "{output}");
    assert!(output.contains("corepack pnpm build --real"), "{output}");
    assert!(output.contains(&missing_frontend), "{output}");
    assert!(!std::path::Path::new(&missing_frontend).exists());
}
