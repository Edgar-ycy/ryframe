//! 仅在已正式封口的两标记接续后，重新读取现场并列出待审批的对象范围。
use super::{
    Controller, Inputs, LocalTestPathKind, ObservationArchive, Path, Result, Value, document, json,
    publish, reference_workflow, terminal, tree, validate_local_test_path,
};
use crate::recovery::{
    clone::native::copy_transfer::measurement_rebind as markers,
    fixture_control::successor::measurement_restart,
    inputs::document::{Document, binding, hash, text},
};

const CLOSE_NAME: &str = "r2-postrestart-markers-r1.json";
const CLOSE_PIN: (u64, &str) = (
    83_602,
    "8f7813ca321bc36d720dff4764eb6cd204985796f876a33cc597ba561c2b9bba",
);

pub(in crate::recovery::inputs) fn run(
    backend: &Path,
    close_path: &Path,
    output: &Path,
) -> Result<()> {
    let pin = CLOSE_PIN;
    let close = document::read(close_path, backend, "测量标记外层签收")?;
    let report = document::bound_file(backend, &close.value["report"], "中断报告")?.1;
    let signed = &close.value["observation"];
    let input = document::bound_file(backend, &report.value["request"], "中断请求")?.1;
    let current_state = document::bound_file(backend, &close.value["state"], "第五阶段账本")?.1;
    let service = current_state.path.parent().ok_or("服务账本缺少父目录")?;
    let authority = Controller::read(backend, &input.value["controller"])?;
    let diagnostic =
        document::binding_shape(&input.value["reconciliation_diagnostic"], "原未决诊断")?;
    terminal(&std::fs::read_to_string(&authority.log)?, &diagnostic.path)?;
    verify_close(&close, &report, pin)?;
    if current_state.path != service.join("state.json")
        || service.file_name().is_none_or(|name| name != "service-run")
    {
        return Err("第五代服务账本不属于原服务目录".into());
    }
    let output = validate_local_test_path(output, backend, LocalTestPathKind::OutputFile)?;
    let (_, reference) =
        document::bound_file(backend, &input.value["reference_plan"], "独立测量参考计划")?;
    crate::recovery::inputs::backup::direct::validate_export_identity(
        &reference.value["source_export"],
    )?;
    if output.parent() != report.path.parent()
        || output.parent() != authority.log.parent()
        || report.value["controller"] != input.value["controller"]
        || output.try_exists()?
    {
        return Err("审阅只使用原观察同级的新文件和原控制器".into());
    }
    let directory = output.with_added_extension("observations");
    for path in [&directory, &directory.with_added_extension("mysql")] {
        validate_local_test_path(path, backend, LocalTestPathKind::NewDirectory)?;
    }
    let files =
        Inputs::open([&close, &report, &input, &current_state].map(|file| file.path.clone()))?;
    let archive = ObservationArchive::open(backend, &report)?;
    let scope = reference_workflow::ReviewScope::read(backend, &report, &output)?;
    let check = || -> Result<()> {
        reference.assert_unchanged()?;
        authority.check()?;
        archive.finish()?;
        files.check()?;
        scope.finish()?;
        for file in [&close, &report, &input, &current_state] {
            file.assert_unchanged()?;
        }
        markers::verify_publication(
            backend,
            service,
            signed,
            &close.path.with_added_extension("observations"),
            &close.value["operation"],
        )
    };
    check()?;
    let current = measurement_restart::review_current(backend, &close.value, &directory);
    let end = check();
    let current = match (current, end) {
        (Ok(current), Ok(())) => current,
        (Err(err), Ok(())) | (Ok(_), Err(err)) => return Err(err),
        (Err(err), Err(_)) => return Err(format!("实像核验失败且原件终检未通过：{err}").into()),
    };
    let image = &current["image"];
    check_current(&close.value, &current)?;
    let mut review = scope.derive(&report, markers::REPORT, image)?;
    review["marker_close"] = binding(&close);
    review["current_state"] = binding(&current_state);
    review["current_generation_sha256"] = image["generation_sha256"].clone();
    review["current_image_sha256"] = json!(hash(image)?);
    review["current"] = current.clone();
    review["directory"] = json!(directory);
    review["automatic_retry_permitted"] = json!(false);
    review["successor_authorized"] = json!(false);
    review["restore_qualified"] = json!(false);
    review["measurement_qualified"] = json!(false);
    let verify = || -> Result<bool> {
        check()?;
        for (path, digest) in [
            (&directory, &image["files_sha256"]),
            (
                &directory.with_added_extension("mysql"),
                &image["inventory"]["files_sha256"],
            ),
        ] {
            if *digest != hash(&tree::snapshot(backend, path, false)?)? {
                return Err("本次审阅实像目录成员或文件摘要改变".into());
            }
        }
        Ok(true)
    };
    publish::publish_verified(&output, &review, verify)?;
    let saved = document::read(&output, backend, "独立续传审阅")?;
    if saved.raw != document::canonical_bytes(&review)? {
        return Err("审阅发布字节不同，禁止采用".into());
    }
    println!(
        "{}",
        json!({"status":"review_only","review_sha256":saved.sha256(),
        "pending_sha256":review["pending_sha256"],"first_object":40,"last_object":256,
        "conditional_creates":217,"remote_writes":0,"ready_for_execution":false})
    );
    Ok(())
}

