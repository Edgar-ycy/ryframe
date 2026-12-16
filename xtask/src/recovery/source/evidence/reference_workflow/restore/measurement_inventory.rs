//! 独立测量的原复制中断后，仅采集四库。服务事故和锁的实时检查由调用方提供。
use super::{
    Phase, Result, Scope, SystemTransport, begin, combine,
    completed::observations,
    database_images::{self, Capture},
    document::{self, Document},
    expected_images, native, path,
};
use crate::recovery::inputs::{inventory, target, target_plan::evidence::Frame};
use native::{
    resources::common,
    s3::app_configuration,
    target_verify::{
        evidence_protocol::inventory_history, fresh::registration::InitializedSource,
        guard::Inputs, input::request_configuration, storage::StorageInputs, tree,
    },
};
use serde_json::{Value, json};
use std::path::Path;

/// 调用方锚定已签收的 R2 报告，并在整个调用区间持有工作、运行和存储锁。
/// 只在全新目录留存原始库存，返回值不授予接续或写入资格。
pub(in crate::recovery) fn verify_measurement_inventory(
    backend: &Path,
    report: &Document,
    output: &Path,
    check: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    check()?;
    let result = inspect(backend, report, output, check);
    combine(combine(result, report.assert_unchanged()), check())
}

fn inspect(
    backend: &Path,
    report: &Document,
    output: &Path,
    check: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let read = |binding: &Value, label: &str| {
        document::bound_file(backend, binding, label).map(|(_, file)| file)
    };
    let root = report.path.with_added_extension("observations");
    let signed = &report.value;
    let observation = &signed["observation"];
    let observed = &observation["observed"];
    let input = read(&signed["request"], "原观察请求")?;
    let request = &input.value;
    let reference = read(&request["reference_plan"], "原参考计划")?;
    let target = read(&request["target_plan"], "原目标计划")?;
    let registration = read(&request["runtime_registration"], "原运行登记")?;
    let failed = read(&request["failed"], "原失败收据")?;
    let plan = begin::independent_plan(&reference, &target)?;
    let work = path(&plan["work_dir"])?;
    check_report(signed, request, &failed.value, plan)?;
    if report.raw != document::canonical_bytes(signed)?
        || report.path.parent() != work.parent()
        || failed.path != work.join("restore-candidate.json")
        || registration.value["reference_plan"] != request["reference_plan"]
        || registration.value["target_plan"] != request["target_plan"]
        || target.value["backup_receipt"] != failed.value["backup_receipt"]
        || target.value["arm_input"] != reference.value["arm_input"]
        || target.value["format_version"] != 2
    {
        return Err("独立测量的原报告、登记、备份或 ARM 绑定不同".into());
    }
    let frame = Frame::published(backend, &reference, target.clone())?;
    frame.check_bindings(&target.value)?;
    let [backup, _, arm, _, _] = frame.evidence.as_slice() else {
        return Err("原测量目标缺少五项正式输入".into());
    };
    let arm_request = read(&arm.value["request"], "原 ARM 请求")?;
    let scope = Scope::load(
        backend,
        document::array(&arm_request.value["build_bridges"], "原构建桥接")?,
        &[],
    )?;
    let manifest = read(&backup.value["result"]["manifest"], "原备份清单")?;
    if document::binding(&manifest) != observation["manifest"] {
        return Err("原观察与正式备份清单不一致".into());
    }
    inventory::validate(plan, &manifest.value)?;
    let fresh = &target.value["fresh_target"];
    let source = InitializedSource::read(
        backend,
        &fresh["registration"],
        &fresh["initialized"],
        &fresh["initialized_files"],
    )?;
    let initialized = common::bound_file(backend, &source.initialized, "原初始化")?;
    let directory = initialized.parent().ok_or("原初始化目录缺失")?;
    let original = read(
        &common::read_bound(backend, &source.registration, "原初始化登记")?["request"],
        "原目标请求",
    )?;
    let selected = target::validate_b1_measurement(backend, original, None)?;
    if source.request != selected.document.value
        || source.environment != fresh["environment"]
        || selected.execution != path(&request["execution_root"])?
        || observed["state"]["generation_sha256"] != document::hash(&source.original["generation"])?
    {
        return Err("原目标请求、执行根、环境或初始化代次改变".into());
    }
    frame.verify_fresh_inventory(backend, &source.request)?;
    let (before, after) =
        expected_images::expected_images(plan, &manifest.value, &source.original)?;
    let before_file =
        observations::read_image(backend, work, "before", &observation["before"], &target)?;
    observations::check_image(
        backend,
        &before_file,
        &before,
        directory,
        &source.request,
        None,
    )?;
    let archive = tree::snapshot(backend, &root, false)?;
    if document::hash(&archive)? != signed["files_sha256"] {
        return Err("原观察目录成员或内容与签收不同".into());
    }
    let files = [
        report,
        &input,
        &registration,
        &failed,
        &manifest,
        &arm_request,
        &before_file,
        &selected.document,
    ];
    let held = Inputs::open(
        tree::files(&root, &archive)?
            .into_iter()
            .chain(files.iter().map(|d| d.path.clone())),
    )?;
    let checkpoint = || {
        check()?;
        held.checkpoint()
    };
    let expected = &after["databases"];
    for name in ["first", "last"] {
        checkpoint()?;
        verify_original(
            backend,
            &root.join(name),
            &observed[name],
            &observed["state"],
            &target,
            &after,
            &source,
        )?;
    }
    let parent = output.parent().ok_or("缺少新库存父目录")?.canonicalize()?;
    for original in [
        work,
        directory,
        &root,
        path(&backup.value["result"]["backup_root"])?,
    ] {
        if parent.starts_with(original.canonicalize()?) {
            return Err("新库存目录不得写入原工作目录、初始化树、原观察或备份".into());
        }
    }
    let environment = common::environment(backend, &source.environment)?;
    let storage = StorageInputs {
        backend,
        request: &source.request,
        environment: &environment,
        observation_dir: output,
    };
    let configuration = &plan["target"]["s3"]["configuration"];
    let spec = Capture {
        storage: &storage,
        reference: plan,
        initialized: &source.original,
        configuration,
        scope: &scope,
        initialized_directory: directory,
        phase_root: output,
    };
    let boundary = || {
        checkpoint()?;
        for file in files {
            file.assert_unchanged()?;
        }
        held.check()?;
        frame.check()?;
        scope.assert_unchanged()?;
        source.check()?;
        if tree::snapshot(backend, &root, false)? != archive
            || common::environment(backend, &source.environment)? != environment
        {
            return Err("观察原件或测量环境发生变化".into());
        }
        verify_configuration(&storage, configuration)?;
        check()
    };
    boundary()?;
    let result = capture_inventory(&spec, expected, &checkpoint);
    let mut proof = combine(result, boundary())?;
    proof["report"] = document::binding(report);
    proof["target_plan"] = document::binding(&target);
    Ok(proof)
}

