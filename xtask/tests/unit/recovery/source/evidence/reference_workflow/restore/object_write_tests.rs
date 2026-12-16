use std::{cell::Cell, fs};

use super::super::Guard;
use super::*;

const ENDPOINT: &str = "http://127.0.0.1:9473";
const SECRET: &str = "FIXTURE_SECRET_MUST_NOT_APPEAR";

struct Fixture {
    _temp: tempfile::TempDir,
    backend: PathBuf,
    backup: PathBuf,
    work: PathBuf,
    task: Value,
    artifact: Value,
    manifest: Value,
    s3: Value,
}

impl Fixture {
    fn new() -> Self {
        let managed = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&managed).unwrap();
        let temp = tempfile::tempdir_in(managed).unwrap();
        let backend = crate::recovery::fixture_control::portable_path(
            &fs::canonicalize(temp.path()).unwrap(),
        );
        let local = backend.join(".local-tests");
        let config = local.join("config");
        let work = local.join("work");
        let backup = local.join("backup");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir(&work).unwrap();
        fs::create_dir_all(backup.join("objects/uploads")).unwrap();
        fs::write(
            config.join("app.test.toml"),
            format!("[object_storage]\nendpoint = \"{ENDPOINT}\"\nregion = \"us-east-1\"\naccess_key = \"fixture-access\"\nsecret_key = \"{SECRET}\"\n"),
        ).unwrap();
        let configuration =
            app_configuration::configuration_value(&backend, &config, "test").unwrap();
        let file = backup.join("objects/uploads/item.bin");
        fs::write(&file, b"bound original object").unwrap();
        let artifact = common::binding(&file).unwrap();
        let task = json!({"kind":"object","bucket":"uploads","key":"target-scope/tenant/item",
            "relative":"objects/uploads/item.bin",
            "metadata":{"CacheControl":null,"ContentDisposition":null,"ContentEncoding":null,
                "ContentLanguage":null,"ContentType":"application/octet-stream","Expires":null,
                "WebsiteRedirectLocation":null,"Metadata":{}}});
        let s3 = json!({"endpoint":ENDPOINT,"region":"us-east-1","configuration":configuration});
        Self {
            _temp: temp,
            backend,
            backup,
            work,
            manifest: json!({"artifacts":[{"relative_path":task["relative"],"bytes":artifact["bytes"],"sha256":artifact["sha256"]}]}),
            task,
            artifact,
            s3,
        }
    }

    fn spec(&self) -> Create<'_> {
        Create {
            backend: &self.backend,
            configuration_root: &self.backend,
            work: &self.work,
            artifact_root: &self.backup,
            task: &self.task,
            manifest: &self.manifest,
            target_s3: &self.s3,
            scope: "target-scope",
        }
    }

    fn receipt(&self, diagnostic: bool) -> (PathBuf, Value) {
        let paths = fs::read_dir(&self.work)
            .unwrap()
            .map(|row| row.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .ends_with(".diagnostic.json")
                    == diagnostic
            })
            .collect::<Vec<_>>();
        let [path] = paths.as_slice() else {
            panic!("必须恰有一份原收据")
        };
        let raw = fs::read_to_string(path).unwrap();
        assert!(!raw.contains(SECRET));
        assert!(!raw.contains("fixture-access"));
        (path.clone(), document::read(path).unwrap())
    }
}

fn created() -> Value {
    json!({"status":"created_unverified","http_status":200,"remote_write_may_have_occurred":true,
        "automatic_retry_permitted":false,"response":{"ETag":"\"object\"","VersionId":"v1"}})
}

