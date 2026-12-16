use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};
pub fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn encode(value: &Value, spaced: bool) -> String {
    let text = serde_json::to_string(value).unwrap();
    let mut output = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in text.chars() {
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        if !c.is_ascii() {
            for unit in c.encode_utf16(&mut [0; 2]) {
                use std::fmt::Write;
                write!(output, "\\u{unit:04x}").unwrap();
            }
        } else {
            output.push(c);
        }
        if spaced && !quoted && matches!(c, ',' | ':') {
            output.push(' ');
        }
        escaped = quoted && c == '\\' && !escaped;
    }
    output
}
pub fn hash(value: &Value) -> String {
    sha(encode(value, false).as_bytes())
}
fn canonical(path: &Path) -> PathBuf {
    let path = fs::canonicalize(path).unwrap();
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }
    #[cfg(not(windows))]
    {
        path
    }
}
fn executable() -> &'static Path {
    static FIXTURE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &FIXTURE
        .get_or_init(|| {
            let directory = tempfile::tempdir_in(local()).unwrap();
            let executable = directory
                .path()
                .join(format!("worker 替身{}", std::env::consts::EXE_SUFFIX));
            let mut command = Command::new("rustc");
            command
                .args([
                    "--edition=2024",
                    "--crate-name=worker_fixture",
                    "-C",
                    "debuginfo=0",
                ])
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/fixtures/full_stack_worker.rs"),
                )
                .arg("-o")
                .arg(&executable);
            if cfg!(windows) {
                command.args(["-C", "linker=rust-lld.exe"]);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            (directory, canonical(&executable))
        })
        .1
}
fn local() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local-tests/worker-native-tests");
    fs::create_dir_all(&path).unwrap();
    path
}
pub fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
pub fn write(path: impl AsRef<Path>, value: &Value) {
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
pub fn wait(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "等待进程证据超时");
        thread::sleep(Duration::from_millis(20));
    }
}

fn controller_exited(
    fixture: &Path,
    controller: &mut Child,
    status: std::process::ExitStatus,
) -> ! {
    let mut report = json!({"pid":controller.id(),"status":status.to_string(),
        "exit_code":status.code(),"success":status.success(),"stdout":{"received":false},"stderr":{"received":false}});
    let streams = [
        (
            "stdout",
            controller
                .stdout
                .take()
                .map(|stream| Box::new(stream) as Box<dyn Read + Send>),
        ),
        (
            "stderr",
            controller
                .stderr
                .take()
                .map(|stream| Box::new(stream) as Box<dyn Read + Send>),
        ),
    ];
    let (sender, receiver) = mpsc::channel();
    let mut pending = 0;
    for (name, stream) in streams {
        let Some(stream) = stream else {
            report[name] = json!({"missing":true});
            continue;
        };
        pending += 1;
        let sender = sender.clone();
        thread::spawn(move || {
            let mut bytes = vec![];
            let error = stream
                .take(65537)
                .read_to_end(&mut bytes)
                .err()
                .map(|error| format!("{:?}", error.kind()));
            let overflow = bytes.len() > 65536;
            bytes.truncate(65536);
            let _ = sender.send((name, bytes, overflow, error));
        });
    }
    drop(sender);
    let until = Instant::now() + Duration::from_secs(2);
    for _ in 0..pending {
        let Ok((name, bytes, overflow, error)) =
            receiver.recv_timeout(until.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        let path = fixture.join(format!("start-controller-{name}.log"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        report[name] = json!({"received":true,"path":path,"captured_bytes":bytes.len(),"overflow":overflow,"read_error":error});
    }
    let path = fixture.join("start-controller-exit.json");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    serde_json::to_writer_pretty(&mut file, &report).unwrap();
    file.write_all(b"\n").unwrap();
    file.sync_all().unwrap();
    panic!(
        "启动控制器在产品启动标记前提前退出（{status}）；保留诊断 {}",
        path.display()
    );
}

#[derive(Clone, Copy)]
pub enum Role {
    Api,
    Worker,
}
impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Worker => "worker",
        }
    }
}