fn capture_inventory(
    spec: &Capture<'_>,
    expected: &Value,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let backend = spec.storage.backend;
    let output = spec.phase_root;
    common::ensure_new_directory(backend, output, "独立测量四库新观察")?;
    let captured = database_images::capture(spec, &SystemTransport, checkpoint)?;
    let actual = serde_json::to_value(&captured.observations)?;
    require_databases(&actual, expected)?;
    let snapshot = tree::snapshot(backend, output, false)?;
    if document::array(&snapshot, "四库新观察")?
        .iter()
        .any(|entry| {
            entry["path"]
                .as_str()
                .is_none_or(|name| !Path::new(name).starts_with("inventory"))
        })
    {
        return Err("四库新观察目录出现未知成员".into());
    }
    captured.check(checkpoint)?;
    Ok(
        json!({"receipt":captured.receipt, "observations":actual, "remote_writes":0,
        "files_sha256":document::hash(&snapshot)?}),
    )
}

fn check_report(report: &Value, request: &Value, failed: &Value, plan: &Value) -> Result<()> {
    let observation = &report["observation"];
    let state = &observation["observed"]["state"];
    let writes = &observation["writes"];
    if report["format_version"] != 1
        || report["kind"] != "interrupted-copy-observation"
        || report["original_pid_absent"] != true
        || report["remote_writes"] != 0
        || [
            "automatic_retry_permitted",
            "authoritative_exit",
            "structured_exit_receipt",
            "successor_authorized",
            "copy_complete",
            "measurement_qualified",
            "restore_qualified",
        ]
        .iter()
        .any(|&key| report[key] != false)
        || request["kind"] != "observe-interrupted-copy"
        || request["format_version"] != 1
        || request["controller"] != report["controller"]
        || observation["failed"] != request["failed"]
        || observation["before"] != failed["resource_images"]["before"]
        || failed["status"] != "failed"
        || failed["command"] != "restore"
        || failed["target_side"] != "candidate"
        || failed["plan_sha256"] != document::hash(plan)?
        || ["target_plan", "runtime_registration"]
            .iter()
            .any(|&key| failed[key] != request[key])
        || [
            "target_plan",
            "runtime_registration",
            "begin_receipt",
            "record",
            "backup_receipt",
            "target_side",
        ]
        .iter()
        .any(|&key| observation["bindings"][key] != failed[key])
        || writes["databases"] != 4
        || writes["objects"] != 39
        || writes["created_unverified"] != 38
        || writes["needs_reconciliation"] != 1
        || writes["without_intent"] != 217
        || state["present"] != 39
        || state["object_39"] != "present_verified"
        || state["missing"] != 217
        || state["without_intent"] != 217
        || state["original_unresolved"] != 1
    {
        return Err("未绑定原四库导入和第 39 项待对账的中断观察".into());
    }
    Ok(())
}

