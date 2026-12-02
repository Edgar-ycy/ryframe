use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::clone::native::{
        digest,
        export::transport::{CommandOutput, CommandSpec, Transport},
        json as json_io,
        lifecycle::manifest,
        s3::app_configuration,
        target_verify::{
            database::{self, model},
            input::{TargetContext, request_configuration},
        },
    },
};

#[path = "target_database_native/prefix.rs"]
mod prefix;
#[path = "target_database_native/publication.rs"]
mod publication;

const SCOPE: &str = "database-native-fixture";
const KEYS: [&str; 4] = ["shared-control", "shared", "dedicated-a", "dedicated-b"];
const UUID: &str = "67cd8d4a-fe90-11ef-98fd-5847ca786499";
const INVALID_UTF8: &[u8] = b"fixture-secret\xff\n";

struct Fixture {
    _directory: tempfile::TempDir,
    context: TargetContext,
}

impl Fixture {
    fn new() -> Self {
        let backend = crate::workspace::root_dir();
        fs::create_dir_all(backend.join(".local-tests")).unwrap();
        let directory = tempfile::Builder::new()
            .prefix("target-database-native-")
            .tempdir_in(backend.join(".local-tests"))
            .unwrap();
        let root = directory.path();
        let execution = root.join("execution");
        fs::create_dir(&execution).unwrap();
        for relative in [
            "sql/ryframe_config.sql",
            "crates/ryframe-tenant-db/src/migration/m20260820_000000_tenant_baseline.rs",
        ] {
            let path = execution.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::copy(backend.join(relative), path).unwrap();
        }
        let generated = execution.join("crates/ryframe-tenant-db/src/generated/catalog.rs");
        fs::create_dir_all(generated.parent().unwrap()).unwrap();
        fs::write(
            generated,
            "pub static GENERATED_TENANT_DATA_TABLES: &[TenantDataTableDescriptor] = &[];\n",
        )
        .unwrap();
        let defaults = root.join("mysql.cnf");
        fs::write(&defaults, "[client]\nhost=127.0.0.1\nport=3306\nuser=fixture\npassword=fixture-secret\nssl-mode=DISABLED\n").unwrap();
        let databases = KEYS.iter().map(|key| json!({"key": key, "kind": if *key == "shared-control" { "combined" } else { "tenant" },
            "mode": if key.starts_with("dedicated-") { "dedicated" } else { "shared" }, "server_uuid": UUID,
            "database": format!("physical_{}", key.replace('-', "_")), "defaults_file": defaults, "defaults_sha256": digest::file(&defaults).unwrap().sha256})).collect::<Vec<_>>();
        let target = json!({"scope_id": SCOPE, "databases": databases, "s3": {"endpoint": "http://127.0.0.1:29200", "region": "us-east-1", "access_key": "access-fixture", "secret_key": "secret-fixture"}});
        let config = execution.join("config");
        fs::create_dir(&config).unwrap();
        fs::write(config.join("app.toml"), config_text(&databases)).unwrap();
        fs::write(config.join("app.test.toml"), "# 明确选择测试环境\n").unwrap();
        let mut selected = target.clone();
        selected["runtime_dir"] = json!(root.join("runtime"));
        selected["api_url"] = json!("http://127.0.0.1:18210");
        for db in selected["databases"].as_array_mut().unwrap() {
            db["host"] = json!("127.0.0.1");
            db["port"] = json!(3306);
        }
        let review = json!({"scopes": {"seed": selected}});
        let review_path = root.join("review.json");
        json_io::write_new(&review_path, &review).unwrap();
        let mut review_binding = bound(&review_path);
        review_binding["canonical_sha256"] = json!(digest::plan_hash(&review).unwrap());
        let tool = root.join("tool.exe");
        fs::write(&tool, "explicit-fake-tool").unwrap();
        let maintenance = json!({"source": {"snapshot": {"head": "a".repeat(40)}, "worktree_fingerprint": format!("sha256:{}", "b".repeat(64))},
            "artifacts": {"tenant-data": {"executable": tool, "sha256": digest::file(&tool).unwrap().sha256}}});
        let build = root.join("build.json");
        json_io::write_new(&build, &maintenance).unwrap();
        let request = json!({"target": target, "side": "seed", "review": review_binding, "maintenance_build": bound(&build),
            "execution_backend": {"path": execution}, "config_dir": config,
            "tools": {"mysql": {"path": tool, "sha256": digest::file(&tool).unwrap().sha256}}});
        let environment = BTreeMap::from([
            ("APP_ENV".into(), "test".into()),
            ("MYSQL_PWD".into(), "must-remove".into()),
        ]);
        let observation_dir = root.join("observations");
        fs::create_dir(&observation_dir).unwrap();
        let context = TargetContext {
            backend,
            run_dir: root.join("run"),
            manifest: json!({}),
            target_dir: root.join("target"),
            initialized_path: root.join("initialized.json"),
            initialized_binding: json!({}),
            initialized: json!({}),
            request_path: root.join("request.json"),
            request,
            environment,
            observation_dir,
        };
        Self {
            _directory: directory,
            context,
        }
    }

