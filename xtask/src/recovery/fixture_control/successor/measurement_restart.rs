//! 中断的独立测量副本只读观察与受限标记接续。只有原运行控制、服务和工作目录三锁均已正常释放才发布。
use crate::{
    Result,
    cli::FixtureSuccessorMeasurementObserve,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            copy_transfer::{
                MeasurementSource,
                measurement_rebind::{self, PLAN, REPORT, STATE, receipt},
                observe_measurement_restart,
            },
            target_verify::{guard::Inputs, tree},
        },
        fixture_control::{git_root, portable_path},
        inputs::{
            document::{self, Document, binding, hash},
            publish::publish_verified,
            reference::is_independent_b1,
            target::{self, TargetRequest},
        },
        runtime::{restore_guard::with_observation_owner, verify_independent_projection},
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in crate::recovery::fixture_control) fn run(
    backend: &Path,
    options: &FixtureSuccessorMeasurementObserve,
) -> Result<Value> {
    let root = git_root(backend, "测量观察协调根")?;
    if root != portable_path(&backend.canonicalize()?) {
        return Err("测量观察必须从原协调 Git 根目录运行".into());
    }
    let paths = Outputs::new(&root, &options.output, &options.report)?;
    let selected = Selected::load(&root, options)?;
    let original = json!({"registration":binding(&selected.registration),"target_plan":binding(&selected.plan)});
    let control = portable_path(&root.join(".local-tests").canonicalize()?);
    let observe = with_observation_owner(
        &control,
        &original,
        || selected.verify(&root),
        |_| {
            paths.require_new(&root)?;
            observe_measurement_restart(
                &root,
                &selected.run,
                &original["target_plan"],
                &binding(&selected.report),
                &binding(&selected.state),
                &paths.objects,
            )
        },
    )?;
    let value = receipt(
        &original,
        &observe.binding,
        &observe.summary,
        &observe.image,
    )?;
    let verify = || -> Result<bool> {
        selected.verify(&root)?;
        paths.verify(&root, &observe.summary)?;
        Ok(true)
    };
    publish_verified(&options.output, &value, verify)?;
    let saved = document::read(&options.output, &root, "测量接续观察收据")?;
    if saved.value != value || saved.raw != document::canonical_bytes(&value)? {
        return Err("本地测量接续观察收据回读不符，保留现场，禁止重放".into());
    }
    Ok(
        json!({"status":"measurement_restart_observed","receipt_sha256":saved.sha256(),
        "summary":observe.summary,"remote_writes":0,"successor_authorized":false,"marker_write_authorized":false,
        "automatic_retry_permitted":false,"restore_qualified":false,"measurement_qualified":false}),
    )
}

struct Selected {
    run: PathBuf,
    report: Document,
    state: Document,
    plan: Document,
    registration: Document,
    reference: Document,
    request: TargetRequest,
    held: Inputs,
}

fn pinned(backend: &Path, path: &Path, expected: &str, label: &str) -> Result<Document> {
    let doc = document::read(path, backend, label)?;
    if doc.sha256() != expected {
        return Err(format!("{label}不是本次测量观察批准的原件").into());
    }
    Ok(doc)
}

