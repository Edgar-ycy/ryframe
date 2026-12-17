use std::{
    cell::{Cell, RefCell},
    process::Command,
};

use super::*;
use crate::recovery::runtime::REGISTRATION_LOCK;

struct Fixture {
    _workspace: tempfile::TempDir,
    backend: PathBuf,
    control: PathBuf,
    runtime: PathBuf,
    output: PathBuf,
    reference: PathBuf,
    target: PathBuf,
    configuration: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let local = crate::workspace::root_dir().join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        let workspace = tempfile::Builder::new()
            .prefix("runtime-registration-")
            .tempdir_in(local)
            .unwrap();
        let backend = portable_path(&workspace.path().canonicalize().unwrap());
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&backend)
                .status()
                .unwrap()
                .success()
        );
        fs::write(backend.join(".gitignore"), "/.local-tests/\n").unwrap();
        let control = backend.join(".local-tests");
        let dir = control.join("case");
        fs::create_dir_all(&dir).unwrap();
        let receipts = control.join("receipts");
        fs::create_dir(&receipts).unwrap();
        let reference = dir.join("reference.json");
        let target = dir.join("target.json");
        let configuration = dir.join("config");
        fs::create_dir(&configuration).unwrap();
        fs::write(
            configuration.join("app.test.toml"),
            b"scope_id = \"fixture\"\nsnowflake_worker_id = 3\n[monitor]\nmetrics_bearer_token = \"fixture-token\"\n",
        )
        .unwrap();
        fs::write(&reference, b"{\"reference\":true}\n").unwrap();
        fs::write(&target, b"{\"target\":true}\n").unwrap();
        Self {
            _workspace: workspace,
            backend,
            control,
            runtime: dir.join("runtime"),
            output: receipts.join("registration.json"),
            reference,
            target,
            configuration,
        }
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let (directory, runtime) = runtime_observation(&self.backend, &self.runtime)?;
        let reference = document::read(&self.reference, &self.backend, "参考计划夹具")?;
        let target = document::read(&self.target, &self.backend, "目标计划夹具")?;
        use crate::recovery::clone::native::target_verify::input::request_configuration::{
            configuration_files, configuration_identity,
        };
        let environment = std::collections::BTreeMap::from([("APP_ENV".into(), "test".into())]);
        let (configuration, files) = configuration_files(
            &self.configuration,
            &environment,
            Some(&json!(self.configuration)),
        )?;
        let sha256 = configuration_identity(&configuration, &files)?;
        Ok(Snapshot {
            directory,
            configuration: configuration_registration::Source {
                directory: configuration,
                sha256,
            },
            receipt: json!({
                "format_version":2,"kind":"restore-runtime-registration",
                "reference_plan":document::binding(&reference),
                "target_plan":document::binding(&target),
                "observation":{"runtime":runtime,"ports_idle":ROLES},
                "remote_writes":0,
            }),
            independent_b1: false,
        })
    }
}

#[test]
fn register_rechecks_three_times_with_the_original_owner_and_never_overwrites() {
    let fixture = Fixture::new();
    let expected = fixture.snapshot().unwrap();
    let calls = Cell::new(0);
    let owner = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
    let reply = register_original(&fixture.backend, &fixture.output, || {
        let n = calls.replace(calls.get() + 1);
        assert_eq!(fixture.output.exists(), n == 2);
        if n == 0 {
            assert!(!owner.exists());
        } else {
            let lock: Value = serde_json::from_slice(&fs::read(&owner)?).unwrap();
            let sha = expected.receipt["target_plan"]["sha256"].as_str().unwrap();
            assert_eq!(lock["operation"], format!("register:{sha}"));
        }
        fixture.snapshot()
    })
    .unwrap();
    assert_eq!(calls.get(), 3);
    assert!(!owner.exists());
    assert!(!fixture.runtime.exists());
    assert_eq!(reply["status"], "runtime_registered_not_started");
    let saved = document::read(&fixture.output, &fixture.backend, "新登记").unwrap();
    let mut observed = saved.value.clone();
    let private = observed
        .as_object_mut()
        .unwrap()
        .remove("runtime_environment")
        .unwrap();
    assert_eq!(observed, expected.receipt);
    configuration_registration::verify(
        &fixture.backend,
        &fixture.output,
        &private,
        &expected.configuration,
    )
    .unwrap();
    assert!(!saved.value.to_string().contains("fixture-token"));
    assert_eq!(reply["registration"], document::binding(&saved));
    assert_eq!(saved.value["observation"]["runtime"]["exists"], false);
    assert_eq!(
        saved.value["observation"]["runtime"]["anchor"]["path"],
        json!(fixture.runtime.parent().unwrap())
    );
    assert!(register_original(&fixture.backend, &fixture.output, || fixture.snapshot()).is_err());
    assert_eq!(fs::read(&fixture.output).unwrap(), saved.raw);
}