    fn database(&self, key: &str) -> Value {
        self.context
            .databases()
            .unwrap()
            .into_iter()
            .find(|db| db["key"] == key)
            .unwrap()
    }

    fn raw(&self, key: &str) -> Value {
        let db = self.database(key);
        let combined = db["kind"] == "combined";
        let (copied, expected, kept) =
            model::table_sets(&self.context.execution_backend().unwrap(), combined).unwrap();
        let table = |name: &String| {
            let rows = if name == "ryframe_resource_ownership" {
                if combined { 2 } else { 1 }
            } else if (kept.contains(name) && !copied.contains(name))
                || name == "biz_tenant_target_slot"
            {
                1
            } else {
                0
            };
            json!({"table": name, "rows": rows, "sha256": digest::plan_hash(&json!({"table": name, "rows": rows})).unwrap()})
        };
        json!({"scope_id": SCOPE, "control_schema_fingerprint": "c".repeat(16), "tenant_schema_fingerprint": "d".repeat(64),
            "target": {"database": {"key": key, "kind": db["kind"], "database": db["database"], "server_uuid": UUID, "shared": db["mode"] == "shared", "placements": [],
                "tables": expected.difference(&kept).map(table).collect::<Vec<_>>()}, "preserved_tables": kept.iter().map(table).collect::<Vec<_>>()}})
    }
}

fn config_text(databases: &[Value]) -> String {
    let mut text = format!(
        "scope_id={}\n[database.primary]\nhost=\"127.0.0.1\"\nport=3306\ndatabase={}\nusername=\"fixture\"\npassword=\"fixture-secret\"\ntls_mode=\"disabled\"\n[object_storage]\nbackend=\"rustfs\"\nendpoint=\"http://127.0.0.1:29200\"\nregion=\"us-east-1\"\naccess_key=\"access-fixture\"\nsecret_key=\"secret-fixture\"\nuse_ssl=false\n",
        json!(SCOPE),
        databases[0]["database"]
    );
    for db in &databases[1..] {
        text.push_str(&format!("[[tenant_data.targets]]\nkey={}\nkind=\"mysql\"\nmode={}\nhost=\"127.0.0.1\"\nport=3306\ndatabase={}\nusername=\"fixture\"\npassword=\"fixture-secret\"\ntls_mode=\"disabled\"\n", db["key"], db["mode"], db["database"]));
    }
    text.push_str("\n[auth]\njwt_secret=\"jwt-fixture-private\"\n[bootstrap]\nadmin_password=\"Strong!Admin123\"\n[redis]\npassword=\"redis-fixture-private\"\n");
    text
}

fn bound(path: &Path) -> Value {
    let digest = digest::file(path).unwrap();
    json!({"path": path, "bytes": digest.bytes, "sha256": digest.sha256})
}

struct Fake<'a> {
    fixture: &'a Fixture,
    effect: &'a str,
    inventories: Cell<usize>,
    identities: Cell<usize>,
    owners: Cell<usize>,
    order: RefCell<Vec<String>>,
}

impl<'a> Fake<'a> {
    fn new(fixture: &'a Fixture, effect: &'a str) -> Self {
        Self {
            fixture,
            effect,
            inventories: Cell::new(0),
            identities: Cell::new(0),
            owners: Cell::new(0),
            order: RefCell::new(Vec::new()),
        }
    }