fn verify_close(close: &Document, report: &Document, pin: (u64, &str)) -> Result<()> {
    let value = &close.value;
    let op = &value["operation"];
    let prior = &report.value["observation"]["bindings"];
    if close.path != report.path.with_file_name(CLOSE_NAME)
        || close.raw.len() as u64 != pin.0
        || close.sha256() != pin.1
        || close.raw != document::canonical_bytes(value)?
        || report.sha256() != markers::REPORT
        || value["report"] != binding(report)
        || value["target_plan"] != prior["target_plan"]
        || value["target_plan"]["sha256"] != markers::PLAN
        || value["runtime_registration"] != prior["runtime_registration"]
        || value["state"]["sha256"] != markers::STATE
        || value["observation"]
            != markers::signed_observation(
                &report.path,
                Path::new(text(&value["observation"]["path"], "原签收路径")?),
            )?
        || value["format_version"] != 1
        || value["kind"] != "measurement-marker-close"
        || value["copy_complete"] != false
        || value["marker_write_authorized"] != false
        || [value, op].iter().any(|item| {
            item["status"] != "confirmed"
                || item["remote_writes"] != 1
                || item["restore_qualified"] != false
                || item["successor_authorized"] != false
                || item["measurement_qualified"] != false
                || item["automatic_retry_permitted"] != false
        })
    {
        return Err(
            "必须提供本次已核定的单次标记补回外层签收，不能使用失响、只读对账或未封口结果".into(),
        );
    }
    Ok(())
}

fn check_current(close: &Value, current: &Value) -> Result<()> {
    let summary = &current["summary"];
    let observed = &current["binding"];
    let image = &current["image"];
    let post = &close["operation"]["current"]["image"];
    let original =
        json!({"target_plan":close["target_plan"],"registration":close["runtime_registration"]});
    markers::receipt(&original, observed, summary, image)?;
    if summary["redis_state"] != "registered_markers"
        || observed["state"] != close["state"]
        || observed["report"] != close["report"]
        || summary["generation_sha256"] != image["generation_sha256"]
        || image["inventory"]["observations"] != post["inventory"]["observations"]
        || [
            "binding",
            "objects",
            "contents",
            "redis",
            "generation_sha256",
            "tasks_sha256",
        ]
        .iter()
        .any(|&key| image[key].is_null() || image[key] != post[key])
    {
        return Err("审阅实像未确认同一代次、四库、五桶 39 项和 217 项缺席或原缓存两标记".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/inputs/interrupted_authority/review.rs"]
mod tests;