impl Selected {
    fn load(backend: &Path, options: &FixtureSuccessorMeasurementObserve) -> Result<Self> {
        validate_local_test_path(
            &options.run_dir,
            backend,
            LocalTestPathKind::ExistingDirectory,
        )?;
        let run = portable_path(&options.run_dir.canonicalize()?);
        if options.state != run.join("state.json") {
            return Err("测量接续必须使用所选原服务目录的状态账本".into());
        }
        let state = pinned(backend, &run.join("state.json"), STATE, "测量后继账本")?;
        let report = pinned(backend, &options.report, REPORT, "原正式中断观察")?;
        let bindings = &report.value["observation"]["bindings"];
        let original = document::binding_shape(&bindings["target_plan"], "原测量目标计划")?;
        if original.path != options.plan {
            return Err("所选测量目标计划不是原观察登记位置".into());
        }
        let plan = pinned(backend, &original.path, PLAN, "原测量目标计划")?;
        let (_, registration) =
            document::bound_file(backend, &bindings["runtime_registration"], "原测量运行登记")?;
        let (_, reference) = document::bound_file(
            backend,
            &registration.value["reference_plan"],
            "原独立参考计划",
        )?;
        let (_, fresh) = document::bound_file(
            backend,
            &plan.value["fresh_target"]["registration"],
            "测量初始化登记",
        )?;
        let (_, request) =
            document::bound_file(backend, &fresh.value["request"], "测量初始化请求")?;
        if bindings["target_plan"] != binding(&plan)
            || registration.value["target_plan"] != binding(&plan)
            || !is_independent_b1(&reference.value)
            || plan.value["reference_plan_sha256"] != hash(&reference.value)?
            || fresh.value["storage_run"]["path"] != json!(run)
        {
            return Err("原目标、观察、运行登记与服务运行目录不一致".into());
        }
        let held = Inputs::open(
            [
                &state,
                &report,
                &plan,
                &registration,
                &reference,
                &fresh,
                &request,
            ]
            .map(|doc| doc.path.clone()),
        )?;
        for doc in [
            &state,
            &report,
            &plan,
            &registration,
            &reference,
            &fresh,
            &request,
        ] {
            doc.assert_unchanged()?;
        }
        let request = target::validate_b1_measurement(backend, request, None)?;
        Ok(Self {
            run,
            report,
            state,
            plan,
            registration,
            reference,
            request,
            held,
        })
    }

    fn verify(&self, backend: &Path) -> Result<()> {
        self.held.check_identities()?;
        verify_independent_projection(
            backend,
            &self.reference,
            &self.plan,
            &self.registration,
            &self.reference.value["reference_plan"],
            &self.request,
        )?;
        self.held.check_identities()
    }
}

struct Outputs {
    output: PathBuf,
    objects: PathBuf,
    mysql: PathBuf,
}

impl Outputs {
    fn new(backend: &Path, output: &Path, report: &Path) -> Result<Self> {
        if output.parent() != report.parent() {
            return Err("测量接续观察结果必须是原观察的同级新文件".into());
        }
        let mut name = output.as_os_str().to_owned();
        name.push(".observations");
        let objects = PathBuf::from(name.as_os_str());
        name.push(".mysql");
        let paths = Self {
            output: output.to_path_buf(),
            objects,
            mysql: PathBuf::from(name),
        };
        paths.require_new(backend)?;
        Ok(paths)
    }

    fn require_new(&self, backend: &Path) -> Result<()> {
        super::output_value(&self.output, backend, "测量接续观察结果")?;
        for path in [&self.objects, &self.mysql] {
            validate_local_test_path(path, backend, LocalTestPathKind::NewDirectory)?;
        }
        Ok(())
    }
    fn verify(&self, backend: &Path, summary: &Value) -> Result<()> {
        for (path, key) in [
            (&self.objects, "files_sha256"),
            (&self.mysql, "inventory_files_sha256"),
        ] {
            if summary[key] != hash(&tree::snapshot(backend, path, false)?)? {
                return Err("测量只读观察目录成员或内容在发布时变化".into());
            }
        }
        Ok(())
    }
}