    fn cli(&self, spec: &CommandSpec) -> Result<Vec<u8>> {
        let count = self.inventories.get() + 1;
        self.inventories.set(count);
        assert_eq!(spec.args[0], "--config-dir");
        assert_eq!(
            spec.args[1],
            self.fixture.context.request["config_dir"].as_str().unwrap()
        );
        let key = &spec.args[4];
        self.order.borrow_mut().push(key.clone());
        let mut raw = self.fixture.raw(key);
        if self.effect == "round" && count == 5 {
            raw["target"]["database"]["placements"] =
                json!([{"tenant_id": "17", "generation": 1, "switch_token": "new-token"}]);
        }
        if self.effect == "schema" && count == 2 {
            raw["control_schema_fingerprint"] = json!("e".repeat(16));
        }
        json_io::write_new(Path::new(&spec.args[6]), &raw)?;
        if self.effect == "extra" && count == 8 {
            fs::write(spec.work_dir.join("injected.json"), "{}")?;
        }
        if self.effect == "raw-change" && count == 8 {
            fs::write(spec.work_dir.join("before-target-shared.json"), "{}")?;
        }
        if self.effect == "binding" && count == 1 {
            let config =
                PathBuf::from(self.fixture.context.request["config_dir"].as_str().unwrap())
                    .join("app.toml");
            let mut content = fs::read_to_string(&config)?;
            content.push_str("\n# 采集期间配置变化\n");
            fs::write(config, content)?;
        }
        Ok(b"fixture-secret secret-fixture access-fixture jwt-fixture-private Strong!Admin123 redis-fixture-private".to_vec())
    }
}

impl Transport for Fake<'_> {
    fn s3(
        &self,
        _: crate::recovery::clone::native::s3::Request,
    ) -> crate::Result<serde_json::Value> {
        panic!("该测试不允许对象存储调用")
    }

    fn run(&self, spec: CommandSpec) -> Result<CommandOutput> {
        assert_eq!(spec.cwd, self.fixture.context.execution_backend().unwrap());
        assert!(!spec.environment.contains_key("MYSQL_PWD"));
        assert_eq!(
            spec.environment["MYSQL_TEST_LOGIN_FILE"],
            spec.work_dir.join("unused-login.cnf").display().to_string()
        );
        let mut stdout = if spec
            .args
            .get(2)
            .is_some_and(|arg| arg == "target-inventory")
        {
            self.cli(&spec)?
        } else {
            let name = spec
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--database="))
                .unwrap();
            let db = self
                .fixture
                .context
                .databases()?
                .into_iter()
                .find(|db| db["database"] == name)
                .unwrap();
            if spec.args.last().unwrap() == "SELECT @@server_uuid, DATABASE();" {
                self.identities.set(self.identities.get() + 1);
                if self.effect == "both-empty"
                    || (["empty", "empty-stderr"].contains(&self.effect)
                        && self.identities.get() == 1)
                {
                    Vec::new()
                } else if self.effect == "whitespace" {
                    b"\n".to_vec()
                } else if self.effect == "invalid-utf8" {
                    INVALID_UTF8.to_vec()
                } else {
                    format!(
                        "{}\t{name}\n",
                        if self.effect == "identity" {
                            "wrong-uuid"
                        } else {
                            UUID
                        }
                    )
                    .into_bytes()
                }
            } else {
                self.owners.set(self.owners.get() + 1);
                let scope = if self.effect == "owner"
                    || (self.effect == "late-owner" && self.owners.get() == 24)
                {
                    "wrong-scope"
                } else {
                    SCOPE
                };
                model::expected_owners(scope, db["kind"] == "combined")
                    .iter()
                    .map(|owner| {
                        format!(
                            "{}\t{}\t{}\n",
                            owner["resource_kind"].as_str().unwrap(),
                            scope,
                            owner["marker"].as_str().unwrap()
                        )
                    })
                    .collect::<String>()
                    .into_bytes()
            }
        };
        use crate::recovery::clone::native::export::transport::StdoutTarget;
        if let StdoutTarget::HeldFile { file, .. } = &spec.stdout {
            std::io::Write::write_all(&mut file.try_clone()?, &stdout)?;
            stdout.clear();
        }
        Ok(CommandOutput {
            status: success(),
            stdout,
            stderr: if self.effect == "empty-stderr" {
                b"fixture-secret".to_vec()
            } else {
                Vec::new()
            },
        })
    }
}

#[cfg(windows)]
fn success() -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(0)
}
#[cfg(unix)]
fn success() -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(0)
}

