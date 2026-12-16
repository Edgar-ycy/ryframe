use super::*;
use crate::recovery::{clone::native::json::write_new, runtime::REGISTRATION_LOCK};
use std::{cell::Cell, fs};

struct Fixture {
    _directory: tempfile::TempDir,
    backend: std::path::PathBuf,
    control: std::path::PathBuf,
    registration: std::path::PathBuf,
    binding: Value,
}

impl Fixture {
    fn new() -> Self {
        let local = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        let directory = tempfile::Builder::new()
            .prefix("restore-guard-")
            .tempdir_in(local)
            .unwrap();
        let backend = registration::protocol_path(directory.path()).unwrap();
        let control = backend.join(".local-tests");
        let evidence = control.join("evidence");
        fs::create_dir_all(&evidence).unwrap();
        let reference = evidence.join("reference.json");
        let target = evidence.join("target.json");
        write_new(&reference, &json!({"fixture":"reference"})).unwrap();
        write_new(&target, &json!({"fixture":"target"})).unwrap();
        let reference = document::read(&reference, &backend, "参考夹具").unwrap();
        let target = document::read(&target, &backend, "目标夹具").unwrap();
        let registration = evidence.join("registration.json");
        let configuration =
            super::super::dataset_authority::configuration_registration::sidecar(&registration)
                .unwrap();
        fs::create_dir(&configuration).unwrap();
        let environment = configuration.join("environment.json");
        write_new(&environment, &json!({"fixture":"runtime-environment"})).unwrap();
        let environment = document::read(&environment, &backend, "运行环境夹具").unwrap();
        write_new(&registration, &json!({
            "format_version":2,"kind":"restore-runtime-registration","remote_writes":0,
            "reference_plan":document::binding(&reference),"target_plan":document::binding(&target),
            "runtime_environment":document::binding(&environment),
            "observation":{"runtime":{"exists":false,"entries":[],"anchor":{
                "path":evidence,"device":1,"inode":1,"created_ns":1}},
                "ports_idle":["api","worker","frontend"]},
        })).unwrap();
        let saved = document::read(&registration, &backend, "登记夹具").unwrap();
        let binding = json!({"registration":document::binding(&saved),"target_plan":document::binding(&target)});
        Self {
            _directory: directory,
            backend,
            control,
            registration,
            binding,
        }
    }
}

#[test]
fn registered_inputs_require_the_exact_target_descriptor() {
    let fixture = Fixture::new();
    let read = |binding: &Value| {
        Bound::read(
            &fixture.backend,
            &fixture.registration,
            binding,
            &mut Inputs::new(&fixture.backend),
        )
    };
    assert_eq!(
        read(&fixture.binding["target_plan"]).unwrap().binding,
        fixture.binding
    );
    let mut wrong = fixture.binding["target_plan"].clone();
    wrong["sha256"] = json!("0".repeat(64));
    assert!(read(&wrong).is_err());
    let foreign = fixture.control.join("evidence/foreign-target.json");
    fs::copy(fixture.control.join("evidence/target.json"), &foreign).unwrap();
    let document = document::read(&foreign, &fixture.backend, "另一目标文件").unwrap();
    assert!(read(&document::binding(&document)).is_err());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

#[test]
fn independent_stopped_runtime_refuses_an_ordinary_registered_reference() -> Result<()> {
    let fixture = Fixture::new();
    let mut inputs = Inputs::new(&fixture.backend);
    let bound = Bound::read(
        &fixture.backend,
        &fixture.registration,
        &fixture.binding["target_plan"],
        &mut inputs,
    )?;
    let error = bound.check_independent(
        &fixture.backend,
        &inputs,
        None,
        &|_, _| panic!("普通登记不能调用独立工作目录归属回调"),
        RestoreChecks::default(),
    );
    assert_eq!(
        error.unwrap_err().to_string(),
        "独立 B1 开始登记必须使用原独立参考计划"
    );
    assert!(!crate::recovery::runtime::dataset_authority::reads::is_active());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
    Ok(())
}

#[test]
fn checkpoints_hold_the_exact_restore_owner_and_repeat_on_exit() {
    let fixture = Fixture::new();
    let owner_path = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
    let calls = Cell::new(0);
    let reply = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |owner, checks| {
            assert!(checks.backup.is_none());
            assert!(checks.source.is_none());
            owner.check()?;
            let receipt: Value = serde_json::from_slice(&fs::read(&owner_path)?)?;
            let registration = fixture.binding["registration"]["sha256"].as_str().unwrap();
            let target = fixture.binding["target_plan"]["sha256"].as_str().unwrap();
            assert_eq!(
                receipt["operation"],
                format!("restore:{registration}:{target}")
            );
            calls.set(calls.get() + 1);
            Ok(())
        },
        |_, checkpoint| {
            let foreign: Result<()> =
                Owner::with(&fixture.control, "runtime-start:fixture", |_| {
                    panic!("恢复期间不能接管 owner")
                });
            assert!(foreign.is_err());
            checkpoint(RestoreChecks::default())
        },
    )
    .unwrap();
    assert_eq!(calls.get(), 3);
    assert_eq!(reply, fixture.binding);
    assert!(!owner_path.exists());
}