pub(in crate::recovery::fixture_control) fn rebind(
    backend: &Path,
    options: &FixtureSuccessorMeasurementObserve,
    observation: &Path,
) -> Result<Value> {
    let root = git_root(backend, "测量标记协调根")?;
    if root != portable_path(&backend.canonicalize()?) {
        return Err("测量标记恢复必须从原协调 Git 根目录运行".into());
    }
    let paths = Outputs::new(&root, &options.output, &options.report)?;
    let selected = Selected::load(&root, options)?;
    let signed = measurement_rebind::signed_observation(&selected.report.path, observation)?;
    let (_, prior) = document::bound_file(&root, &signed, "原受管空像签收")?;
    let held = Inputs::open([prior.path.clone()])?;
    let original = json!({"registration":binding(&selected.registration),"target_plan":binding(&selected.plan)});
    let control = portable_path(&root.join(".local-tests").canonicalize()?);
    let source = MeasurementSource {
        backend: &root,
        run: &selected.run,
        plan: &original["target_plan"],
        report: &binding(&selected.report),
        state: &binding(&selected.state),
    };
    let verify = || {
        selected.verify(&root)?;
        prior.assert_unchanged()?;
        held.check()
    };
    let operation = with_observation_owner(&control, &original, verify, |checkpoint| {
        paths.require_new(&root)?;
        measurement_rebind::execute(&source, &signed, &paths.objects, &|| {
            if checkpoint()? != original {
                return Err("原测量副本运行控制发生变化".into());
            }
            super::output_value(&options.output, &root, "测量标记结果")?;
            Ok(())
        })
    })?;
    let value = json!({"format_version":1,"kind":"measurement-marker-close",
        "runtime_registration":original["registration"],"target_plan":source.plan,
        "report":source.report,"state":source.state,"observation":signed,"operation":operation,
        "status":operation["status"],"remote_writes":operation["remote_writes"],
        "copy_complete":false,"marker_write_authorized":false,"successor_authorized":false,
        "automatic_retry_permitted":false,"restore_qualified":false,"measurement_qualified":false});
    publish_verified(&options.output, &value, || {
        verify()?;
        measurement_rebind::verify_publication(
            &root,
            &selected.run,
            &signed,
            &paths.objects,
            &operation,
        )?;
        Ok(true)
    })?;
    let saved = document::read(&options.output, &root, "测量标记最终签收")?;
    if saved.value != value || saved.raw != document::canonical_bytes(&value)? {
        return Err("测量标记外层签收不一致，保留现场，禁止重发".into());
    }
    Ok(
        json!({"status":operation["status"],"receipt_sha256":saved.sha256(),
        "remote_writes":operation["remote_writes"],"automatic_retry_permitted":false,
        "marker_write_authorized":false,"successor_authorized":false,
        "restore_qualified":false,"measurement_qualified":false}),
    )
}

pub(in crate::recovery) fn review_current(
    backend: &Path,
    close: &Value,
    directory: &Path,
) -> Result<Value> {
    let root = git_root(backend, "测量审阅协调根")?;
    if root != portable_path(&backend.canonicalize()?) {
        return Err("测量审阅必须从原协调根运行".into());
    }
    let path = |key: &str| -> Result<PathBuf> {
        Ok(document::binding_shape(&close[key], "原测量签收")?.path)
    };
    let state = path("state")?;
    let options = FixtureSuccessorMeasurementObserve {
        run_dir: state.parent().ok_or("原状态缺少服务目录")?.to_owned(),
        report: path("report")?,
        plan: path("target_plan")?,
        state,
        output: directory.to_owned(),
    };
    let selected = Selected::load(&root, &options)?;
    let observation = path("observation")?;
    let signed = measurement_rebind::signed_observation(&options.report, &observation)?;
    let original = json!({"registration":binding(&selected.registration),"target_plan":binding(&selected.plan)});
    let control = portable_path(&root.join(".local-tests").canonicalize()?);
    let source = MeasurementSource {
        backend: &root,
        run: &selected.run,
        plan: &original["target_plan"],
        report: &binding(&selected.report),
        state: &binding(&selected.state),
    };
    let file = options
        .report
        .with_file_name("r2-postrestart-markers-r1.json");
    let held = Inputs::open([file.clone()])?;
    let canonical = document::read(&file, &root, "测量标记签收")?;
    let spec = canonical.path.with_added_extension("observations");
    if close != &canonical.value
        || canonical.raw != document::canonical_bytes(close)?
        || close["status"] != "confirmed"
        || close["remote_writes"] != 1
        || close["observation"] != signed
        || close["report"] != *source.report
        || close["state"] != *source.state
        || close["target_plan"] != *source.plan
        || close["runtime_registration"] != original["registration"]
        || directory.parent() != options.report.parent()
    {
        return Err("审阅未绑定原测量标记签收、登记和原始计划".into());
    }
    let verify = || {
        held.check()?;
        canonical.assert_unchanged()?;
        selected.verify(&root)
    };
    let check_markers = || {
        measurement_rebind::verify_publication(
            &root,
            &selected.run,
            &signed,
            &spec,
            &close["operation"],
        )
    };
    let value = with_observation_owner(&control, &original, verify, |checkpoint| {
        check_markers()?;
        let value = measurement_rebind::review(
            &source,
            &signed,
            directory,
            &|| {
                if checkpoint()? != original {
                    return Err("测量审阅的运行登记漂移".into());
                }
                verify()
            },
            close,
        )?;
        check_markers()?;
        Ok(value)
    })?;
    verify()?;
    Ok(value)
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/measurement_restart.rs"]
mod tests;