#[test]
fn two_rounds_eight_raw_outputs_and_physical_images() {
    let mut fixture = Fixture::new();
    let execution = fixture.context.execution_backend().unwrap();
    let configuration = execution.join(".local-tests/bound-E/config");
    fs::create_dir_all(configuration.parent().unwrap()).unwrap();
    fs::rename(execution.join("config"), &configuration).unwrap();
    fixture.context.request["config_dir"] = json!(configuration);
    let transport = Fake::new(&fixture, "none");
    let captured = database::capture_with(&fixture.context, &transport, &|| Ok(())).unwrap();
    assert_eq!(
        Path::new(
            captured.binding["configuration"]["directory"]
                .as_str()
                .unwrap()
        )
        .canonicalize()
        .unwrap(),
        fs::canonicalize(&configuration).unwrap()
    );
    assert_eq!(transport.inventories.get(), 8);
    assert_eq!(transport.identities.get(), 16);
    assert_eq!(transport.owners.get(), 24);
    assert_eq!(*transport.order.borrow(), KEYS.repeat(2));
    for key in KEYS {
        let raw = fixture.raw(key);
        let physical = raw["target"]["database"]["database"].as_str().unwrap();
        let observation = &captured.observations[physical];
        for table in [
            "biz_data_scope_owner",
            "biz_data_scope_dept",
            "biz_data_scope_projection",
        ] {
            let entry = raw["target"]["preserved_tables"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["table"] == table)
                .expect("产品 raw 保留投影元数据");
            assert_eq!(
                observation["tables"][table],
                json!({"rows":entry["rows"],"sha256":entry["sha256"]})
            );
            assert!(observation["preserved"].get(table).is_none());
        }
    }
    let receipt = json_io::read(Path::new(captured.receipt["path"].as_str().unwrap())).unwrap();
    assert_eq!(
        receipt["observations"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        ["dedicated-a", "dedicated-b", "shared", "shared-control"]
    );
    assert_eq!(
        captured.observations.keys().cloned().collect::<Vec<_>>(),
        [
            "physical_dedicated_a",
            "physical_dedicated_b",
            "physical_shared",
            "physical_shared_control"
        ]
    );
    for flag in [
        "producer_stopped_proven",
        "fresh_target_proven",
        "target_ready",
        "clone_verified",
        "restore_qualified",
    ] {
        assert_eq!(receipt[flag], false);
    }
    verify_evidence_files(&fixture.context.observation_dir, captured.evidence_files);
}

fn verify_evidence_files(observation: &Path, evidence_files: Vec<Value>) {
    for evidence in evidence_files {
        let path = observation
            .join("inventory")
            .join(evidence["path"].as_str().unwrap());
        let digest = digest::file(&path).unwrap();
        assert_eq!(evidence["bytes"], digest.bytes);
        assert_eq!(evidence["sha256"], digest.sha256);
        if path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("command-")
        {
            let value = fs::read_to_string(path).unwrap();
            for secret in [
                "fixture-secret",
                "secret-fixture",
                "access-fixture",
                "jwt-fixture-private",
                "Strong!Admin123",
                "redis-fixture-private",
            ] {
                assert!(!value.contains(secret), "命令收据必须脱敏所有文件凭据");
            }
        }
    }
}

#[test]
fn invalid_fresh_config_paths_and_toml_fail_before_any_resource_command() {
    for case in [
        "missing",
        "retired",
        "relative",
        "coordinator",
        "malformed",
        "selected-missing",
    ] {
        let mut fixture = Fixture::new();
        let request = &mut fixture.context.request;
        let directory = PathBuf::from(request["config_dir"].as_str().unwrap());
        match case {
            "missing" => {
                request.as_object_mut().unwrap().remove("config_dir");
            }
            "retired" => {
                let value = request
                    .as_object_mut()
                    .unwrap()
                    .remove("config_dir")
                    .unwrap();
                request["configuration_directory"] = value;
            }
            "relative" => request["config_dir"] = json!("config"),
            "coordinator" => {
                let config = fixture._directory.path().join("config");
                fs::create_dir(&config).unwrap();
                for name in ["app.toml", "app.test.toml"] {
                    fs::copy(directory.join(name), config.join(name)).unwrap();
                }
                request["config_dir"] = json!(config);
            }
            "malformed" => {
                fs::write(directory.join("app.test.toml"), "[invalid\n").unwrap();
            }
            "selected-missing" => {
                fs::remove_file(directory.join("app.test.toml")).unwrap();
            }
            _ => unreachable!(),
        }
        let fake = Fake::new(&fixture, "none");
        assert!(
            database::capture_with(&fixture.context, &fake, &|| Ok(())).is_err(),
            "{case}"
        );
        assert_eq!(fake.inventories.get(), 0, "{case}");
        assert_eq!(fake.identities.get(), 0, "{case}");
        assert_eq!(fake.owners.get(), 0, "{case}");
        assert!(fake.order.borrow().is_empty(), "{case}");
    }
}

#[test]
fn drift_unknown_evidence_and_actual_database_mismatch_fail_closed() {
    for effect in [
        "round",
        "schema",
        "extra",
        "raw-change",
        "binding",
        "identity",
        "owner",
        "late-owner",
        "whitespace",
        "empty-stderr",
        "both-empty",
    ] {
        let fixture = Fixture::new();
        assert!(
            database::capture_with(&fixture.context, &Fake::new(&fixture, effect), &|| Ok(()))
                .is_err(),
            "{effect}"
        );
        let output = fixture.context.observation_dir.join("inventory");
        assert!(!output.join("inventory.json").exists(), "{effect}");
        assert!(output.join("failure.json").is_file(), "{effect}");
        if effect == "late-owner" {
            assert!(output.join("after-target-dedicated-b.json").is_file());
        }
        if [
            "identity",
            "owner",
            "late-owner",
            "whitespace",
            "empty-stderr",
            "both-empty",
        ]
        .contains(&effect)
        {
            let failure = json_io::read(&output.join("failure.json")).unwrap();
            assert_eq!(failure["error_type"], "DatabaseVerificationError");
            assert!(
                failure["database_verification"]
                    .get("response_bytes")
                    .is_some()
            );
            assert!(!failure.to_string().contains("fixture-secret"));
        }
    }
}

#[test]
fn only_exact_empty_success_gets_one_identity_retry() {
    let fixture = Fixture::new();
    let fake = Fake::new(&fixture, "empty");
    let captured = database::capture_with(&fixture.context, &fake, &|| Ok(())).unwrap();
    assert_eq!(fake.identities.get(), 17);
    assert_eq!(fake.inventories.get(), 8);
    assert_eq!(
        captured
            .evidence_files
            .iter()
            .filter(|item| item["path"]
                .as_str()
                .unwrap()
                .starts_with("mysql-identity-retry-"))
            .count(),
        1
    );
}

#[test]
fn invalid_utf8_keeps_raw_stdout_and_failure_receipt_without_retry() {
    let fixture = Fixture::new();
    let transport = Fake::new(&fixture, "invalid-utf8");
    let Err(error) = database::capture_with(&fixture.context, &transport, &|| Ok(())) else {
        panic!("无效 UTF-8 不能通过库存核验");
    };
    assert_eq!(error.to_string(), "MySQL 核验输出不是 UTF-8");
    assert_eq!(transport.identities.get(), 1);
    let mysql = fs::read_dir(fixture.context.observation_dir.join("inventory"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| json_io::read(&path).unwrap())
        .find(|receipt| receipt["kind"] == "mysql-verification-output")
        .unwrap();
    assert_eq!(mysql["returncode"], 0);
    assert_eq!(mysql["error_type"], "UnicodeDecodeError");
    assert!(!mysql.to_string().contains("fixture-secret"));
    let raw = Path::new(mysql["stdout_file"]["path"].as_str().unwrap());
    assert_eq!(fs::read(raw).unwrap(), INVALID_UTF8);
    assert_eq!(mysql["stdout_file"], bound(raw));
}

fn native_inventory_request(
    backend: &Path,
    operation: &str,
    arguments: &Value,
) -> (ExitStatus, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg(crate::recovery::source::evidence::MARKER)
        .current_dir(backend)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"operation": operation, "arguments": arguments, "write": false});
    serde_json::to_writer(child.stdin.take().unwrap(), &request).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.stderr.is_empty());
    let response = serde_json::from_slice(&output.stdout).unwrap();
    (output.status, response)
}