#[test]
fn persists_legacy_intent_and_pending_before_one_conditional_create() {
    let fixture = Fixture::new();
    let sends = Cell::new(0);
    let checks = Cell::new(0);
    let checkpoint = || {
        checks.set(checks.get() + 1);
        assert_eq!(sends.get(), usize::from(checks.get() == 3));
        if checks.get() == 1 {
            assert!(fs::read_dir(&fixture.work)?.next().is_none());
        }
        Ok(())
    };
    let result = send_once(&fixture.spec(), &checkpoint, |request| {
        assert_eq!(checks.get(), 2);
        sends.set(sends.get() + 1);
        assert_eq!(request.bucket, "uploads");
        assert_eq!(request.key, "target-scope/tenant/item");
        assert_eq!(request.source, fixture.backup.join("objects/uploads/item.bin"));
        let (path, intent) = fixture.receipt(false);
        assert_eq!(intent, json!({"format_version":1,"kind":"ryframe-native-s3-put-if-absent-intent",
            "transport":"rust-s3-sigv4","scope_id":"target-scope","endpoint":ENDPOINT,"region":"us-east-1",
            "bucket":request.bucket,"key":request.key,"source":request.source,
            "expected":{"bytes":fixture.artifact["bytes"],"sha256":fixture.artifact["sha256"]},
            "metadata":fixture.task["metadata"]}));
        let (diagnostic, pending) = fixture.receipt(true);
        assert_eq!(diagnostic, path.with_extension("diagnostic.json"));
        assert_eq!(pending, json!({"format_version":1,"request_file":path,"outcome":"needs_reconciliation",
            "returncode":null,"error_type":"WriteResultNotRecorded","remote_write_may_have_occurred":true,
            "automatic_retry_permitted":false}));
        Ok(created())
    }).unwrap();
    assert_eq!(sends.get(), 1);
    assert_eq!(checks.get(), 3);
    let (path, diagnostic) = fixture.receipt(true);
    assert_eq!(result["status"], "created_unverified");
    assert_eq!(result["response"], created()["response"]);
    assert_eq!(result["diagnostic_file"], json!(path));
    assert_eq!(diagnostic["outcome"], "created_unverified");
    assert_eq!(diagnostic["returncode"], Value::Null);
}

#[test]
fn independent_writes_check_each_snapshot_once_and_block_before_send() -> Result<()> {
    use super::super::independent::check_runtime_step;
    use crate::recovery::inputs::document::{Document, binding};

    let doc = |name: &str| Document {
        path: name.into(),
        raw: b"{}".to_vec(),
        value: json!({}),
    };
    let registration = doc("registration.json");
    let target = doc("target.json");
    let other = target.clone();
    let runtime = json!({"registration":binding(&registration),"target_plan":binding(&target)});
    for (next, per_step) in [(None, 2), (Some(&other), 2), (Some(&target), 1)] {
        let calls = Cell::new(0);
        let check = || {
            calls.set(calls.get() + 1);
            Ok(())
        };
        let fixture = Fixture::new();
        send_once(
            &fixture.spec(),
            &|| {
                check_runtime_step(&registration, &target, &runtime, next, check)?;
                check()
            },
            |_| {
                assert_eq!(calls.get(), 2 * per_step);
                Ok(created())
            },
        )?;
        assert_eq!(calls.get(), 3 * per_step);
    }
    for bad_binding in [false, true] {
        let fixture = Fixture::new();
        let calls = Cell::new(0);
        let checkpoint = || {
            calls.set(calls.get() + 1);
            let value = if bad_binding && calls.get() == 2 {
                &Value::Null
            } else {
                &runtime
            };
            Guard::Runtime.check(check_runtime_step(
                &registration,
                &target,
                value,
                Some(&target),
                || panic!("重复核验"),
            ))?;
            if !bad_binding && calls.get() == 2 {
                return Guard::Inputs.check(Err(format!("快照漂移 {SECRET}").into()));
            }
            Ok(())
        };
        let error = send_once(&fixture.spec(), &checkpoint, |_| panic!("禁止发送"))
            .unwrap_err()
            .to_string();
        let stage = if bad_binding {
            "运行登记检查"
        } else {
            "静态输入检查"
        };
        assert!(error.contains(&format!("发送前核验失败；现场检查点；{stage}；未分类错误")));
        assert!(!error.contains(SECRET));
        assert_eq!(calls.get(), 2);
        assert_eq!(fixture.receipt(true).1["outcome"], "not_started");
    }
    Ok(())
}