#[cfg(windows)]
#[test]
fn borrowed_entry_requires_owner_and_binding_and_always_finishes() {
    for fault in [
        "owner", "binding", "lost", "body", "close", "frame", "exit", "none",
    ] {
        let owners = Cell::new(0);
        let calls = Cell::new(0);
        let closes = Cell::new(0);
        let checks = Cell::new(0);
        let outcome = borrowed_entry(
            || {
                owners.set(owners.get() + 1);
                match (fault, owners.get()) {
                    ("owner", 1) | ("lost", 2) | ("exit", 3) => Err("工作锁变化".into()),
                    _ => Ok(()),
                }
            },
            || {
                if fault == "binding" {
                    return Err("清单绑定变化".into());
                }
                Ok(42)
            },
            || {
                calls.set(calls.get() + 1);
                if fault == "body" {
                    return Err("正文失败".into());
                }
                Ok(())
            },
            || {
                closes.set(closes.get() + 1);
                if matches!(fault, "body" | "close") {
                    return Err("导出终检失败".into());
                }
                Ok(())
            },
            |frame| {
                assert_eq!(*frame, 42);
                checks.set(checks.get() + 1);
                if fault == "frame" {
                    return Err("原件被替换".into());
                }
                Ok(())
            },
        );
        assert_eq!(outcome.is_ok(), fault == "none", "{fault}");
        assert_eq!(
            calls.get(),
            i32::from(!matches!(fault, "owner" | "binding" | "lost"))
        );
        assert_eq!(closes.get(), 1);
        assert_eq!(
            checks.get(),
            i32::from(!matches!(fault, "owner" | "binding"))
        );
        if fault == "body" {
            let error = outcome.unwrap_err().to_string();
            assert!(error.contains("正文失败") && error.contains("导出终检失败"));
        }
    }
}

#[cfg(windows)]
#[test]
fn independent_restore_requires_export_readback_even_after_failure() {
    for failed in [false, true] {
        let calls = Cell::new(0);
        let error = super::checked_interval(
            || {
                if failed {
                    Err("正文失败".into())
                } else {
                    Ok(())
                }
            },
            || {
                calls.set(calls.get() + 1);
                Err("终检失败".into())
            },
        )
        .unwrap_err()
        .to_string();
        assert_eq!(calls.get(), 1);
        assert!(error.contains("终检失败"));
        assert_eq!(error.contains("正文失败"), failed);
    }
}