#[test]
fn native_observation_protocol_preserves_all_four_target_results() {
    let fixture = Fixture::new();
    let execution = fixture.context.execution_backend().unwrap();
    for key in KEYS {
        let db = fixture.database(key);
        let raw = fixture.raw(key);
        let owners = model::expected_owners(SCOPE, key == "shared-control");
        let native = model::observation(&execution, &raw, &db, SCOPE, &owners).unwrap();
        let arguments = json!({"backend": execution, "value": raw, "declared": db,
            "scope": SCOPE, "ownership": owners});
        let (status, actual) = native_inventory_request(
            &fixture.context.backend,
            "copy-database-observation",
            &arguments,
        );
        assert!(status.success(), "{key}: {actual}");
        assert_eq!(actual, json!({"ok": true, "result": {"value": native}}));
    }
}

fn invalid_inventories(fixture: &Fixture) -> Vec<Value> {
    let original = fixture.raw("shared");
    let mut result = Vec::new();
    for rows in [json!(-1), json!(true), json!(1.5)] {
        let mut raw = original.clone();
        raw["target"]["database"]["tables"][0]["rows"] = rows;
        result.push(raw);
    }
    for sha in ["a".repeat(63), "A".repeat(64), "z".repeat(64)] {
        let mut raw = original.clone();
        raw["target"]["database"]["tables"][0]["sha256"] = json!(sha);
        result.push(raw);
    }
    for placements in [
        json!([{"tenant_id": "1", "generation": true, "switch_token": "token"}]),
        json!([{"tenant_id": "1", "generation": 0, "switch_token": "token"}]),
        json!([{"tenant_id": "1", "generation": -1, "switch_token": "token"}]),
        json!([{"tenant_id": "1", "generation": 1, "switch_token": "token"}, {"tenant_id": "1", "generation": 2, "switch_token": "next"}]),
    ] {
        let mut raw = original.clone();
        raw["target"]["database"]["placements"] = placements;
        result.push(raw);
    }
    let mut unknown = original.clone();
    unknown["target"]["database"]["tables"][0]["table"] = json!("unreviewed_table");
    result.push(unknown);
    let mut missing = original.clone();
    missing["target"]["database"]["tables"]
        .as_array_mut()
        .unwrap()
        .pop();
    result.push(missing);
    let mut overlap = original.clone();
    let kept = overlap["target"]["preserved_tables"][0].clone();
    overlap["target"]["database"]["tables"]
        .as_array_mut()
        .unwrap()
        .push(kept);
    result.push(overlap);
    let mut missing_kept = original.clone();
    missing_kept["target"]["preserved_tables"]
        .as_array_mut()
        .unwrap()
        .pop();
    result.push(missing_kept);
    let mut duplicate = original.clone();
    let first = duplicate["target"]["database"]["tables"][0].clone();
    duplicate["target"]["database"]["tables"]
        .as_array_mut()
        .unwrap()
        .push(first);
    result.push(duplicate);
    let mut owner_rows = original;
    owner_rows["target"]["preserved_tables"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|table| table["table"] == "ryframe_resource_ownership")
        .unwrap()["rows"] = json!(2);
    result.push(owner_rows);
    result
}