#[test]
fn records_precondition_change_without_send_and_postcondition_change_as_unknown() {
    let fixture = Fixture::new();
    let denied = || {
        Guard::Work.check(Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            SECRET,
        )
        .into()))
    };
    let error = send_once(&fixture.spec(), &denied, |_| panic!("首检失败时不得发送"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("未启动写请求；工作锁与运行收据检查；文件不存在"));
    assert!(!error.contains(SECRET));
    assert!(fs::read_dir(&fixture.work).unwrap().next().is_none());
    let checks = Cell::new(0);
    let checkpoint = || {
        checks.set(checks.get() + 1);
        if checks.get() == 2 {
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, SECRET).into())
        } else {
            Ok(())
        }
    };
    let error = send_once(&fixture.spec(), &checkpoint, |_| {
        panic!("前置失败时不得发送")
    })
    .unwrap_err();
    assert!(!error.to_string().contains(SECRET));
    assert!(
        error
            .to_string()
            .contains("发送前核验失败；现场检查点；访问被拒绝")
    );
    let (_, diagnostic) = fixture.receipt(true);
    assert_eq!(diagnostic["outcome"], "not_started");
    assert_eq!(diagnostic["error_type"], "PreconditionsChanged");
    assert_eq!(diagnostic["automatic_retry_permitted"], false);
    assert_eq!(diagnostic["remote_write_may_have_occurred"], false);

    let fixture = Fixture::new();
    let changed = Cell::new(false);
    let checkpoint = || {
        if changed.get() {
            Guard::Target.check(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("SELECT password FROM {SECRET}"),
            )
            .into()))
        } else {
            Ok(())
        }
    };
    let error = send_once(&fixture.spec(), &checkpoint, |_| {
        changed.set(true);
        Ok(created())
    })
    .unwrap_err();
    assert!(!error.to_string().contains(SECRET));
    assert!(!error.to_string().contains("SELECT password"));
    assert!(
        error
            .to_string()
            .contains("发送后核验失败；现场检查点；目标现场检查；操作超时")
    );
    assert!(error.to_string().contains("创建响应待核验"));
    let (_, diagnostic) = fixture.receipt(true);
    assert_eq!(diagnostic["outcome"], "needs_reconciliation");
    assert_eq!(diagnostic["error_type"], "PostWriteBindingChanged");
    assert_eq!(diagnostic["remote_write_may_have_occurred"], true);
    assert_eq!(diagnostic["automatic_retry_permitted"], false);
}

#[test]
fn preserves_conflict_denial_and_unknown_transport_outcomes_without_retry() {
    for (status, http_status, outcome, may_write) in [
        ("already_exists", 412, "already_exists", false),
        ("denied", 403, "denied", false),
        ("needs_reconciliation", 500, "needs_reconciliation", true),
    ] {
        let fixture = Fixture::new();
        let sends = Cell::new(0);
        assert!(
            send_once(&fixture.spec(), &|| Ok(()), |_| {
                sends.set(sends.get() + 1);
                Ok(json!({"status":status,"http_status":http_status,
                "remote_write_may_have_occurred":may_write,"automatic_retry_permitted":false}))
            })
            .is_err()
        );
        assert_eq!(sends.get(), 1);
        let (_, diagnostic) = fixture.receipt(true);
        assert_eq!(diagnostic["outcome"], outcome);
        assert_eq!(diagnostic["remote_write_may_have_occurred"], may_write);
        assert_eq!(diagnostic["automatic_retry_permitted"], false);
    }
    let fixture = Fixture::new();
    let error = send_once(&fixture.spec(), &|| Ok(()), |_| {
        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, SECRET).into())
    })
    .unwrap_err();
    assert!(!error.to_string().contains(SECRET));
    assert!(error.to_string().contains("条件创建返回；操作超时"));
    let (_, diagnostic) = fixture.receipt(true);
    assert_eq!(diagnostic["outcome"], "needs_reconciliation");
    assert_eq!(diagnostic["error_type"], "NativePutFailed");
}

