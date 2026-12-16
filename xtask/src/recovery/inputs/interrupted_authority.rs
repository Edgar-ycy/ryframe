//! 独立测量副本接续的授权与原观察证据。只有精确批准的对象计划可进入受管控制器。
use super::{
    Controller, Inputs, LocalTestPathKind, Path, PathBuf, Result, Value, common, document, json,
    publish, reference_workflow, terminal, tree, validate_local_test_path,
};
use crate::recovery::clone::native::target_verify::guard::BackupInputs;

#[path = "interrupted_authority/review.rs"]
pub(super) mod review;

pub(super) fn run(
    backend: &Path,
    approval_path: &Path,
    approved_sha: &str,
    output: &Path,
) -> Result<()> {
    let approval = document::read(approval_path, backend, "对象接续授权")?;
    let value = &approval.value;
    document::exact(
        value,
        &[
            "format_version",
            "kind",
            "operation",
            "observation",
            "review",
            "scope_id",
        ],
        "对象接续授权",
    )?;
    document::digest(&json!(approved_sha), "批准文件精确摘要")?;
    if approval.sha256() != approved_sha
        || value["format_version"] != 1
        || value["kind"] != "interrupted-copy-object-approval"
        || value["operation"] != "put-if-absent"
    {
        return Err("对象接续须由独立的精确授权文件准入".into());
    }
    let (_, report) = document::bound_file(backend, &value["observation"], "封口观察")?;
    let (_, review) = document::bound_file(backend, &value["review"], "获批审查范围")?;
    let (_, input) = document::bound_file(backend, &report.value["request"], "原观察请求")?;
    if report.raw != document::canonical_bytes(&report.value)?
        || review.value["kind"] != "p16-r2-object-reconciliation-review"
        || review.value["ready_for_execution"] != false
        || review.value["remote_writes"] != 0
        || review.value["scope"] != value["scope_id"]
        || review.value["observation"] != document::binding(&report)
        || review.value["observation_request"] != document::binding(&input)
        || report.value["controller"] != input.value["controller"]
    {
        return Err("批准范围、原观察和签收报告不一致".into());
    }
    let authority = Controller::read(backend, &input.value["controller"])?;
    let diagnostic =
        document::binding_shape(&input.value["reconciliation_diagnostic"], "原未决诊断")?;
    terminal(&std::fs::read_to_string(&authority.log)?, &diagnostic.path)?;
    let output = validate_local_test_path(output, backend, LocalTestPathKind::OutputFile)?;
    let parent = output.parent().ok_or("对象接续结果缺少父目录")?;
    if Some(parent) != authority.log.parent()
        || report.path.parent() != Some(parent)
        || approval.path.parent() != Some(parent)
        || review.path.parent() != Some(parent)
        || output.try_exists()?
    {
        return Err("对象接续只使用原日志同级的授权、审查、观察及全新输出".into());
    }
    let seal = sibling(&output, ".published.json")?;
    validate_local_test_path(&seal, backend, LocalTestPathKind::OutputFile)?;
    if seal.try_exists()? {
        return Err("对象接续成功签收路径已使用".into());
    }
    let parent_guard = Inputs::directory(parent)?;
    let output_evidence = sibling(&output, ".continuation-evidence")?;
    validate_local_test_path(&output_evidence, backend, LocalTestPathKind::NewDirectory)?;
    let files = Inputs::open([
        approval.path.clone(),
        report.path.clone(),
        input.path.clone(),
        review.path.clone(),
    ])?;
    let observation = ObservationArchive::open(backend, &report)?;
    let check = || {
        parent_guard.check_identities()?;
        authority.files.check_identities()?;
        if common::process_identity(authority.pid)?.is_some() {
            return Err("原复制控制器 PID 重新出现，保留已登记现场".into());
        }
        files.check_identities()?;
        observation.check()
    };
    let verify = || {
        authority.check()?;
        files.check()?;
        observation.finish()?;
        check()
    };
    verify()?;
    let report_sha = report.sha256();
    let data = crate::recovery::inputs::measurement::resumed::with_approval(
        backend,
        &approval,
        &review,
        &report,
        |generation| {
            reference_workflow::continue_interrupted(
                backend,
                &input,
                (&report, &report_sha),
                &review,
                (&approval, generation),
                &output_evidence,
                &check,
            )
        },
    )?;
    verify()?;
    let result = json!({
        "format_version":1,"kind":"interrupted-copy-object-continuation-result",
        "copy":data,"authority":document::binding(&approval),"observation":document::binding(&report),
        "review":document::binding(&review),"restore_qualified":false,"measurement_qualified":false,
        "automatic_retry_permitted":false,
    });
    publish::publish_verified(&output, &result, || {
        verify()?;
        Ok(true)
    })?;
    let recorded = document::read(&output, backend, "接续结果")?;
    let held_result = Inputs::open([output.clone()])?;
    if recorded.raw != document::canonical_bytes(&result)? {
        return Err("对象接续结果与复核结果不一致".into());
    }
    check()?;
    held_result.check()?;
    let binding = document::binding(&recorded);
    crate::recovery::clone::native::json::publish_new(
        &seal,
        &json!({
            "format_version":1,"kind":"interrupted-copy-object-continuation-published",
            "result":binding,"authority":document::binding(&approval),
        }),
        "对象接续成功签收",
    )?;
    println!(
        "{}",
        json!({"status":"continued_objects_verified","result":binding,"seal":seal})
    );
    Ok(())
}