#[test]
fn malformed_tables_and_placements_are_rejected() {
    let fixture = Fixture::new();
    let db = fixture.database("shared");
    let owners = model::expected_owners(SCOPE, false);
    let cases = invalid_inventories(&fixture);
    for raw in cases {
        assert!(
            model::observation(
                &fixture.context.execution_backend().unwrap(),
                &raw,
                &db,
                SCOPE,
                &owners
            )
            .is_err()
        );
    }
    for key in ["shared-control", "shared"] {
        let db = fixture.database(key);
        let owners = model::expected_owners(SCOPE, key == "shared-control");
        for misplaced in [false, true] {
            let mut raw = fixture.raw(key);
            let kept = raw["target"]["preserved_tables"].as_array_mut().unwrap();
            let index = kept
                .iter()
                .position(|entry| entry["table"] == "biz_data_scope_projection")
                .unwrap();
            let projection = kept.remove(index);
            if misplaced {
                raw["target"]["database"]["tables"]
                    .as_array_mut()
                    .unwrap()
                    .push(projection);
            }
            assert!(
                model::observation(
                    &fixture.context.execution_backend().unwrap(),
                    &raw,
                    &db,
                    SCOPE,
                    &owners
                )
                .is_err()
            );
        }
    }
}

#[test]
fn fresh_only_restricts_biz_rows_and_external_fence_slot() {
    let fixture = Fixture::new();
    let db = fixture.database("shared");
    let owners = model::expected_owners(SCOPE, false);
    let image = model::observation(
        &fixture.context.execution_backend().unwrap(),
        &fixture.raw("shared"),
        &db,
        SCOPE,
        &owners,
    )
    .unwrap();
    assert!(model::fresh(&image, false).is_ok());
    for (name, rows) in [
        ("biz_tenant_fence", 1),
        ("biz_tenant_target_slot", 0),
        ("biz_data_scope_owner", 1),
    ] {
        let mut changed = image.clone();
        changed["tables"][name]["rows"] = json!(rows);
        assert!(model::fresh(&changed, false).is_err());
    }
    let mut control = image;
    control["tables"]["sys_user"] = json!({"rows": 123, "sha256": "a".repeat(64)});
    assert!(model::fresh(&control, true).is_ok());
    let mut logical = BTreeMap::new();
    let hash = digest::plan_hash(&json!({"rows":100_000,"content":"source-business"})).unwrap();
    for key in KEYS {
        let mut raw = fixture.raw(key);
        let entry = raw["target"]["preserved_tables"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|entry| entry["table"] == "biz_data_scope_owner")
            .unwrap();
        entry["rows"] = json!(100_000);
        entry["sha256"] = json!(hash);
        let image = model::observation(
            &fixture.context.execution_backend().unwrap(),
            &raw,
            &fixture.database(key),
            SCOPE,
            &model::expected_owners(SCOPE, key == "shared-control"),
        )
        .unwrap();
        logical.insert(key.into(), image);
    }
    let source =
        model::physical_images(&fixture.context.storage_inputs(), &logical, false).unwrap();
    for image in source.values() {
        assert_eq!(image["tables"]["biz_data_scope_owner"]["rows"], 100_000);
        assert_eq!(image["tables"]["biz_data_scope_owner"]["sha256"], hash);
    }
    assert!(model::physical_images(&fixture.context.storage_inputs(), &logical, true).is_err());
}

