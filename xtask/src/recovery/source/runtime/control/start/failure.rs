//! 保存启动的首个失败阶段，不把错误原文或后像状态写入诊断收据。
use std::{
    error::Error,
    fmt,
    fs::Metadata,
    io::{self, Write},
    path::Path,
};

use crate::{
    Result,
    recovery::clone::native::{json as document, lifecycle::state, resources::common},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const FILE: &str = "start-failure.json";
const KIND: &str = "seed-source-start-failure";
const LABEL: &str = "源启动首因收据";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::recovery::source::evidence) enum Phase {
    BeforeApi,
    ApiStart,
    AfterApi,
    WorkerStart,
    AfterWorker,
    RunningObservation,
    RunningVerification,
    RunningEvidence,
    AfterRunningEvidence,
    StartReceipt,
    AfterStartReceipt,
}

impl Phase {
    pub(in crate::recovery::source::evidence) fn check<T>(
        self,
        result: Result<T>,
    ) -> std::result::Result<T, (Self, Box<dyn Error>)> {
        result.map_err(|error| (self, error))
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Category {
    StepFailed,
    SystemIo,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format_version: u64,
    kind: String,
    attempt: u64,
    controller: Value,
    intent: Value,
    phase: Phase,
    category: Category,
    os_error: Option<i32>,
}

pub(in crate::recovery::source::evidence) struct Bindings {
    attempt: u64,
    controller: Value,
    intent: Value,
}

impl Bindings {
    pub(in crate::recovery::source::evidence) fn capture(
        run: &Path,
        saved: &Value,
        output: &Path,
        attempt: u64,
    ) -> Result<Self> {
        let active = state::running_attempt(saved)?.ok_or("源启动缺少原持锁阶段")?;
        let (controller, _) = state::controller_record(run, attempt, active)?;
        Ok(Self {
            attempt,
            controller,
            intent: common::binding(&output.join("intent.json"))?,
        })
    }

    pub(in crate::recovery::source::evidence) fn publish(
        &self,
        backend: &Path,
        output: &Path,
        phase: Phase,
        error: &(dyn Error + 'static),
    ) -> Result<()> {
        let (category, os_error) = classify(error);
        let receipt = Receipt {
            format_version: 1,
            kind: KIND.into(),
            attempt: self.attempt,
            controller: self.controller.clone(),
            intent: self.intent.clone(),
            phase,
            category,
            os_error,
        };
        validate(backend, output, &receipt)?;
        document::publish_new(&output.join(FILE), &serde_json::to_value(&receipt)?, LABEL)
    }
}

pub(super) fn verify(backend: &Path, output: &Path, metadata: &Metadata) -> Result<()> {
    let path = output.join(FILE);
    if common::link_count_for(&path, metadata)? != 1 {
        return Err("源启动首因收据必须为单链接普通文件".into());
    }
    let binding = common::binding(&path)?;
    let receipt = serde_json::from_value(common::read_bound(backend, &binding, LABEL)?)
        .map_err(|_| "源启动首因收据字段或固定类别无效")?;
    validate(backend, output, &receipt)?;
    common::bound_file(backend, &binding, LABEL)?;
    Ok(())
}

fn validate(backend: &Path, output: &Path, receipt: &Receipt) -> Result<()> {
    common::local_directory(backend, output, LABEL)?;
    let run = output.parent().ok_or("源启动首因缺少原运行账本")?;
    if receipt.format_version != 1
        || receipt.kind != KIND
        || receipt.attempt == 0
        || output != run.join(format!("g{:04}", receipt.attempt))
        || (receipt.os_error.is_some() && receipt.category != Category::SystemIo)
    {
        return Err("源启动首因收据不属于原启动代次或固定诊断类别".into());
    }
    let saved = state::load(run, false)?;
    let active = original_attempt(&saved, receipt.attempt)?;
    let (controller, _) = state::controller_record(run, receipt.attempt, &active)?;
    if receipt.controller != controller
        || common::bound_file(backend, &controller, "源启动首因原控制器")?
            != state::controller_path(run, receipt.attempt)
        || common::bound_file(backend, &receipt.intent, "源启动首因原意图")?
            != output.join("intent.json")
    {
        return Err("源启动首因收据与原控制器或固定意图不同".into());
    }
    let intent = common::read_bound(backend, &receipt.intent, "源启动首因原意图")?;
    document::exact(
        &intent,
        &[
            "format_version",
            "kind",
            "request",
            "runtime_directory",
            "operations",
        ],
        "源启动原意图",
    )?;
    if intent["format_version"] != 1
        || intent["kind"] != "seed-source-runtime-intent"
        || intent["runtime_directory"] != json!(output.join("runtime"))
        || intent["request"] != common::binding(&output.join("request.json"))?
    {
        return Err("源启动首因的原意图与内部请求或运行目录不同".into());
    }
    document::exact(&intent["operations"], &["api", "worker"], "源启动原操作")?;
    Ok(())
}

fn original_attempt(saved: &Value, number: u64) -> Result<Value> {
    let mut active = state::attempts(saved)?
        .iter()
        .find(|row| row["number"] == number)
        .ok_or("源启动首因没有对应的正式阶段")?
        .clone();
    if active["stage"] != "seed-runtime"
        || active["mode"] != "source-generation-start"
        || !active["result"].is_null()
    {
        return Err("源启动首因只能属于未发布的原 START".into());
    }
    match active["status"].as_str() {
        Some("running") if active["finished_at"].is_null() && active["error_type"].is_null() => {}
        Some("failed") if active["finished_at"].is_string() && active["error_type"].is_string() => {
            active["status"] = json!("running");
            active["finished_at"] = Value::Null;
            active["error_type"] = Value::Null;
        }
        _ => return Err("源启动首因与原 START 账本状态不同".into()),
    }
    Ok(active)
}

fn classify(error: &(dyn Error + 'static)) -> (Category, Option<i32>) {
    let mut current = Some(error);
    while let Some(cause) = current {
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            return (Category::SystemIo, error.raw_os_error());
        }
        current = cause.source();
    }
    (Category::StepFailed, None)
}

pub(in crate::recovery::source::evidence) fn finish(
    primary: Box<dyn Error>,
    record: impl FnOnce(&(dyn Error + 'static)) -> Result<()>,
    cleanup: impl FnOnce() -> Result<()>,
) -> Box<dyn Error> {
    if record(primary.as_ref()).is_err() {
        let _ = writeln!(io::stderr().lock(), "SourceStartFailureReceiptUnavailable");
    }
    match cleanup() {
        Ok(()) => primary,
        Err(cleanup) => Box::new(CleanupFailure { primary, cleanup }),
    }
}

struct CleanupFailure {
    primary: Box<dyn Error>,
    cleanup: Box<dyn Error>,
}

impl fmt::Display for CleanupFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("源启动失败，原监督树回收或失败后像未确认。保留全部证据，不重放")?;
        if let (_, Some(code)) = classify(self.cleanup.as_ref()) {
            write!(formatter, "（清理系统错误码 {code}）")?;
        }
        Ok(())
    }
}

impl fmt::Debug for CleanupFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl Error for CleanupFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.primary.as_ref())
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/runtime/start_failure.rs"]
mod tests;