#[test]
fn independent_stopped_runtime_rechecks_the_same_owner_before_during_and_after() -> Result<()> {
    let fixture = Fixture::new();
    let owner_path = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
    let owner_bytes = std::cell::RefCell::new(None);
    let checks = Cell::new(0);
    let result = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |owner, inputs| {
            assert!(inputs.backup.is_none());
            assert!(inputs.export.is_none());
            owner.check()?;
            let bytes = fs::read(&owner_path)?;
            let mut previous = owner_bytes.borrow_mut();
            if let Some(expected) = previous.as_ref() {
                assert_eq!(&bytes, expected);
            } else {
                let receipt: Value = serde_json::from_slice(&bytes)?;
                let registration = fixture.binding["registration"]["sha256"].as_str().unwrap();
                let target = fixture.binding["target_plan"]["sha256"].as_str().unwrap();
                assert_eq!(
                    receipt["operation"],
                    format!("restore:{registration}:{target}")
                );
                *previous = Some(bytes);
            }
            checks.set(checks.get() + 1);
            Ok(())
        },
        |entry, checkpoint| {
            assert_eq!(entry, &fixture.binding);
            assert_eq!(checks.get(), 1);
            assert_eq!(checkpoint(RestoreChecks::default())?, fixture.binding);
            assert_eq!(checks.get(), 2);
            Ok("完成")
        },
    )?;
    assert_eq!(result, "完成");
    assert_eq!(checks.get(), 3);
    assert!(!owner_path.exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn independent_restore_uses_held_backup_only_inside_owner_even_on_failure() -> Result<()> {
    use crate::recovery::inputs::{
        domain::{BUCKETS, file_sha256},
        inventory::HeldArtifacts,
    };

    let fixture = Fixture::new();
    let root = fixture.control.join("evidence/backup");
    let mut artifacts = Vec::new();
    for bucket in BUCKETS {
        let relative = format!("objects/{bucket}/index.json");
        let path = root.join(&relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, b"data")?;
        artifacts.push(json!({
            "relative_path":relative,"resource":format!("objects:{bucket}"),
            "bytes":4,"sha256":file_sha256(&path)?,
        }));
    }
    let manifest = json!({"databases":[],"artifacts":artifacts});
    let calls = Cell::new(0);
    let error = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |owner, inputs| {
            owner.check()?;
            let call = calls.replace(calls.get() + 1);
            assert_eq!(inputs.backup.is_some(), call == 1);
            assert!(inputs.export.is_none());
            if let Some(backup) = inputs.backup {
                backup.verify(&root, &manifest)?;
            }
            Ok(())
        },
        |_, checkpoint| -> Result<()> {
            let backup = HeldArtifacts::open(&root, &manifest)?;
            assert_eq!(
                checkpoint(RestoreChecks {
                    backup: Some(&backup),
                    ..RestoreChecks::default()
                })?,
                fixture.binding
            );
            Err("模拟恢复写入失败".into())
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "模拟恢复写入失败");
    assert_eq!(calls.get(), 3);
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
    Ok(())
}

#[test]
fn precheck_and_exit_failure_preserve_original_failure_without_replay() {
    let fixture = Fixture::new();
    let first = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |_, _| Err("原登记漂移".into()),
        |_, _| -> Result<()> { panic!("首次核验失败不能进入正文") },
    )
    .unwrap_err();
    assert_eq!(first.to_string(), "原登记漂移");
    let calls = Cell::new(0);
    let failure = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |_, _| {
            let call = calls.replace(calls.get() + 1);
            if call == 0 {
                Ok(())
            } else {
                Err("私有探测诊断".into())
            }
        },
        |_, _| -> Result<()> { Err("原恢复写失败".into()) },
    )
    .unwrap_err();
    assert_eq!(calls.get(), 2);
    assert_eq!(failure.source().unwrap().to_string(), "原恢复写失败");
    assert!(failure.to_string().contains("原恢复写失败"));
    assert!(failure.to_string().contains("零进程状态复核也失败"));
    assert!(!failure.to_string().contains("私有探测诊断"));
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

#[test]
fn successful_restore_body_cannot_leave_an_unregistered_runtime_file() {
    let fixture = Fixture::new();
    let runtime = fixture.control.join("evidence/runtime");
    let foreign = runtime.join("foreign.json");
    let payload = json!({"fixture":"unregistered runtime file"});
    let (_, registered) = registration::runtime_observation(&fixture.backend, &runtime).unwrap();
    assert_eq!(registered["exists"], false);
    let owner_path = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
    let checks = Cell::new(0);
    let writes = Cell::new(0);

    let error = with_checked_owner(
        &fixture.control,
        &fixture.binding,
        |owner, _| {
            owner.check()?;
            checks.set(checks.get() + 1);
            let (_, observed) = registration::runtime_observation(&fixture.backend, &runtime)?;
            assert_eq!(observed, registered);
            Ok(())
        },
        |entry, _| {
            assert_eq!(entry, &fixture.binding);
            assert_eq!(checks.get(), 1);
            assert!(owner_path.is_file());
            let contender: Result<()> =
                Owner::with(&fixture.control, "runtime-start:fixture", |_| {
                    panic!("恢复正文持有登记锁时不能进入另一操作")
                });
            assert!(contender.is_err());
            writes.set(writes.get() + 1);
            fs::create_dir(&runtime)?;
            write_new(&foreign, &payload)?;
            Ok(())
        },
    )
    .unwrap_err();

    assert!(error.to_string().contains("fresh target 运行目录已出现"));
    assert_eq!(checks.get(), 2);
    assert_eq!(writes.get(), 1);
    assert_eq!(
        fs::read(&foreign).unwrap(),
        document::canonical_bytes(&payload).unwrap()
    );
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}