#[test]
fn native_saved_inventory_reverifies_all_eight_raw_files() {
    let fixture = Fixture::new();
    let captured =
        database::capture_with(&fixture.context, &Fake::new(&fixture, "none"), &|| Ok(())).unwrap();
    let context = &fixture.context;
    let receipt_path = Path::new(captured.receipt["path"].as_str().unwrap());
    let directory = receipt_path.parent().unwrap();
    assert_eq!(
        captured.inventory["inventories"].as_object().unwrap().len(),
        8
    );
    assert_eq!(captured.receipt, bound(receipt_path));
    let raw = BTreeMap::from(KEYS.map(|key| (key, fixture.raw(key))));
    let binding = expected_inventory_binding(context);
    assert_eq!(captured.binding, binding);
    let arguments = json!({"backend": context.backend, "descriptor": captured.receipt,
        "selected": {"scope_id": SCOPE, "databases": context.target()["databases"]},
        "execution": context.execution_backend().unwrap()});
    let mut snapshot = crate::clone_native_fixture::snapshot(directory);
    let invoke =
        || native_inventory_request(&context.backend, "copy-side-inventory-verify", &arguments);
    let (status, actual) = invoke();
    assert!(status.success(), "{actual}");
    assert_eq!(
        actual,
        json!({"ok":true,"result":{"value":{"receipt":json_io::read(receipt_path).unwrap(),
            "binding":binding,"databases":raw}}})
    );
    assert_eq!(snapshot, crate::clone_native_fixture::snapshot(directory));
    let tampered = directory.join("after-target-shared.json");
    let bytes = snapshot.get_mut(&tampered).unwrap();
    assert_eq!(bytes.pop(), Some(b'\n'));
    bytes.push(b' ');
    fs::write(&tampered, bytes.as_slice()).unwrap();
    assert_eq!(json_io::read(&tampered).unwrap(), raw["shared"]);
    let (status, rejected) = invoke();
    assert_eq!(status.code(), Some(1), "{rejected}");
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["error"]["category"], "SourceEvidenceRejected");
    let message = rejected["error"]["message"].as_str().unwrap();
    assert!(message.contains("原始输出摘要变化"), "{message}");
    assert_eq!(snapshot, crate::clone_native_fixture::snapshot(directory));
}