fn sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = path.file_name().ok_or("对象接续文件缺少名称")?.to_owned();
    name.push(suffix);
    Ok(path.with_file_name(name))
}

/// 只借用原观察，不领用写权限或创建输出。
pub(in crate::recovery::inputs) fn with_observation<T>(
    backend: &Path,
    input: &document::Document,
    report: &document::Document,
    operation: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T>,
) -> Result<T> {
    let controller = Controller::read(backend, &input.value["controller"])?;
    let diagnostic =
        document::binding_shape(&input.value["reconciliation_diagnostic"], "原未决诊断")?;
    terminal(&std::fs::read_to_string(&controller.log)?, &diagnostic.path)?;
    let archive = ObservationArchive::open(backend, report)?;
    let check = || {
        controller.files.check_identities()?;
        if common::process_identity(controller.pid)?.is_some() {
            return Err("测量签发不能确认原复制控制器退出".into());
        }
        archive.check()
    };
    controller.check()?;
    check()?;
    let result = operation(&check);
    let end = controller.check();
    let observed = archive.finish();
    let finish = super::super::measurement::resumed::finish;
    finish(finish(result, end), observed)
}

struct ObservationArchive<'a> {
    backend: &'a Path,
    root: PathBuf,
    inventory: Value,
    held: BackupInputs,
}

impl<'a> ObservationArchive<'a> {
    fn open(backend: &'a Path, report: &document::Document) -> Result<Self> {
        let root = sibling(&report.path, ".observations")?;
        let inventory = tree::snapshot(backend, &root, false)?;
        if document::hash(&inventory)? != report.value["files_sha256"] {
            return Err("原观察完整目录与成功签收不一致".into());
        }
        for name in ["first", "last"] {
            let path = root.join(name);
            let state = &report.value["observation"]["observed"][name];
            if document::hash(&tree::snapshot(backend, &path, false)?)? != state["files_sha256"] {
                return Err("原观察首末证据与成功签收不一致".into());
            }
            let (binding, _) =
                document::bound_file(backend, &state["resource_image"], "原完整资源像")?;
            if binding.path.parent() != Some(path.as_path()) {
                return Err("原观察的资源像不在同次采集目录".into());
            }
        }
        let directories = document::array(&inventory, "原观察清单")?
            .iter()
            .filter(|value| value["type"] == "directory")
            .map(|value| Ok(root.join(document::text(&value["path"], "原观察目录")?)))
            .collect::<Result<Vec<_>>>()?;
        let held = BackupInputs::open(&root, directories, tree::files(&root, &inventory)?)?;
        let archive = Self {
            backend,
            root,
            inventory,
            held,
        };
        archive.finish()?;
        Ok(archive)
    }

    fn check(&self) -> Result<()> {
        self.held.checkpoint()?;
        tree::check_members(&self.root, &self.inventory)
    }

    fn finish(&self) -> Result<()> {
        self.held.check_identities()?;
        if tree::snapshot(self.backend, &self.root, false)? != self.inventory {
            return Err("接续期间已签收的首末观察原件发生变化".into());
        }
        self.held.check_identities()
    }
}