fn verify_configuration(storage: &StorageInputs<'_>, configuration: &Value) -> Result<()> {
    let execution = storage.execution_backend()?;
    let (directory, files) =
        request_configuration::fresh_files(&execution, storage.environment, storage.request)?;
    if request_configuration::configuration_identity(&directory, &files)?
        != storage.request["configuration_sha256"]
        || app_configuration::configuration_value(&execution, &directory, "test")? != *configuration
    {
        return Err("独立测量配置与原目标请求或计划不符".into());
    }
    Ok(())
}

fn verify_original(
    backend: &Path,
    phase: &Path,
    proof: &Value,
    state: &Value,
    target: &Document,
    after: &Value,
    source: &InitializedSource,
) -> Result<()> {
    let (_, file) = document::bound_file(backend, &proof["resource_image"], "原观察完整像")?;
    let image = &file.value;
    if file.path != phase.join("image.json")
        || proof.get("absent") != Some(&Value::Null)
        || document::hash(&tree::snapshot(backend, phase, false)?)? != proof["files_sha256"]
        || image["kind"] != "restore-reference-resource-image"
        || image["format_version"] != 1
        || image["target_plan"] != document::binding(target)
        || image["phase"] != Phase::FailureAfter.name()
        || image["matches_expected"] != false
        || image["expected_sha256"] != document::hash(after)?
        || state["image_sha256"] != document::hash(&image["image"])?
    {
        return Err("四库原观察的目录、完整像、目标或预期摘要不符".into());
    }
    let expected = &after["databases"];
    require_databases(&image["image"]["databases"], expected)?;
    let directory = phase.join("inventory");
    let (_, receipt) = document::bound_file(backend, &image["inventory"], "原观察库存")?;
    if receipt.path != directory.join("inventory.json") || receipt.value["remote_writes"] != 0 {
        return Err("原观察库存目录或只读条件不符".into());
    }
    let initialized = common::bound_file(backend, &source.initialized, "原初始化")?;
    inventory_history::verify(
        backend,
        initialized.parent().ok_or("缺少原初始化目录")?,
        &json!({"initial":{"receipt":image["inventory"],"observations":expected},
            "request":source.request,"resumed":false,"inventory_directory":directory}),
    )?;
    file.assert_unchanged()
}

fn require_databases(actual: &Value, expected: &Value) -> Result<()> {
    if document::object(expected, "投影四库")?.len() != 4 || actual != expected {
        return Err("库存与备份和初始化投影的完整四库不同，保留现场".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/measurement_inventory.rs"]
mod tests;