fn expected_inventory_binding(context: &TargetContext) -> Value {
    let execution = context.execution_backend().unwrap();
    let (directory, files) =
        request_configuration::fresh_files(&execution, &context.environment, &context.request)
            .unwrap();
    let load = |name: &str| {
        json_io::read(Path::new(context.request[name]["path"].as_str().unwrap())).unwrap()
    };
    let mut selected = context.target().clone();
    let review = load("review");
    let review_side = context.request["side"].as_str().unwrap();
    for name in ["runtime_dir", "api_url"] {
        selected[name] = review["scopes"][review_side][name].clone();
    }
    selected["s3"] = json!({"configuration": app_configuration::configuration_value(&execution, &directory, "test").unwrap()});
    let physical = crate::recovery::source::evidence::binding::physical(&json!({
        "backend":execution,"evidence_root":context.backend,"source":selected,"app_env":"test","config_dir":directory
    })).unwrap();
    let maintenance = digest::file(Path::new(
        context.request["maintenance_build"]["path"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    json!({"side":"target",
        "tools_plan_sha256":digest::plan_hash(&json!({"target":selected,"tools":context.request["tools"]})).unwrap(),
        "configuration":{"directory":manifest::path_text(&directory,"测试配置目录").unwrap(),"files":files,
            "environment_sha256":digest::plan_hash(&json!({"APP_ENV":"test"})).unwrap()},
        "physical":physical,"maintenance":{"bytes":maintenance.bytes,"sha256":maintenance.sha256},
        "source":load("maintenance_build")["source"]})
}

fn add_business_catalog(fixture: &Fixture) {
    let execution = fixture.context.execution_backend().unwrap();
    fs::write(
        execution.join("Cargo.toml"),
        "[workspace]\nmembers=[\"business\"]\n",
    )
    .unwrap();
    let package = execution.join("business");
    fs::create_dir_all(package.join("src/generated")).unwrap();
    fs::create_dir(package.join(".ryframe")).unwrap();
    fs::write(
        package.join("Cargo.toml"),
        "[package.metadata.ryframe]\nkind=\"business\"\nmodule=\"fixture\"\n",
    )
    .unwrap();
    let table = json!({"table": "biz_fixture_item", "copy_order": 1, "tenant_column": "tenant_id", "primary_key_cursor_columns": ["id"],
        "checksum_columns": ["id", "tenant_id"], "column_types": ["bigint", "bigint"], "has_generated_columns": false,
        "foreign_key_dependencies": [], "foreign_keys": [], "schema_canonical": "fixture-schema"});
    let catalog = package.join("src/generated/tenant_catalog.json");
    let resources = package.join("src/generated/resources.json");
    json_io::write_new(&catalog, &json!({"format_version": 1, "tables": [table]})).unwrap();
    json_io::write_new(&resources, &json!({"format_version": 1, "module": "fixture", "resources": [{"database": "tenant", "table": "biz_fixture_item"}]})).unwrap();
    let managed = format!(
        "[[entries]]\nresource=\"__catalog__\"\npath=\"src/generated/tenant_catalog.json\"\ncontent_hash=\"{}\"\n[[entries]]\nresource=\"__catalog__\"\npath=\"src/generated/resources.json\"\ncontent_hash=\"{}\"\n",
        digest::file(&catalog).unwrap().sha256,
        digest::file(&resources).unwrap().sha256
    );
    fs::write(package.join(".ryframe/generated.toml"), managed).unwrap();
    let ledger = execution.join("crates/ryframe-sdk/src/migration/ledger.rs");
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    fs::copy(
        fixture
            .context
            .backend
            .join("crates/ryframe-sdk/src/migration/ledger.rs"),
        ledger,
    )
    .unwrap();
}

#[test]
fn explicit_business_catalog_requires_the_business_table_and_ledger() {
    let fixture = Fixture::new();
    add_business_catalog(&fixture);
    let db = fixture.database("shared");
    let raw = fixture.raw("shared");
    let owners = model::expected_owners(SCOPE, false);
    let backend = fixture.context.execution_backend().unwrap();
    let native = model::observation(&backend, &raw, &db, SCOPE, &owners).unwrap();
    assert!(native["tables"].get("biz_fixture_item").is_some());
    assert!(
        native["preserved"]
            .get("ryframe_business_migration")
            .is_some()
    );
    for name in ["biz_fixture_item", "ryframe_business_migration"] {
        let mut missing = raw.clone();
        for field in ["/target/database/tables", "/target/preserved_tables"] {
            missing
                .pointer_mut(field)
                .unwrap()
                .as_array_mut()
                .unwrap()
                .retain(|table| table["table"] != name);
        }
        assert!(model::observation(&backend, &missing, &db, SCOPE, &owners).is_err());
    }
    use crate::recovery::clone::native::{business, catalog};
    let full = catalog::load_ordered(&backend, true).unwrap();
    let (full_control, full_tenant) = full.full.as_ref().unwrap();
    assert!(full_control.contains_key("ryframe_resource_ownership"));
    for table in [
        "ryframe_resource_ownership",
        "biz_fixture_item",
        "ryframe_business_migration",
    ] {
        assert!(full_tenant.contains_key(table));
    }
    assert_eq!(
        full_tenant.get("ryframe_business_migration").unwrap(),
        &business::ledger_column_pairs(&backend).unwrap()
    );
    let ledger = backend.join("crates/ryframe-sdk/src/migration/ledger.rs");
    assert!(full.sources.contains(&ledger));
    let bytes = fs::read(&ledger).unwrap();
    fs::remove_file(&ledger).unwrap();
    let filtered = catalog::load_ordered(&backend, false);
    let missing_full = catalog::load_ordered(&backend, true);
    fs::write(&ledger, bytes).unwrap();
    let filtered = filtered.unwrap();
    assert!(!filtered.sources.contains(&ledger));
    assert!(missing_full.is_err());
}

#[test]
fn fixed_topology_rejects_missing_duplicate_and_wrong_mode_targets() {
    for effect in [
        "missing",
        "duplicate-key",
        "duplicate-database",
        "wrong-mode",
    ] {
        let mut fixture = Fixture::new();
        let databases = fixture.context.request["target"]["databases"]
            .as_array_mut()
            .unwrap();
        match effect {
            "missing" => {
                databases.pop();
            }
            "duplicate-key" => databases[1]["key"] = databases[0]["key"].clone(),
            "duplicate-database" => databases[1]["database"] = databases[0]["database"].clone(),
            "wrong-mode" => databases[1]["mode"] = json!("dedicated"),
            _ => unreachable!(),
        }
        assert!(
            model::databases(&fixture.context.storage_inputs()).is_err(),
            "{effect}"
        );
    }
}