#[test]
fn independent_registration_preserves_raw_envelope_and_only_publishes_local_evidence() -> Result<()>
{
    let fixture = Fixture::new();
    let work = fixture.runtime.with_file_name("prospective-work");
    let copy = fixture.runtime.with_file_name("prospective-copy");
    let endpoints = [
        "http://127.0.0.1:18080/readyz",
        "http://127.0.0.1:18081/readyz",
        "http://127.0.0.1:18082",
    ];
    let plan = json!({
        "target_side":"candidate", "work_dir":work,
        "target":{"scope_id":"fixture", "runtime_dir":fixture.runtime,"frontend_url":endpoints[2]},
    });
    let envelope = json!({
        "format_version":1, "kind":"restore-reference-independent-b1-plan",
        "reference_plan":plan, "arm_input":{"sha256":"fixture"},"source_export":{"fixture":true},
    });
    let target = json!({
        "target_side":"candidate", "fresh_target":{}, "maintenance_execution":{}, "product_execution":{},
        "product_plan":{"scope_id":"fixture","frontend_sha":"c".repeat(40),
            "api_ready_url":endpoints[0],"worker_ready_url":endpoints[1]},
    });
    let config = fixture.snapshot()?.configuration;
    fs::write(&fixture.reference, document::canonical_bytes(&envelope)?)?;
    fs::write(&fixture.target, document::canonical_bytes(&target)?)?;
    let target_request_path = fixture
        .configuration
        .parent()
        .unwrap()
        .join("target-request.json");
    crate::recovery::clone::native::json::write_new(
        &target_request_path,
        &json!({
            "config_dir":config.directory,"configuration_sha256":config.sha256,
        }),
    )?;
    let checks = RefCell::new(Vec::new());
    register_original(&fixture.backend, &fixture.output, || {
        use crate::recovery::runtime::dataset_authority::reads;
        reads::optional(&work)?;
        reads::optional(&copy)?;
        let reference = document::read(&fixture.reference, &fixture.backend, "原参考封装")?;
        let target = document::read(&fixture.target, &fixture.backend, "原目标计划")?;
        let target_request = TargetRequest {
            document: document::read(&target_request_path, &fixture.backend, "目标请求夹具")?,
            selected: Value::Null,
            execution: fixture.backend.clone(),
            execution_binding: Value::Null,
        };
        Snapshot::from_verified(
            &fixture.backend,
            &reference,
            &target,
            &plan,
            &target_request,
            |url| {
                checks.borrow_mut().push(url.to_owned());
                Ok(())
            },
        )
    })?;
    let saved = document::read(&fixture.output, &fixture.backend, "新登记")?;
    let reference = document::read(&fixture.reference, &fixture.backend, "原参考封装")?;
    let target = document::read(&fixture.target, &fixture.backend, "原目标计划")?;
    assert_eq!(saved.value["reference_plan"], document::binding(&reference));
    assert_eq!(saved.value["target_plan"], document::binding(&target));
    assert_eq!(saved.value["format_version"], 2);
    assert_eq!(saved.value["remote_writes"], 0);
    let expected: Vec<_> = endpoints.repeat(3).into_iter().map(str::to_owned).collect();
    assert_eq!(checks.into_inner(), expected);
    assert!(!work.exists() && !copy.exists() && !fixture.runtime.exists());
    assert!(!saved.value.to_string().contains("fixture-token"));
    Ok(())
}

