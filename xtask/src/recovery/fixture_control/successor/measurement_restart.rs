//! 只读核对已中断的独立测量副本。只有原运行控制、服务和工作目录三锁均已正常释放才发布。
use crate::{
    Result,
    cli::FixtureSuccessorMeasurementObserve,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            copy_transfer::observe_measurement_restart,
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

// 仅限这份正式目标、原中断观察和唯一已批准的双服务重启。后继登记不能覆盖本轮授权。
const PLAN: &str = "3e0dc17b9fabb98f3779363bf1c3093ff39bb6d660cb452732e9ad9918cb951b";
const REPORT: &str = "79b8369fef1642b7024368d327e876365570ec8103ffe9b9fb8e632d5eb2b772";
const STATE: &str = "d02bbbe82c515da90e89f7b42d8e8ac0e3e3471b61a1ac1d6a76d03a853f9222";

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

fn receipt(original: &Value, observed: &Value, summary: &Value, image: &Value) -> Result<Value> {
    if observed["target_plan"] != original["target_plan"]
        || observed["target_plan"]["sha256"] != PLAN
        || observed["report"]["sha256"] != REPORT
        || observed["state"]["sha256"] != STATE
        || image["inventory"]["report"] != observed["report"]
        || image["inventory"]["target_plan"] != observed["target_plan"]
        || image["binding"] != *observed
        || summary["binding_sha256"] != hash(observed)?
        || summary["image_sha256"] != hash(image)?
        || summary["inventory_sha256"] != hash(&image["inventory"])?
        || summary["files_sha256"] != image["files_sha256"]
        || summary["inventory_files_sha256"] != image["inventory"]["files_sha256"]
        || summary["redis_sha256"] != hash(&image["redis"])?
        || !matches!(
            summary["redis_state"].as_str(),
            Some("empty" | "registered_markers")
        )
        || summary["marker_write_authorized"] != false
        || summary["databases"] != 4
        || summary["buckets"] != 5
        || summary["present"] != 39
        || summary["absent"] != 217
        || image["remote_writes"] != 0
        || image["inventory"]["remote_writes"] != 0
        || summary["remote_writes"] != 0
        || summary["restore_qualified"] != false
        || summary["measurement_qualified"] != false
    {
        return Err("测量接续观察范围、原始绑定或完整现场像摘要不一致".into());
    }
    Ok(json!({
        "format_version":1,"kind":"measurement-restart-observation","status":"observed",
        "runtime_registration":original["registration"],"binding":observed,
        "summary":summary,"image":image,"remote_writes":0,"copy_complete":false,
        "successor_authorized":false,"marker_write_authorized":false,"automatic_retry_permitted":false,
        "restore_qualified":false,"measurement_qualified":false,
    }))
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/measurement_restart.rs"]
mod tests;
