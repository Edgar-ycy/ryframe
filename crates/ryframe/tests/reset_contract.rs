#![cfg(feature = "bin-reset")]

use std::{collections::BTreeMap, fs};

use async_trait::async_trait;
use ryframe::reset::{engine::*, ledger::*, model::*, *};
use ryframe_config::Environment;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[path = "reset_contract/file_configuration.rs"]
mod file_configuration;

fn test_state_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("ryframe 位于工作区 crates 目录")
        .join(".local-tests/reset-contract")
}

mod command {
    use super::*;

    use ryframe::reset::model::{LegacyOwnershipPolicy, ObjectStorageResource, ResetManifest};

    #[test]
    fn command_parser_requires_exact_two_phase_shape() {
        assert_eq!(
            parse_command(vec!["plan".into()]).expect("计划命令有效"),
            Command::Plan
        );
        assert!(parse_command(vec!["execute".into()]).is_err());
        assert!(
            parse_command(vec![
                "execute".into(),
                "--plan-hash".into(),
                "0".repeat(63),
                "--confirm-reset".into(),
                "RESET".into(),
            ])
            .is_err()
        );
    }

    #[test]
    fn production_is_rejected_before_manifest_work() {
        assert!(reject_production(Environment::Prod).is_err());
        assert!(reject_production(Environment::Dev).is_ok());
        assert!(reject_production(Environment::Test).is_ok());
    }

    #[test]
    fn production_guard_follows_file_mode_and_precedes_external_runtime() {
        let source = include_str!("../src/reset/mod.rs");
        let main_body = source
            .split_once("pub async fn run")
            .and_then(|(_, suffix)| suffix.split_once("fn parse_command"))
            .map(|(body, _)| body)
            .expect("定位 reset main 函数");
        let guard = main_body
            .find("reject_production(config.environment)")
            .expect("生产环境保护存在");
        let config = main_body
            .find("AppConfig::load_default(")
            .expect("单文件配置加载存在");
        let runtime = main_body
            .find("ExternalResetRuntime::new")
            .expect("外部资源运行时存在");
        assert!(config < guard);
        assert!(guard < runtime);
    }

    #[test]
    fn redis_reset_source_excludes_broad_deletion_commands() {
        let source = include_str!("../src/reset/runtime/resources/redis.rs");
        let forbidden = [
            ["FLUSH", "DB"].concat(),
            ["FLUSH", "ALL"].concat(),
            format!("::redis::cmd({:?})", "KEYS"),
        ];
        for command in forbidden {
            assert!(!source.contains(&command), "禁止使用 Redis 广域删除命令");
        }
        assert!(source.contains("::redis::cmd(\"SCAN\")"));
        assert!(source.contains("::redis::cmd(\"UNLINK\")"));
        assert!(source.contains(".ryframe-reset-probe:"));
        assert!(source.contains("pub async fn prove_capabilities"));
        assert!(source.contains("raw_unlink_exact"));
    }

    #[test]
    fn execution_authorization_is_fail_closed() {
        let manifest = ResetManifest {
            manifest_version: MANIFEST_VERSION,
            environment: "test".into(),
            scope_id: "test-a".into(),
            code_sha: "a".repeat(40),
            config_sha: "b".repeat(64),
            credential_version: "test-v1".into(),
            confirmation_phrase: "RESET-RYFRAME-test-test-a".into(),
            legacy_ownership: LegacyOwnershipPolicy {
                mysql_exclusive: false,
                redis_exclusive: false,
                object_storage_exclusive: false,
            },
            redis: None,
            object_storage: ObjectStorageResource {
                backend: "local".into(),
                endpoint: "unused".into(),
                use_ssl: false,
                region: String::new(),
                access_key_config_key: None,
                secret_key_config_key: None,
                prefixes: Vec::new(),
            },
            databases: Vec::new(),
        };
        let hash = "c".repeat(64);
        assert!(authorize_execute(&manifest, &hash, &hash, "wrong").is_err());
        assert!(authorize_execute(&manifest, &hash, &hash, "RESET-RYFRAME-test-test-a").is_ok());
    }
}