#[test]
fn independent_registration_rechecks_reserved_absence_before_creating_sidecar() -> Result<()> {
    use crate::recovery::runtime::dataset_authority::reads;
    let fixture = Fixture::new();
    let reserved = fixture.runtime.with_file_name("prospective-copy");
    let window = Window::direct()?;
    reads::optional(&reserved)?;
    let mut before = fixture.snapshot()?;
    before.independent_b1 = true;
    fs::create_dir(&reserved)?;
    let control = control_root(&fixture.backend)?;
    let error = Owner::with(&control, "register:fixture", |owner| {
        register_locked(
            &fixture.backend,
            &fixture.output,
            &before,
            owner,
            &window,
            &|| fixture.snapshot(),
        )
    })
    .unwrap_err();
    assert!(error.to_string().contains("原缺省配置出现"), "{error}");
    assert!(!fixture.output.exists());
    assert!(!configuration_registration::sidecar(&fixture.output)?.exists());
    assert!(reserved.is_dir());
    Ok(())
}

#[test]
fn register_rejects_output_inside_empty_runtime_before_taking_the_lock() {
    let fixture = Fixture::new();
    fs::create_dir(&fixture.runtime).unwrap();
    let observed = fixture.snapshot().unwrap();
    assert_eq!(observed.receipt["observation"]["runtime"]["exists"], true);
    let output = fixture.runtime.join("registration.json");
    let error = register_original(&fixture.backend, &output, || fixture.snapshot()).unwrap_err();
    assert!(error.to_string().contains("不能写入"));
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
    assert!(!output.exists());
}

