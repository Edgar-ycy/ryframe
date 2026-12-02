//! 同代接续只消费已审计的前置只读失败，原验证目录继续单独保存。
use super::{pre_producer_prefix, retry_observer, retry_prefix};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::clone::native::{json as document, resources::common},
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) use crate::recovery::inputs::source_runtime::{
    RETRY_DIRECTORY as DIRECTORY, RETRY_INTENT as INTENT, RETRY_KIND,
    VERIFICATION_DIRECTORY as ORIGINAL,
};
const START_SHA: &str = "050860e4ce8c88756b45e9d129a41df31d8903ddea7b1ef6ac6bb67c1f753acc";
const OBSERVER: &str = "20261128-h-source-runtime-verify-g0097-r1";
const OBSERVER_FILES: &[(&str, &str)] = &[
    (
        "intent.json",
        "ea4d962e0300cd0d7c11d73e756fda38be8207338918ace930e8daed97ea6180",
    ),
    (
        "process.json",
        "ececad50a6da29b1e00c1fdc2033335e24d7cebac69f03411753372c71c6295a",
    ),
    (
        "exit.json",
        "04a4b2de1c3b5e28ad7d62698e0c0b09c666ae81238a0c9272224322f476a97d",
    ),
    (
        "stdout.log",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    ),
    (
        "stderr.log",
        "514f1779b7660d76f1b0dbd4f5bbbfa54b21775ed944826389d466c9388243c9",
    ),
];

pub(super) fn prepare(
    backend: &Path,
    generation: &Path,
    start: &Value,
    predecessor: &Path,
) -> Result<Value> {
    let path = common::common_file(backend, predecessor, "来源接续原失败登记")?;
    let binding = common::binding(&path)?;
    let value = common::read_bound(backend, &binding, "来源接续原失败登记")?;
    document::exact(
        &value,
        &[
            "format_version",
            "kind",
            "source_generation",
            "observer",
            "prefix",
        ],
        "来源接续原失败登记",
    )?;
    if value["format_version"] != 1
        || value["kind"] != "restore-source-readonly-predecessor"
        || start["sha256"] != START_SHA
        || value["source_generation"] != *start
        || generation.file_name().is_none_or(|name| name != "g0097")
    {
        return Err("来源接续登记与已审计的原 START 不同".into());
    }
    let original = generation.join(ORIGINAL);
    let observer = verify_observer(start, &original, &value["observer"])?;
    if pre_producer_prefix::verify(backend, &original)? != value["prefix"] {
        return Err("原来源只读失败的文件集合或字节发生变化".into());
    }
    if common::binding(&path)? != binding {
        return Err("来源接续原失败登记在复核期间变化".into());
    }
    Ok(json!({
        "format_version":1,
        "kind":RETRY_KIND,
        "source_generation":start,
        "predecessor":binding,
        "observer":observer,
    }))
}

pub(super) fn check(
    backend: &Path,
    generation: &Path,
    start: &Value,
    intent: &Value,
) -> Result<()> {
    let path = common::bound_file(backend, &intent["predecessor"], "来源接续原失败登记")?;
    if prepare(backend, generation, start, &path)? != *intent {
        return Err("来源接续意图与原失败和同代 START 不同".into());
    }
    Ok(())
}

pub(super) struct ClosedRetry {
    pub(super) opening: retry_prefix::Prefix,
    pub(super) observer: retry_observer::Observation,
}

/// 只接纳已由原控制器正式收口的原开场。调用方继续负责原锁、数据库前缀和实时来源。
pub(super) fn inspect_closed(
    backend: &Path,
    generation: &Path,
    start: &Value,
    observer: &Path,
) -> Result<ClosedRetry> {
    let observer = retry_observer::verify(start, generation, observer)?;
    let opening = closed_opening(backend, generation, start)?;
    observer.verify_originals()?;
    Ok(ClosedRetry { opening, observer })
}

pub(super) fn closed_opening(
    backend: &Path,
    generation: &Path,
    start: &Value,
) -> Result<retry_prefix::Prefix> {
    if start["sha256"] != START_SHA {
        return Err("原来源接续未绑定已登记的同代 START".into());
    }
    let opening = retry_prefix::read_closed(backend, &generation.join(DIRECTORY))?;
    let intent = common::read_bound(backend, &opening.intent, "原来源接续意图")?;
    check(backend, generation, start, &intent)?;
    opening.verify(backend)?;
    Ok(opening)
}

fn verify_observer(start: &Value, original: &Path, observer: &Value) -> Result<Value> {
    let directory = Path::new(document::text(observer, "原来源验证外层证据目录")?);
    validate_absolute_path(directory, LocalTestPathKind::ExistingDirectory)?;
    if directory.file_name().is_none_or(|name| name != OBSERVER) {
        return Err("来源接续未引用已审计的原验证外层目录".into());
    }
    let mut evidence = json!({});
    for (name, expected) in OBSERVER_FILES {
        let file = directory.join(name);
        validate_absolute_path(&file, LocalTestPathKind::ExistingFile)?;
        let binding = common::binding(&file)?;
        if binding["sha256"] != *expected {
            return Err("来源接续原外层验证证据的摘要发生变化".into());
        }
        evidence[*name] = binding;
    }
    let original_intent = document::read(&directory.join("intent.json"))?;
    let exit = document::read(&directory.join("exit.json"))?;
    let process = document::read(&directory.join("process.json"))?;
    if original_intent["mode"] != "source-verify"
        || Path::new(document::text(&original_intent["start"], "原外层 START")?)
            != Path::new(document::text(&start["path"], "当前 START 路径")?)
        || Path::new(document::text(
            &original_intent["output"],
            "原外层验证输出",
        )?) != original.join("source-runtime.json")
        || exit["pid"] != process["pid"]
        || exit["code"] != 1
        || exit["released"] != true
        || !exit["published_sha"].is_null()
    {
        return Err("原外层验证未证明同代验证在发布前失败并释放控制锁".into());
    }
    for (name, _) in OBSERVER_FILES {
        if common::binding(&directory.join(name))? != evidence[*name] {
            return Err("来源接续原外层验证证据在复核期间变化".into());
        }
    }
    Ok(evidence)
}