pub struct Fixture {
    pub temporary: Option<tempfile::TempDir>,
    pub backend: PathBuf,
    pub run: PathBuf,
    pub port: u16,
    pub api_port: u16,
    pub binary: PathBuf,
    role: Role,
}
impl Fixture {
    pub fn new(mode: &str) -> Self {
        Self::with_role(mode, Role::Worker)
    }
    pub fn with_role(mode: &str, role: Role) -> Self {
        let temporary = tempfile::tempdir_in(local()).unwrap();
        let backend = canonical(temporary.path());
        let run = backend.join("runtime 空格");
        fs::create_dir(&run).unwrap();
        let worker_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = worker_listener.local_addr().unwrap().port();
        let api_listener = match role {
            Role::Api => Some(std::net::TcpListener::bind("127.0.0.1:0").unwrap()),
            Role::Worker => None,
        };
        let api_port = api_listener
            .as_ref()
            .map_or(8080, |listener| listener.local_addr().unwrap().port());
        drop(worker_listener);
        let binary = backend.join(format!("{}{}", role.name(), std::env::consts::EXE_SUFFIX));
        fs::copy(executable(), &binary).unwrap();
        let api = binary.clone();
        let worker = match role {
            Role::Api => {
                let path = backend.join(format!("worker{}", std::env::consts::EXE_SUFFIX));
                fs::copy(executable(), &path).unwrap();
                path
            }
            Role::Worker => binary.clone(),
        };
        let app = match role {
            Role::Api => format!("[app]\nhost=\"127.0.0.1\"\nport={api_port}\n"),
            Role::Worker => "[app]\nport=8080\n".into(),
        };
        let mut digests = vec![];
        for (name, id) in [("config", 3), ("worker-config", 2)] {
            let directory = run.join(name);
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("app.toml"), "").unwrap();
            fs::write(directory.join("app.test.toml"),format!("scope_id=\"worker-native-tests\"\nsnowflake_worker_id={id}\n{app}[jobs]\nmode=\"external\"\nhealth_host=\"127.0.0.1\"\nhealth_port={port}\n")).unwrap();
            let files = json!({"app.toml":sha(b""),"app.test.toml":sha(&fs::read(directory.join("app.test.toml")).unwrap())});
            digests.push(sha(encode(&json!({"environment":{"APP_ENV":"test"},"config_directory":directory,"files":files}),true).as_bytes()));
        }
        write(
            run.join("binaries.json"),
            &json!({"ryframe":api,"ryframe-worker":worker,"ryframe-reset":binary,"ryframe-migrate":binary}),
        );
        let api_artifact = json!({"path":api,"sha256":sha(&fs::read(&api).unwrap())});
        let worker_artifact = json!({"path":worker,"sha256":sha(&fs::read(&worker).unwrap())});
        write(
            run.join("runtime.json"),
            &json!({"format_version":1,"backend_root":backend,"scope_id":"worker-native-tests","api_config_dir":run.join("config"),"worker_config_dir":run.join("worker-config"),"api_configuration_sha256":digests[0],"worker_configuration_sha256":digests[1],"configuration_sha256":sha(encode(&json!(digests),true).as_bytes()),"worker_ready_url":format!("http://127.0.0.1:{port}/readyz"),"artifacts":{"api":api_artifact,"worker":worker_artifact}}),
        );
        fs::write(run.join("mode"), mode).unwrap();
        Self {
            temporary: Some(temporary),
            backend,
            run,
            port,
            api_port,
            binary,
            role,
        }
    }
    pub fn command(&self, action: &str, timeout: f64) -> Child {
        let (entry, kind, operation) = match self.role {
            Role::Worker => (
                "__full-stack-worker",
                "ryframe-full-stack-worker",
                "control",
            ),
            Role::Api => (
                "__full-stack-process",
                "ryframe-full-stack-process",
                "role-control",
            ),
        };
        let mut arguments =
            json!({"action":action,"backend":self.backend,"directory":self.run,"timeout":timeout});
        if let Role::Api = self.role {
            arguments["role"] = json!("api");
        }
        let input =
            json!({"format_version":1,"kind":kind,"operation":operation,"arguments":arguments});
        let mut child = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg(entry)
            .env("APP_ENV", "test")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&input).unwrap())
            .unwrap();
        child
    }
    pub fn wait_started(&self, controller: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let marker = self.run.join(format!("{}-started", self.role.name()));
        while !marker.exists() {
            if let Some(status) = controller.try_wait().unwrap() {
                controller_exited(&self.backend, controller, status);
            }
            assert!(Instant::now() < deadline, "等待进程证据超时");
            thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn control(&self, action: &str, timeout: f64) -> (bool, Value) {
        let output = self.command(action, timeout).wait_with_output().unwrap();
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (
            output.status.success(),
            serde_json::from_slice(&output.stdout).unwrap(),
        )
    }
    #[track_caller]
    pub fn assert_start_lock_released(&self, scenario: &'static str, response: &Value) {
        let lock = self.run.join("worker-control.lock");
        assert!(
            !lock.exists(),
            "Worker 启动场景 {scenario} 后控制锁未释放，证据目录 {:?}，阶段摘要 {}",
            self.run,
            timeout_cleanup_diagnostic(&self.run, &lock, response)
        );
    }
    #[track_caller]
    pub fn ok(&self, action: &str) -> Value {
        let started = Instant::now();
        let (ok, value) = self.control(action, 5.0);
        if !ok && action == "start" && matches!(self.role, Role::Worker) {
            let lock = self.run.join("worker-control.lock");
            panic!(
                "Worker 启动在 {:?} 后失败，控制与成员证据摘要 {}",
                started.elapsed(),
                timeout_cleanup_diagnostic(&self.run, &lock, &value)
            );
        }
        assert!(ok, "{value}; evidence={:?}", self.run);
        value["result"].clone()
    }
    pub fn tree(&self) -> Value {
        read(self.run.join(format!("{}-tree.json", self.role.name())))
    }
    pub fn archive(&self, id: &Value) -> PathBuf {
        self.run
            .join(format!("{}-control-receipts", self.role.name()))
            .join(id.as_str().unwrap())
    }
    pub fn gone(&self, pid: u32) {
        wait(|| !super::process_liveness::process_is_running(pid));
    }
}

fn timeout_cleanup_diagnostic(run: &Path, lock: &Path, response: &Value) -> Value {
    let files = [
        "owner.json",
        "request.json",
        "candidate.json",
        "supervisor.json",
        "progress.json",
        "result.json",
        "preparation-failed.json",
    ]
    .into_iter()
    .map(|name| (name, lock.join(name).is_file()))
    .collect::<BTreeMap<_, _>>();
    let owner = timeout_receipt(&lock.join("owner.json"));
    let id = owner["operation_id"]
        .as_str()
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let proof = |step| id.map(|id| run.join(format!("worker-members-{id}-{step}.json")));
    let stopped_path = proof("stopped");
    let stopped = stopped_path.as_deref().map_or(Value::Null, timeout_receipt);
    let result = timeout_receipt(&lock.join("result.json"));
    let preparation = timeout_receipt(&lock.join("preparation-failed.json"));
    let progress = timeout_receipt(&lock.join("progress.json"));
    let message = response["message"].as_str();
    let fixed_message = timeout_label(
        &response["message"],
        &[
            "受监督进程原生核验失败；保留收据与锁，核对正式工具和输入后显式恢复",
            "Worker成员监督器启动未确认",
            "Worker启动授权未确认；保留候选、成员关闭证明和控制锁",
            "Worker候选与实际监督进程不匹配",
            "Worker监督候选登记前成员监督器已退出",
            "Worker后台启动结果未知；使用status或reconcile核对，不自动重放",
            "Worker启动失败；已保留原始失败收据和完整成员关闭证明",
        ],
    );
    json!({
        "response": {
            "ok": response["ok"].as_bool(),
            "error": timeout_label(&response["error"], &["WorkerRejected"]),
            "message": fixed_message,
            "message_sha256": message.map(|text| sha(text.as_bytes())),
        },
        "lock_files": files,
        "progress_phase": timeout_label(&progress["phase"], &["launching", "started"]),
        "result": {
            "outcome": timeout_label(&result["outcome"], &["failed", "succeeded"]),
            "error_type": timeout_label(&result["error_type"], &["WorkerControlFailed"]),
            "readiness_timeout": result["error"] == "Worker就绪超时；已退出启动监督器，等待完整成员关闭证明",
        },
        "preparation_failure": timeout_preparation_detail(&preparation["detail"]),
        "member_proof": {
            "owner_id_bound": id.is_some(),
            "ready_present": proof("ready").is_some_and(|path| path.is_file()),
            "stopped_present": stopped_path.is_some_and(|path| path.is_file()),
            "status": timeout_label(&stopped["status"], &["stopped", "failed"]),
            "error_type": timeout_label(&stopped["error_type"], &["MemberCleanupFailed"]),
        },
    })
}

fn timeout_preparation_detail(detail: &Value) -> Value {
    json!({
        "stage": timeout_label(&detail["stage"], &[
            "runtime_input", "request_contract", "member_spawn", "member_identity",
            "member_observation", "ready_publication", "candidate_publication", "supervisor_before_candidate",
        ]),
        "cause": timeout_label(&detail["cause"], &[
            "permission_denied", "not_found", "address_in_use", "other_io",
            "runtime_changed", "request_mismatch", "member_exited", "unknown",
        ]),
        "os_code": detail["os_code"].as_i64().and_then(|code| i32::try_from(code).ok()),
        "cause_sha256": detail["cause_sha256"].as_str()
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
    })
}

fn timeout_label(value: &Value, known: &[&'static str]) -> Option<&'static str> {
    known
        .iter()
        .copied()
        .find(|label| value.as_str() == Some(*label))
}

fn timeout_receipt(path: &Path) -> Value {
    const MAX_BYTES: u64 = 64 * 1024;
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_BYTES) {
        return Value::Null;
    }
    fs::File::open(path)
        .ok()
        .and_then(|file| serde_json::from_reader(file.take(MAX_BYTES)).ok())
        .unwrap_or(Value::Null)
}

#[test]
fn timeout_cleanup_diagnostic_redacts_unlisted_evidence() {
    let temporary = tempfile::tempdir_in(local()).unwrap();
    let run = temporary.path();
    let lock = run.join("worker-control.lock");
    fs::create_dir(&lock).unwrap();
    let id = "0123456789abcdef0123456789abcdef";
    let private = "synthetic-private-config-value";
    let message = "synthetic-unlisted-controller-message";
    let cause_hash = "c".repeat(64);
    fs::write(
        run.join("app.test.toml"),
        format!("value = \"{private}\"\n"),
    )
    .unwrap();
    write(lock.join("owner.json"), &json!({"operation_id":id}));
    write(lock.join("request.json"), &json!({"config_value":private}));
    let detail = json!({"stage":"member_spawn","cause":"permission_denied",
        "os_code":5,"cause_sha256":cause_hash});
    let mut preparation = json!({"detail":detail});
    preparation["detail"]["unlisted_config_value"] = json!(private);
    write(lock.join("preparation-failed.json"), &preparation);
    write(
        run.join(format!("worker-members-{id}-stopped.json")),
        &json!({"status":"failed","error_type":"MemberCleanupFailed","config_value":private}),
    );

    let summary = timeout_cleanup_diagnostic(
        run,
        &lock,
        &json!({"ok":false,"error":"WorkerRejected","message":message}),
    );
    assert_eq!(summary["preparation_failure"], detail);
    assert!(summary["progress_phase"].is_null());
    for phase in ["launching", "started", private] {
        fs::write(
            lock.join("progress.json"),
            json!({"phase":phase, "identity":private}).to_string(),
        )
        .unwrap();
        let diagnostic = timeout_cleanup_diagnostic(run, &lock, &Value::Null);
        assert!(!diagnostic.to_string().contains(private));
        assert_eq!(
            diagnostic["progress_phase"].as_str(),
            (phase != private).then_some(phase)
        );
    }
    assert_eq!(summary["lock_files"]["request.json"], true);
    assert_eq!(summary["member_proof"]["ready_present"], false);
    assert_eq!(summary["member_proof"]["stopped_present"], true);
    assert_eq!(summary["member_proof"]["status"], "failed");
    assert_eq!(summary["member_proof"]["error_type"], "MemberCleanupFailed");
    assert_eq!(summary["response"]["error"], "WorkerRejected");
    assert!(summary["response"]["message"].is_null());
    assert_eq!(
        summary["response"]["message_sha256"],
        sha(message.as_bytes())
    );
    let serialized = summary.to_string();
    assert!(!serialized.contains(message));
    assert!(!serialized.contains(private));
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Some(temporary) = self.temporary.take() {
                let _ = temporary.keep();
            }
            return;
        }
        if !std::thread::panicking() {
            let _ = self.control("stop", 3.0);
        }
        // 失败诊断保留小收据；绝不从测试之外推断待回收资源。
        if self
            .run
            .join(format!("{}-tree.json", self.role.name()))
            .exists()
        {
            let tree = self.tree();
            let control = self.run.join(format!(
                "{}-tree-{}-control.json",
                self.role.name(),
                tree["operation_id"].as_str().unwrap()
            ));
            if !control.exists() {
                write(
                    control,
                    &json!({"format_version":1,"kind":"full-stack-process-tree-control","operation_id":tree["operation_id"],"mode":"crash","requested_at_ns":1}),
                );
            }
            for name in ["process", "supervisor", "monitor"] {
                let pid = tree[name]["pid"].as_u64().unwrap() as u32;
                wait(|| !super::process_liveness::process_is_running(pid));
            }
        }
    }
}