#[test]
fn register_preserves_the_published_receipt_after_a_late_observation_fails() {
    let fixture = Fixture::new();
    let before = fixture.snapshot().unwrap();
    let error = register_original(&fixture.backend, &fixture.output, || {
        if fixture.output.is_file() {
            return Err("端口观察失败".into());
        }
        fixture.snapshot()
    })
    .unwrap_err();
    assert!(error.to_string().contains("保留登记文件"));
    assert!(error.to_string().contains("端口观察失败"));
    let mut saved = document::read(&fixture.output, &fixture.backend, "失败后保留的登记")
        .unwrap()
        .value;
    let private = saved
        .as_object_mut()
        .unwrap()
        .remove("runtime_environment")
        .unwrap();
    assert_eq!(saved, before.receipt);
    configuration_registration::verify(
        &fixture.backend,
        &fixture.output,
        &private,
        &before.configuration,
    )
    .unwrap();
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

#[test]
fn runtime_observation_uses_nearest_existing_anchor_and_refuses_unknown_entries() {
    let fixture = Fixture::new();
    let missing = fixture.runtime.join("nested/run");
    let (_, before) = runtime_observation(&fixture.backend, &missing).unwrap();
    assert_eq!(before["exists"], false);
    assert_eq!(
        before["anchor"]["path"],
        json!(fixture.runtime.parent().unwrap())
    );
    fs::create_dir(&fixture.runtime).unwrap();
    let (_, after) = runtime_observation(&fixture.backend, &missing).unwrap();
    assert_eq!(after["exists"], false);
    assert_eq!(after["anchor"]["path"], json!(fixture.runtime));
    assert_ne!(before["anchor"], after["anchor"]);
    fs::write(fixture.runtime.join("lifecycle.json"), b"{}").unwrap();
    assert!(runtime_observation(&fixture.backend, &fixture.runtime).is_err());
}

#[test]
fn zero_process_observation_checks_every_role_and_rejects_a_busy_port() {
    let endpoints = json!({
        "api":"http://127.0.0.1:18080/readyz",
        "worker":"http://[::1]:18081/readyz",
        "frontend":"http://127.0.0.1:18082",
    });
    let checked = RefCell::new(Vec::new());
    assert_eq!(
        closed_roles(&endpoints, |url| {
            checked.borrow_mut().push(url.to_owned());
            Ok(())
        })
        .unwrap(),
        ROLES
    );
    assert_eq!(
        checked.into_inner(),
        ROLES.map(|role| endpoints[role].as_str().unwrap())
    );
    assert!(
        closed_roles(&endpoints, |url| {
            if url == endpoints["worker"].as_str().unwrap() {
                return Err("端口已监听".into());
            }
            Ok(())
        })
        .is_err()
    );
}

#[test]
fn register_rejects_a_changed_anchor_after_taking_the_lock() {
    let fixture = Fixture::new();
    let calls = Cell::new(0);
    let result = register_original(&fixture.backend, &fixture.output, || {
        let n = calls.replace(calls.get() + 1);
        if n == 1 {
            fs::create_dir(&fixture.runtime)?;
        }
        fixture.snapshot()
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 2);
    assert!(!fixture.output.exists());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

#[test]
fn directory_time_preserves_signed_and_unsigned_json_integers() {
    for expected in [i64::MIN, -1, 0, 1, i64::MAX] {
        assert_eq!(
            time_number(i128::from(expected)).unwrap().as_i64(),
            Some(expected)
        );
    }
    for expected in [i64::MAX as u64 + 1, u64::MAX] {
        assert_eq!(
            time_number(i128::from(expected)).unwrap().as_u64(),
            Some(expected)
        );
    }
    assert!(time_number(i128::from(i64::MIN) - 1).is_err());
    assert!(time_number(i128::from(u64::MAX) + 1).is_err());
}

#[test]
fn register_rejects_using_the_missing_runtime_path_as_output() {
    let fixture = Fixture::new();
    let error =
        register_original(&fixture.backend, &fixture.runtime, || fixture.snapshot()).unwrap_err();
    assert!(error.to_string().contains("不能写入"));
    assert!(!fixture.runtime.exists());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

#[cfg(windows)]
#[test]
fn register_rejects_windows_case_aliases_inside_empty_or_missing_runtime() {
    let fixture = Fixture::new();
    let alias = fixture.runtime.with_file_name("RUNTIME");
    let error = register_original(&fixture.backend, &alias, || fixture.snapshot()).unwrap_err();
    assert!(error.to_string().contains("不能写入"));
    assert!(!fixture.runtime.exists());
    fs::create_dir(&fixture.runtime).unwrap();
    let output = alias.join("registration.json");
    let error = register_original(&fixture.backend, &output, || fixture.snapshot()).unwrap_err();
    assert!(error.to_string().contains("不能写入"));
    assert!(!output.exists());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
}

fn register_original(
    backend: &Path,
    output: &Path,
    observe: impl Fn() -> Result<Snapshot>,
) -> Result<Value> {
    register(backend, output, |pass| pass.observe(false, &observe))
}

#[cfg(windows)]
#[test]
fn register_arm_selection_rejects_measurement_and_other_exports() {
    let reference = json!({
        "kind":"restore-reference-independent-b1-plan",
        "reference_plan":{"target_side":"candidate","target":{"scope_id":"fixture-candidate-v1p14r4next"}},
        "source_export":{"result":{"sha256":"947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e"}}
    });
    let target = json!({"target_side":"candidate","format_version":2,"candidate_sources":{},
        "product_plan":{"scope_id":"fixture-candidate-v1p14r4next"}});
    assert!(r4_candidate(&reference, &target));
    for (key, value) in [
        ("kind", json!("other")),
        ("source_export", json!({"result":{"sha256":"other"}})),
        (
            "reference_plan",
            json!({"target_side":"candidate","target":{"scope_id":"fixture-candidate-v1p16r4"}}),
        ),
    ] {
        let mut changed = reference.clone();
        changed[key] = value;
        assert!(!r4_candidate(&changed, &target));
    }
    for (key, value) in [
        ("target_side", json!("base")),
        ("format_version", json!(1)),
        ("candidate_sources", Value::Null),
        (
            "product_plan",
            json!({"scope_id":"fixture-candidate-v1p16r4"}),
        ),
    ] {
        let mut changed = target.clone();
        changed[key] = value;
        assert!(!r4_candidate(&reference, &changed));
    }
}

#[cfg(windows)]
#[test]
fn register_arm_windows_restart_at_owner_and_keep_all_three_observations() -> Result<()> {
    use crate::recovery::fixture_control::successor::arm_input::with_arm_reads;
    let fixture = Fixture::new();
    let lock = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
    let calls = Cell::new(0);
    let reply = register(&fixture.backend, &fixture.output, |pass| {
        let n = calls.replace(calls.get() + 1);
        assert_eq!(lock.exists(), n > 0);
        if n == 0 {
            with_arm_reads(|| Ok(()))?;
        }
        pass.observe(true, || {
            assert!(with_arm_reads(|| Ok(())).is_err());
            assert_eq!(fixture.output.exists(), n == 2);
            let mut snapshot = fixture.snapshot()?;
            snapshot.independent_b1 = true;
            Ok(snapshot)
        })
    })?;
    assert_eq!(calls.get(), 3);
    assert_eq!(reply["status"], "runtime_registered_not_started");
    assert!(!lock.exists());
    assert!(!fixture.runtime.exists());
    with_arm_reads(|| Ok(()))
}

#[cfg(windows)]
#[test]
fn register_arm_rejects_a_mode_switch_without_observing_a_new_target() -> Result<()> {
    use crate::recovery::fixture_control::successor::arm_input::with_arm_reads;
    for initial in [false, true] {
        let fixture = Fixture::new();
        let calls = Cell::new(0);
        let result = register(&fixture.backend, &fixture.output, |pass| {
            let selected = if matches!(pass, RegisterPass::Before) {
                initial
            } else {
                !initial
            };
            pass.observe(selected, || {
                calls.set(calls.get() + 1);
                fixture.snapshot()
            })
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("切换了独立候选来源")
        );
        assert_eq!(calls.get(), 1);
        assert!(!fixture.output.exists());
        assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
        with_arm_reads(|| Ok(()))?;
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn register_arm_late_failure_preserves_cause_and_output_and_closes_both_windows() -> Result<()> {
    use crate::recovery::fixture_control::successor::arm_input::with_arm_reads;
    let fixture = Fixture::new();
    let calls = Cell::new(0);
    let failed = register(&fixture.backend, &fixture.output, |pass| {
        pass.observe(true, || {
            if calls.replace(calls.get() + 1) == 2 {
                return Err("末次观察失败".into());
            }
            fixture.snapshot()
        })
    });
    assert!(failed.unwrap_err().to_string().contains("末次观察失败"));
    assert_eq!(calls.get(), 3);
    assert!(fixture.output.is_file());
    assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
    with_arm_reads(|| {
        RegisterPass::Before
            .observe(false, || fixture.snapshot())
            .map(drop)
    })
}

#[cfg(windows)]
#[test]
fn register_arm_explicit_successor_keeps_relation_errors_on_each_pass() -> Result<()> {
    use crate::recovery::{
        clone::native::cache::binding::source::relationship,
        fixture_control::successor::arm_input::with_arm_reads,
        full_stack::worker::sealed::with_arm_history,
    };
    let result =
        json!({"sha256":"947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e"});
    for failure_at in 0..3 {
        let fixture = Fixture::new();
        let owner = fixture.control.join(REGISTRATION_LOCK).join("owner.json");
        let calls = Cell::new(0);
        let failure = register(&fixture.backend, &fixture.output, |pass| {
            pass.observe(true, || {
                let index = calls.replace(calls.get() + 1);
                assert_eq!(owner.exists(), index != 0);
                assert!(with_arm_history(|| Ok(())).is_err());
                assert!(with_arm_reads(|| Ok(())).is_err());
                if index == failure_at {
                    return relationship::with_held_relations(&fixture.backend, &result, || {
                        Err("本次直接发布未通过".into())
                    });
                }
                let mut snapshot = fixture.snapshot()?;
                snapshot.independent_b1 = true;
                Ok(snapshot)
            })
        });
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("本次直接发布未通过")
        );
        assert_eq!(calls.get(), failure_at + 1);
        assert_eq!(fixture.output.exists(), failure_at == 2);
        assert!(!fixture.control.join(REGISTRATION_LOCK).exists());
        with_arm_reads(|| Ok(()))?;
    }
    Ok(())
}
