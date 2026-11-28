//! 同代接续只消费已审计的前置只读失败，原验证目录继续单独保存。
use super::pre_producer_prefix;
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::clone::native::{json as document, resources::common},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) const DIRECTORY: &str = "verification-retry";
pub(super) const INTENT: &str = "audit/source-verification-retry-intent.json";
const ORIGINAL: &str = "verification";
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

pub(super) fn is_verification_directory(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(ORIGINAL | DIRECTORY)
    )
}

pub(super) fn is_retry_directory(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == DIRECTORY)
}

pub(super) fn selected_directory(
    backend: &Path,
    generation: &Path,
    start: &Value,
) -> Result<PathBuf> {
    let retry = generation.join(DIRECTORY);
    match fs::symlink_metadata(&retry) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(generation.join(ORIGINAL)),
        Err(error) => Err(error.into()),
        Ok(_) => {
            let path = common::common_file(backend, &retry.join(INTENT), "来源接续意图")?;
            let intent = document::read(&path)?;
            check(backend, generation, start, &intent)?;
            Ok(retry)
        }
    }
}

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
        "kind":"restore-source-verification-retry-intent",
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