#[test]
fn reconciliation_reports_only_known_reasons_and_keeps_receipt_shape() {
    for (reason, expected) in [
        ("timeout", "条件创建超时"),
        ("connect", "对象服务连接失败"),
        ("transport", "条件创建传输失败"),
        ("source_changed", "发送期间原始载荷变化"),
        ("configuration_binding_changed", "发送期间配置绑定变化"),
        ("success_response_incomplete", "成功响应缺少完整标识"),
        (SECRET, "条件创建结果未确认"),
    ] {
        let fixture = Fixture::new();
        let error = send_once(&fixture.spec(), &|| Ok(()), |_| {
            Ok(json!({"status":"needs_reconciliation","reason":reason,
                "response":{"private":SECRET,"body":"INSERT INTO fixture"},
                "remote_write_may_have_occurred":true,"automatic_retry_permitted":false}))
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected));
        assert!(!error.contains(SECRET));
        assert!(!error.contains("INSERT INTO"));
        let (path, _) = fixture.receipt(false);
        let (_, diagnostic) = fixture.receipt(true);
        assert_eq!(
            diagnostic,
            json!({"format_version":1,"request_file":path,
            "outcome":"needs_reconciliation","returncode":null,"error_type":null,
            "remote_write_may_have_occurred":true,"automatic_retry_permitted":false})
        );
    }
}

#[test]
fn invalid_creation_identity_does_not_expose_response_fields() {
    let fixture = Fixture::new();
    let error = send_once(&fixture.spec(), &|| Ok(()), |_| {
        let mut response = created();
        response["response"]["private"] = json!(SECRET);
        Ok(response)
    })
    .unwrap_err()
    .to_string();
    assert!(error.contains("创建响应身份无效"));
    assert!(!error.contains(SECRET));
    let (_, diagnostic) = fixture.receipt(true);
    assert_eq!(diagnostic["error_type"], "InvalidOutcome");
    assert_eq!(diagnostic["remote_write_may_have_occurred"], true);
    assert_eq!(diagnostic["automatic_retry_permitted"], false);
}

#[test]
fn rejects_changed_payload_and_unrelated_artifact_before_creating_receipts() {
    let mut fixture = Fixture::new();
    let original = fixture.backup.join("objects/uploads/item.bin");
    let other = fixture.backup.join("objects/uploads/other.bin");
    fs::copy(&original, &other).unwrap();
    let original_relative = fixture.task["relative"].take();
    fixture.task["relative"] = json!("objects/uploads/other.bin");
    assert!(send_once(&fixture.spec(), &|| Ok(()), |_| panic!("禁止错绑发送")).is_err());
    assert!(fs::read_dir(&fixture.work).unwrap().next().is_none());
    fixture.task["relative"] = original_relative;
    let change_before_read = || {
        fs::write(&original, b"changed original")?;
        Ok(())
    };
    assert!(
        send_once(&fixture.spec(), &change_before_read, |_| panic!(
            "禁止载荷漂移后发送"
        ))
        .is_err()
    );
    assert!(fs::read_dir(&fixture.work).unwrap().next().is_none());
}

#[test]
fn independent_write_export_never_reopens_or_falls_back_on_drift() -> Result<()> {
    use super::super::independent::with_write_export;

    let original = json!({"path":"original/export.json","bytes":32,"sha256":"a".repeat(64)});
    let ends = Cell::new(0);
    let finish = |held: &Value| {
        assert!(std::ptr::eq(held, &original));
        ends.set(ends.get() + 1);
        Ok(())
    };
    with_write_export(
        Some(&original),
        true,
        || panic!("不得重复打开"),
        |held| {
            assert!(std::ptr::eq(held, &original));
            Ok(())
        },
        finish,
        |held| {
            assert!(std::ptr::eq(held, &original));
            Ok(())
        },
    )?;
    for direct in [true, false] {
        let failure = with_write_export(
            Some(&original),
            direct,
            || panic!("错配不得重开"),
            |_| {
                assert!(direct);
                Err("原件漂移".into())
            },
            finish,
            |_| panic!("不得写入"),
        )
        .unwrap_err();
        assert!(
            failure
                .to_string()
                .contains(if direct { "原件漂移" } else { "非直建" })
        );
    }
    assert_eq!(ends.get(), 3);
    let error = with_write_export(
        None,
        true,
        || Ok(original.clone()),
        |_| panic!("未借用"),
        |held| {
            assert_eq!(held, &original);
            Err("终检失败".into())
        },
        |_| Err("写入未知".into()),
    )
    .unwrap_err();
    assert!(error.to_string().contains("写入未知"));
    assert!(error.to_string().contains("后验也失败"));
    Ok(())
}
