//! 复制后处理私有 stdin 协议的真实进程边界。
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn invoke(raw: &[u8], extra: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("__clone-post-process")
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(raw).unwrap();
    child.wait_with_output().unwrap()
}
fn call(operation: &str, payload: Value) -> Output {
    invoke(
        &serde_json::to_vec(&json!({"operation":operation,"payload":payload})).unwrap(),
        &[],
    )
}
fn rejected(output: Output) {
    assert_eq!(output.status.code(), Some(1));
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains("Private-Secret"));
    let value: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value.as_object().unwrap().len(), 2)
}

#[test]
fn command_plan_uses_bound_tool_and_never_serializes_credentials() {
    let backend = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let tool = PathBuf::from(env!("CARGO_BIN_EXE_xtask"));
    let bytes = std::fs::read(&tool).unwrap();
    let output = call(
        "command",
        json!({"backend":backend,"run_dir":backend.join(".local-tests/run"),"attempt":4,"kind":"quota-apply","output":backend.join(".local-tests/run/seed-runtime/attempt-0004"),"tool":{"path":tool,"sha256":hex::encode(Sha256::digest(bytes))},"registration":{"identity_plan":{"path":backend.join(".local-tests/plan.json"),"sha256":"a".repeat(64)},"password":"Private-Secret"},"configuration":null}),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains("Private-Secret"));
    let value: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["ok"], true);
    assert!(
        value["result"]["argv"]
            .as_array()
            .unwrap()
            .contains(&json!("--quota-mode"))
    );
}

#[test]
fn native_bridge_waits_for_stdin_and_rejects_wrong_grant_without_leaks() {
    let backend = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let tool = Path::new(env!("CARGO_BIN_EXE_xtask"));
    let tool_sha256 = hex::encode(Sha256::digest(fs::read(tool).unwrap()));
    let local = backend.join(".local-tests");
    fs::create_dir_all(&local).unwrap();
    let temporary = tempfile::Builder::new()
        .prefix("native-producer-gate-")
        .tempdir_in(local)
        .unwrap();
    let directory = temporary.path();
    let plan = directory.join("plan.json");
    let plan_bytes = b"{}\n";
    fs::write(&plan, plan_bytes).unwrap();
    let plan_sha256 = hex::encode(Sha256::digest(plan_bytes));
    let output = directory.join("seed-runtime/attempt-0001");
    fs::create_dir_all(&output).unwrap();

    for (kind, mode_flag) in [
        ("quota-plan", "--quota-mode"),
        ("department-plan", "--department-mode"),
    ] {
        let planned = call(
            "command",
            json!({"backend":backend,"run_dir":directory,"attempt":1,"kind":kind,"output":output,
                "tool":{"path":tool,"sha256":tool_sha256},
                "registration":{"identity_plan":{"path":plan,"sha256":plan_sha256}},"configuration":null}),
        );
        assert!(planned.status.success(), "{kind}");
        let response: Value = serde_json::from_slice(&planned.stdout).unwrap();
        assert_eq!(response["ok"], true, "{kind}");
        let argv = &response["result"]["argv"];
        assert_eq!(
            *argv,
            json!([
                tool,
                "__identity-bridge",
                "--run-dir",
                directory,
                "--attempt",
                "1",
                mode_flag,
                "plan",
                "--identity-plan",
                plan,
                "--identity-plan-sha256",
                plan_sha256
            ]),
            "{kind}"
        );
        reject_wrong_bridge_grant(backend, directory, argv.as_array().unwrap(), kind);
        assert!(fs::read_dir(&output).unwrap().next().is_none(), "{kind}");
    }
}

fn reject_wrong_bridge_grant(backend: &Path, directory: &Path, argv: &[Value], kind: &str) {
    let sentinel = "Native-Bridge-Secret-Sentinel!123";
    let mut command = Command::new(argv[0].as_str().unwrap());
    command
        .args(argv[1..].iter().map(|value| value.as_str().unwrap()))
        .current_dir(backend)
        .env_clear()
        .env("APP_ENV", "test")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = BridgeChild(Some(command.spawn().unwrap()));
    let running = child.0.as_mut().unwrap();
    thread::sleep(Duration::from_millis(100));
    assert!(running.try_wait().unwrap().is_none(), "{kind}");

    let grant = json!({"id":1,"operation":"initialize","run_dir":directory.join("other"),
        "attempt":1,"password":sentinel});
    let deadline = Instant::now() + Duration::from_secs(10);
    {
        let mut stdin = running.stdin.take().unwrap();
        writeln!(stdin, "{grant}").unwrap();
    }
    while running.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "{kind} 未在 10 秒内退出");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(Instant::now() <= deadline, "{kind} 未在 10 秒内退出");
    let result = child.0.take().unwrap().wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{kind}");
    let sentinel = sentinel.as_bytes();
    for stream in [&result.stdout, &result.stderr] {
        assert!(
            !stream.windows(sentinel.len()).any(|part| part == sentinel),
            "{kind}"
        );
    }
    let response: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(response["id"], 1, "{kind}");
    assert_eq!(response["ok"], false, "{kind}");
}

struct BridgeChild(Option<Child>);

impl Drop for BridgeChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

#[test]
fn retired_shortcuts_are_rejected_as_unknown_operations() {
    for operation in ["recover-identity-lock", "runtime-proof"] {
        let output = call(operation, Value::Null);
        assert_eq!(output.status.code(), Some(1), "{operation}");
        assert!(output.stderr.is_empty(), "{operation}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            response,
            json!({"ok":false,"error_type":"PostProcessError"}),
            "{operation}"
        );
    }
}

#[test]
fn duplicate_invalid_oversized_unknown_and_argument_requests_fail_closed() {
    for raw in [Vec::new(),br#"{"operation":"command","operation":"runtime-proof","payload":{"password":"Private-Secret"}}"#.to_vec(),vec![0xff],vec![b' ';1024*1024+1],serde_json::to_vec(&json!({"operation":"unknown","payload":{"password":"Private-Secret"}})).unwrap()]{rejected(invoke(&raw,&[]));}
    rejected(invoke(b"", &["Private-Secret"]));
}