mod engine {
    use super::*;

    use std::{path::PathBuf, sync::Arc};

    use tokio::sync::Mutex;

    use ryframe::reset::model::{LegacyOwnershipPolicy, ObjectStorageResource};

    struct MockRuntime {
        calls: Arc<Mutex<Vec<&'static str>>>,
        fail_at: Option<ResetPhase>,
        fail_release: bool,
    }

    impl MockRuntime {
        async fn call(&self, phase: ResetPhase) -> ResetResult<PhaseEvidence> {
            self.calls.lock().await.push(phase.as_str());
            if self.fail_at == Some(phase) {
                return Err(ResetError::new(format!("{} 失败", phase.as_str())));
            }
            Ok(BTreeMap::from([("result".into(), "ok".into())]))
        }
    }

    #[async_trait]
    impl ResetPhases for MockRuntime {
        async fn preflight(
            &mut self,
            _manifest: &ResetManifest,
            _ledger: &ResetLedger,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::Preflight).await
        }
        async fn purge_object_storage(
            &mut self,
            _manifest: &ResetManifest,
            _progress: &mut ResourceProgress<'_>,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::ObjectStorage).await
        }
        async fn purge_redis(
            &mut self,
            _manifest: &ResetManifest,
            _progress: &mut ResourceProgress<'_>,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::Redis).await
        }
        async fn recreate_databases(
            &mut self,
            _manifest: &ResetManifest,
            _progress: &mut ResourceProgress<'_>,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::Databases).await
        }
        async fn migrate_control(
            &mut self,
            _manifest: &ResetManifest,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::ControlBaseline).await
        }
        async fn migrate_tenants(
            &mut self,
            _manifest: &ResetManifest,
        ) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::TenantBaselines).await
        }
        async fn verify(&mut self, _manifest: &ResetManifest) -> ResetResult<PhaseEvidence> {
            self.call(ResetPhase::Verification).await
        }
        async fn release(&mut self) -> ResetResult<()> {
            self.calls.lock().await.push("release");
            if self.fail_release {
                Err(ResetError::new("模拟环境锁释放失败"))
            } else {
                Ok(())
            }
        }
    }

    fn manifest() -> ResetManifest {
        ResetManifest {
            manifest_version: MANIFEST_VERSION,
            environment: "test".into(),
            scope_id: "test-a".into(),
            code_sha: "a".repeat(40),
            config_sha: "b".repeat(64),
            credential_version: "test-v1".into(),
            confirmation_phrase: "RESET-RYFRAME-test-test-a".into(),
            legacy_ownership: LegacyOwnershipPolicy {
                mysql_exclusive: false,
                redis_exclusive: false,
                object_storage_exclusive: false,
            },
            redis: None,
            object_storage: ObjectStorageResource {
                backend: "local".into(),
                endpoint: "unused".into(),
                use_ssl: false,
                region: String::new(),
                access_key_config_key: None,
                secret_key_config_key: None,
                prefixes: Vec::new(),
            },
            databases: Vec::new(),
        }
    }

    fn state_dir(label: &str) -> PathBuf {
        test_state_root().join(format!(
            "ryframe-reset-engine-{label}-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ))
    }

    #[tokio::test]
    async fn object_failure_stops_before_redis_and_database() {
        let manifest = manifest();
        let hash = "c".repeat(64);
        let base = state_dir("object-failure");
        let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = MockRuntime {
            calls: Arc::clone(&calls),
            fail_at: Some(ResetPhase::ObjectStorage),
            fail_release: false,
        };
        assert!(
            execute(&mut runtime, &manifest, &hash, &store)
                .await
                .is_err()
        );
        assert_eq!(
            calls.lock().await.as_slice(),
            ["preflight", "object_storage", "release"]
        );
        std::fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[tokio::test]
    async fn same_manifest_resumes_from_failed_phase() {
        let manifest = manifest();
        let hash = "d".repeat(64);
        let base = state_dir("resume");
        let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
        let first_calls = Arc::new(Mutex::new(Vec::new()));
        let mut first = MockRuntime {
            calls: Arc::clone(&first_calls),
            fail_at: Some(ResetPhase::Redis),
            fail_release: false,
        };
        assert!(execute(&mut first, &manifest, &hash, &store).await.is_err());

        let second_calls = Arc::new(Mutex::new(Vec::new()));
        let mut second = MockRuntime {
            calls: Arc::clone(&second_calls),
            fail_at: None,
            fail_release: false,
        };
        execute(&mut second, &manifest, &hash, &store)
            .await
            .expect("同一清单可以续跑");
        assert_eq!(
            second_calls.lock().await.as_slice(),
            [
                "preflight",
                "redis",
                "databases",
                "control_baseline",
                "tenant_baselines",
                "verification",
                "release"
            ]
        );
        std::fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[tokio::test]
    async fn completed_reset_is_reused_without_new_completion_or_runtime_calls() {
        let manifest = manifest();
        let hash = "e".repeat(64);
        let base = state_dir("reused");
        let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = MockRuntime {
            calls: Arc::clone(&calls),
            fail_at: None,
            fail_release: false,
        };
        let first = execute(&mut runtime, &manifest, &hash, &store)
            .await
            .expect("首次完成");
        let original = fs::read(store.ledger_path()).expect("读取成功账本");
        calls.lock().await.clear();
        let second = execute(&mut runtime, &manifest, &hash, &store)
            .await
            .expect("安全复用");
        let first = serde_json::to_value(first).expect("报告编码");
        let second = serde_json::to_value(second).expect("报告编码");
        assert_eq!(first["status"], "completed");
        assert_eq!(second["status"], "reused");
        for field in ["completed_at", "reported_at"] {
            let value = first[field].as_str().expect("报告时间使用字符串");
            assert_eq!(value.len(), 24);
            assert_eq!(&value[19..20], ".");
            assert!(value[20..23].bytes().all(|byte| byte.is_ascii_digit()));
            assert!(value.ends_with('Z'));
            assert!(OffsetDateTime::parse(value, &Rfc3339).is_ok());
        }
        assert_eq!(first["completed_at"], second["completed_at"]);
        assert_eq!(first["phases"], second["phases"]);
        assert!(calls.lock().await.is_empty());
        assert_eq!(
            original,
            fs::read(store.ledger_path()).expect("账本保持原样")
        );
        fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[tokio::test]
    async fn failed_release_never_becomes_success_on_repeated_execute() {
        let manifest = manifest();
        let hash = "f".repeat(64);
        let base = state_dir("release-failure");
        let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = MockRuntime {
            calls: Arc::clone(&calls),
            fail_at: None,
            fail_release: true,
        };
        assert!(
            execute(&mut runtime, &manifest, &hash, &store)
                .await
                .is_err()
        );
        let original = fs::read(store.ledger_path()).expect("失败账本已保存");
        calls.lock().await.clear();
        runtime.fail_release = false;
        let error = execute(&mut runtime, &manifest, &hash, &store)
            .await
            .expect_err("不得用空release伪造成功");
        assert!(error.to_string().contains("人工核对"));
        assert!(calls.lock().await.is_empty());
        assert_eq!(
            original,
            fs::read(store.ledger_path()).expect("保留失败账本")
        );
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(store.report_path()).expect("失败报告"))
                .expect("报告编码有效");
        assert_eq!(report["status"], "failed");
        assert_eq!(report["failed_phase"], "release");
        assert_eq!(report["phases"]["release"]["status"], "failed");
        assert!(report["completed_at"].is_null());
        fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[tokio::test]
    async fn missing_or_interrupted_release_evidence_blocks_all_runtime_work() {
        for interrupted in [false, true] {
            let manifest = manifest();
            let hash = "a".repeat(64);
            let base = state_dir("release-interrupted");
            let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
            let mut ledger = store.load_or_create(&manifest, &hash).expect("初始账本");
            for phase in ResetPhase::ORDERED
                .into_iter()
                .filter(|phase| *phase != ResetPhase::Release)
            {
                ledger.mark_running(phase);
                ledger.mark_complete(phase, PhaseEvidence::new());
            }
            if interrupted {
                ledger.mark_running(ResetPhase::Release);
            }
            store.save(&ledger).expect("记录释放前中断");
            let original = fs::read(store.ledger_path()).expect("读取账本");
            let calls = Arc::new(Mutex::new(Vec::new()));
            let mut runtime = MockRuntime {
                calls: Arc::clone(&calls),
                fail_at: None,
                fail_release: false,
            };
            assert!(
                execute(&mut runtime, &manifest, &hash, &store)
                    .await
                    .expect_err("缺少释放证据不能续跑")
                    .to_string()
                    .contains("人工核对")
            );
            assert!(calls.lock().await.is_empty());
            assert_eq!(
                original,
                fs::read(store.ledger_path()).expect("中断账本不改写")
            );
            fs::remove_dir_all(base).expect("清理测试状态目录");
        }
    }

    #[tokio::test]
    async fn phase_and_release_failures_remain_visible_without_resuming() {
        let manifest = manifest();
        let hash = "b".repeat(64);
        let base = state_dir("multiple-failures");
        let store = LedgerStore::new(&base, &manifest, &hash).expect("账本路径有效");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut runtime = MockRuntime {
            calls: Arc::clone(&calls),
            fail_at: Some(ResetPhase::ObjectStorage),
            fail_release: true,
        };
        let error = execute(&mut runtime, &manifest, &hash, &store)
            .await
            .expect_err("原始与释放错误均发生");
        assert!(error.to_string().contains("object_storage 失败"));
        assert!(error.to_string().contains("模拟环境锁释放失败"));
        let original = fs::read(store.ledger_path()).expect("读取原失败");
        calls.lock().await.clear();
        runtime.fail_at = None;
        runtime.fail_release = false;
        assert!(
            execute(&mut runtime, &manifest, &hash, &store)
                .await
                .is_err()
        );
        assert!(calls.lock().await.is_empty());
        assert_eq!(original, fs::read(store.ledger_path()).expect("原失败保留"));
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(store.report_path()).expect("失败报告"))
                .expect("有效JSON");
        assert_eq!(report["failed_phase"], "object_storage");
        assert_eq!(
            report["phases"]["object_storage"]["last_error"],
            "object_storage 失败"
        );
        assert_eq!(
            report["phases"]["release"]["last_error"],
            "模拟环境锁释放失败"
        );
        fs::remove_dir_all(base).expect("清理测试状态目录");
    }
}

mod ledger {
    use super::*;

    use ryframe::reset::model::{
        DatabaseConnectionIdentity, LegacyOwnershipPolicy, ObjectStorageResource, PhysicalDatabase,
        database_resource_key,
    };

    fn manifest() -> ResetManifest {
        ResetManifest {
            manifest_version: MANIFEST_VERSION,
            environment: "test".into(),
            scope_id: "test-a".into(),
            code_sha: "a".repeat(40),
            config_sha: "b".repeat(64),
            credential_version: "test-v1".into(),
            confirmation_phrase: "RESET-RYFRAME-test-test-a".into(),
            legacy_ownership: LegacyOwnershipPolicy {
                mysql_exclusive: false,
                redis_exclusive: false,
                object_storage_exclusive: false,
            },
            redis: None,
            object_storage: ObjectStorageResource {
                backend: "local".into(),
                endpoint: "unused".into(),
                use_ssl: false,
                region: String::new(),
                access_key_config_key: None,
                secret_key_config_key: None,
                prefixes: Vec::new(),
            },
            databases: Vec::new(),
        }
    }

    #[test]
    fn same_hash_resumes_and_other_identity_is_rejected() {
        let manifest = manifest();
        let base = test_state_root().join(format!(
            "ryframe-reset-ledger-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        let hash = "c".repeat(64);
        let store = LedgerStore::new(&base, &manifest, &hash).expect("创建账本路径");
        let mut ledger = store.load_or_create(&manifest, &hash).expect("创建账本");
        ledger.mark_running(ResetPhase::ObjectStorage);
        ledger.mark_complete(ResetPhase::ObjectStorage, BTreeMap::new());
        store.save(&ledger).expect("保存账本");
        let resumed = store
            .load_or_create(&manifest, &hash)
            .expect("相同清单续跑");
        assert!(resumed.phase_complete(ResetPhase::ObjectStorage));

        let mut changed = manifest.clone();
        changed.config_sha = "d".repeat(64);
        assert!(store.load_or_create(&changed, &hash).is_err());

        for (value, valid) in [
            (Some("2024-02-29t09:08:07.1234567890z"), true),
            (Some("2024-02-29 09:08:60.123456−05:30"), true),
            (Some("2024-02-29T09:08:60+05:30"), true),
            (Some("2024-02-29_09:08:07Z"), false),
            (Some("2024-02-29T09:08:61Z"), false),
            (Some("2024-02-29T09:08:60−24:00"), false),
            (Some("2024-02-30T09:08:60Z"), false),
            (Some("2024-02-29T09:08:07"), false),
            (None, false),
        ] {
            ledger
                .phases
                .get_mut(&ResetPhase::ObjectStorage)
                .unwrap()
                .completed_at = value.map(str::to_owned);
            store.save(&ledger).unwrap();
            let before = fs::read(store.ledger_path()).unwrap();
            let resumed = store.load_or_create(&manifest, &hash);
            if valid {
                assert_eq!(
                    resumed
                        .unwrap()
                        .phase(ResetPhase::ObjectStorage)
                        .completed_at
                        .as_deref(),
                    value
                );
            } else {
                assert!(resumed.is_err(), "{value:?}");
            }
            assert_eq!(fs::read(store.ledger_path()).unwrap(), before);
        }
        fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[test]
    fn recovers_ledger_from_previous_copy_after_interrupted_replace() {
        let manifest = manifest();
        let base = test_state_root().join(format!(
            "ryframe-reset-ledger-recovery-{}-{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        let hash = "e".repeat(64);
        let store = LedgerStore::new(&base, &manifest, &hash).expect("创建账本路径");
        let mut ledger = store.load_or_create(&manifest, &hash).expect("创建账本");
        let completed_at = "2024-02-29 09:08:60.120−05:30";
        ledger.mark_complete(ResetPhase::Preflight, BTreeMap::new());
        ledger
            .phases
            .get_mut(&ResetPhase::Preflight)
            .unwrap()
            .completed_at = Some(completed_at.to_owned());
        ledger.mark_running(ResetPhase::ObjectStorage);
        store.save(&ledger).expect("生成上一版账本");

        let backup = backup_path(store.ledger_path()).expect("备用路径");
        if backup.exists() {
            fs::remove_file(&backup).expect("清理更早的备用账本");
        }
        fs::rename(store.ledger_path(), &backup).expect("模拟主账本替换中断");
        let recovered = store
            .load_or_create(&manifest, &hash)
            .expect("从上一版账本恢复");

        assert_eq!(
            recovered.phase(ResetPhase::ObjectStorage).status,
            PhaseStatus::Running
        );
        assert_eq!(
            recovered
                .phase(ResetPhase::Preflight)
                .completed_at
                .as_deref(),
            Some(completed_at)
        );
        assert!(store.ledger_path().exists());
        assert!(backup.exists());
        fs::remove_dir_all(base).expect("清理测试状态目录");
    }

    #[test]
    fn physical_identity_mismatch_is_rejected_before_resume() {
        let manifest = manifest();
        let mut ledger = ResetLedger::new(&manifest, &"f".repeat(64));
        ledger
            .mark_resource_running("database:test", Some("identity-a"))
            .expect("首次物理身份可以持久化");
        assert!(
            ledger
                .mark_resource_running("database:test", Some("identity-b"))
                .is_err()
        );
        assert_eq!(
            ledger.resource_identity("database:test"),
            Some("identity-a")
        );
    }

    #[test]
    fn interrupted_baseline_rewinds_database_phases_and_keeps_identity() {
        let mut manifest = manifest();
        manifest.databases.push(PhysicalDatabase {
            host: "localhost".into(),
            port: 3306,
            database: "ryframe_test".into(),
            connection: DatabaseConnectionIdentity {
                username: "reset".into(),
                password_config_key: "database.primary.password".into(),
                tls_mode: "required".into(),
                tls_ca_sha256: None,
                tls_client_cert_sha256: None,
                tls_client_key_ref_sha256: None,
            },
            target_keys: vec!["shared-control".into()],
            control_baseline: true,
            tenant_baseline: true,
            ownership_markers: BTreeMap::new(),
        });
        let mut ledger = ResetLedger::new(&manifest, &"a".repeat(64));
        let resource_key = database_resource_key(&manifest.databases[0]);
        ledger
            .mark_resource_running(&resource_key, Some("physical-a"))
            .expect("记录数据库物理身份");
        ledger.mark_resource_complete(&resource_key);
        ledger.mark_running(ResetPhase::Databases);
        ledger.mark_complete(ResetPhase::Databases, BTreeMap::new());
        ledger.mark_running(ResetPhase::ControlBaseline);
        ledger.mark_failed(
            ResetPhase::ControlBaseline,
            &ResetError::new("模拟 baseline 中断"),
        );

        assert!(
            ledger
                .rewind_interrupted_baselines(&manifest)
                .expect("中断 baseline 可以安全回退")
        );
        assert_eq!(
            ledger.phase(ResetPhase::Databases).status,
            PhaseStatus::Pending
        );
        assert_eq!(
            ledger.phase(ResetPhase::ControlBaseline).status,
            PhaseStatus::Pending
        );
        assert!(!ledger.resource_complete(&resource_key));
        assert_eq!(ledger.resource_identity(&resource_key), Some("physical-a"));
    }
}

mod model {
    use super::*;

    fn connection_identity(password_config_key: &str) -> DatabaseConnectionIdentity {
        DatabaseConnectionIdentity {
            username: "reset".into(),
            password_config_key: password_config_key.into(),
            tls_mode: "verify_identity".into(),
            tls_ca_sha256: Some("a".repeat(64)),
            tls_client_cert_sha256: None,
            tls_client_key_ref_sha256: None,
        }
    }

    #[test]
    fn physical_databases_are_deduplicated_and_roles_are_merged() {
        let mut databases = BTreeMap::new();
        insert_database(
            &mut databases,
            "LOCALHOST",
            3306,
            "tenant_a",
            connection_identity("tenant_data.targets.tenant-a.password"),
            "shared-control",
            true,
            true,
            "test",
        )
        .expect("数据库有效");
        insert_database(
            &mut databases,
            "localhost",
            3306,
            "tenant_a",
            connection_identity("tenant_data.targets.tenant-a.password"),
            "tenant-a",
            false,
            true,
            "test",
        )
        .expect("重复物理库合并");
        let database = databases.into_values().next().expect("数据库存在");
        assert_eq!(database.target_keys, ["shared-control", "tenant-a"]);
        assert!(database.control_baseline);
        assert!(database.tenant_baseline);
        assert_eq!(database.ownership_markers.len(), 2);
    }

    #[test]
    fn connection_identity_is_part_of_the_plan_hash_and_deduplication_key() {
        let baseline = connection_identity("tenant_data.targets.tenant-a.password");
        let changed = connection_identity("tenant_data.targets.tenant-b.password");
        assert_ne!(
            sha256_hex(&canonical_json(&baseline).expect("编码连接身份")),
            sha256_hex(&canonical_json(&changed).expect("编码连接身份"))
        );

        let mut databases = BTreeMap::new();
        insert_database(
            &mut databases,
            "localhost",
            3306,
            "tenant_a",
            baseline,
            "shared-control",
            true,
            true,
            "test",
        )
        .expect("首次登记数据库");
        assert!(
            insert_database(
                &mut databases,
                "localhost",
                3306,
                "tenant_a",
                changed,
                "tenant-a",
                false,
                true,
                "test",
            )
            .is_err()
        );
    }

    #[test]
    fn system_schemas_and_unsafe_identifiers_are_rejected() {
        assert!(validate_database_identity("localhost", 3306, "mysql").is_err());
        assert!(validate_database_identity("localhost", 3306, "tenant-a").is_err());
        assert!(validate_database_identity("", 3306, "tenant_a").is_err());
    }
}

mod mysql {
    use ryframe::reset::runtime::mysql::*;

    #[test]
    fn ddl_identifier_quoting_is_strict() {
        assert_eq!(
            quote_identifier("tenant_a").expect("标识符有效"),
            "`tenant_a`"
        );
        assert!(quote_identifier("tenant-a").is_err());
        assert!(quote_identifier("tenant`; DROP DATABASE x").is_err());
        assert!(quote_identifier("mysql").is_ok());
    }

    #[test]
    fn lower_case_table_names_accepts_only_mysql_modes() {
        assert_eq!(parse_lower_case_table_names("0").expect("模式有效"), 0);
        assert_eq!(parse_lower_case_table_names("1").expect("模式有效"), 1);
        assert_eq!(parse_lower_case_table_names("2").expect("模式有效"), 2);
        for invalid in ["-1", "3", " 1", "true"] {
            assert!(parse_lower_case_table_names(invalid).is_err());
        }
    }
}

mod resources {
    use ryframe::reset::runtime::resources::*;

    #[test]
    fn unlink_candidates_cannot_escape_namespace() {
        let namespace = "ryframe:{test-a}:";
        assert!(
            validate_physical_keys(
                &[
                    "ryframe:{test-a}:jobs:1".into(),
                    "ryframe:{test-a}:cache".into()
                ],
                namespace,
            )
            .is_ok()
        );
        assert!(validate_physical_keys(&["ryframe:{test-b}:sentinel".into()], namespace).is_err());
    }

    #[test]
    fn capability_probe_is_plan_bound_and_cannot_escape_namespace() {
        let namespace = "ryframe:{test-a}:";
        let key = reset_probe_key(namespace, &"a".repeat(64)).expect("探针键有效");
        assert!(key.starts_with(namespace));
        assert!(key.ends_with(&"a".repeat(64)));
        assert!(reset_probe_key(namespace, "not-a-hash").is_err());
    }

    #[test]
    fn ownership_markers_are_never_selected_for_deletion() {
        let marker = "ryframe:{test-a}:.ryframe-owner";
        assert!(!is_deletable_object_key(marker, marker));
        assert!(is_deletable_object_key(
            "ryframe:{test-a}:exports/1",
            marker
        ));

        let mut keys = vec![marker.into(), "ryframe:{test-a}:jobs:1".into()];
        retain_deletable_redis_keys(&mut keys, marker);
        assert_eq!(keys, ["ryframe:{test-a}:jobs:1"]);
    }
}
