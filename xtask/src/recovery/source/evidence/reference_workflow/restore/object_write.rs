//! 受调用方检查点约束的单次条件 PUT，保留独立后像核验之前的证据。
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::{
            digest, json as document, metadata,
            resources::common,
            s3::{self, Configuration, PutRequest, app_configuration},
            target_verify::{guard::Inputs, publication},
        },
        inputs::domain::BUCKETS,
    },
};

pub(super) struct Create<'a> {
    pub(super) backend: &'a Path,
    pub(super) configuration_root: &'a Path,
    pub(super) work: &'a Path,
    pub(super) artifact_root: &'a Path,
    pub(super) task: &'a Value,
    pub(super) manifest: &'a Value,
    pub(super) target_s3: &'a Value,
    pub(super) scope: &'a str,
}

pub(super) fn send_once(
    spec: &Create<'_>,
    checkpoint: &dyn Fn() -> Result<()>,
    send: impl FnOnce(PutRequest) -> Result<Value>,
) -> Result<Value> {
    checkpoint().map_err(|error| {
        format!(
            "参考恢复对象条件创建前置检查未通过；未启动写请求；{}",
            checkpoint_cause(error.as_ref())
        )
    })?;
    let work = common::local_directory(spec.backend, spec.work, "参考恢复对象证据目录")?;
    let request = prepare(spec)?;
    let mut snapshots = Vec::new();
    app_configuration::load(
        spec.configuration_root,
        &spec.target_s3["configuration"],
        &mut snapshots,
    )?;
    let input_paths =
        std::iter::once(request.source.clone()).chain(snapshots.into_iter().map(|(path, _)| path));
    let held = Inputs::open(input_paths).map_err(|error| {
        format!(
            "发送前无法保护对象载荷与配置；未启动写请求；{}",
            cause(error.as_ref())
        )
    })?;
    let actual = digest::file(&request.source)?;
    if actual.bytes != request.expected_bytes || actual.sha256 != request.expected_sha256 {
        return Err("参考恢复原对象载荷在建立保护期间变化".into());
    }

    let intent = intent(spec, &request);
    let attempt = Attempt::new(&work, &intent)?;
    let evidence = match Inputs::open([attempt.request.clone(), attempt.diagnostic.clone()]) {
        Ok(inputs) => inputs,
        Err(error) => {
            let detail = format!("发送前无法保护意图与诊断；{}", cause(error.as_ref()));
            return attempt.finish(Outcome::NotStarted, &detail);
        }
    };
    let check_inputs = || -> std::result::Result<(), String> {
        checkpoint().map_err(|e| format!("现场检查点；{}", checkpoint_cause(e.as_ref())))?;
        held.check()
            .map_err(|e| format!("载荷与配置保护；{}", cause(e.as_ref())))?;
        evidence
            .check()
            .map_err(|e| format!("意图与诊断保护；{}", cause(e.as_ref())))?;
        Configuration::read_app_binding(spec.configuration_root, spec.target_s3)
            .map_err(|e| format!("对象配置绑定；{}", cause(e.as_ref())))?;
        Ok(())
    };
    let (outcome, detail) = match check_inputs() {
        Err(reason) => (Outcome::NotStarted, format!("发送前核验失败；{reason}")),
        Ok(()) => {
            let response = send(request);
            let after = check_inputs();
            let (outcome, category) = classify(response);
            match after {
                Ok(()) => (outcome, format!("条件创建返回；{category}")),
                Err(reason) => (
                    Outcome::Unknown(Some("PostWriteBindingChanged")),
                    format!("发送后核验失败；{reason}；条件创建返回；{category}"),
                ),
            }
        }
    };
    drop(evidence);
    attempt.finish(outcome, &detail)
}

fn checkpoint_cause(error: &(dyn std::error::Error + 'static)) -> String {
    match error.downcast_ref::<super::GuardFailure>() {
        Some(failure) => failure.to_string(),
        None => cause(error).to_owned(),
    }
}

// 原始错误可能携带私有参数或响应正文，仅返回固定类别。
pub(super) fn cause(error: &(dyn std::error::Error + 'static)) -> &'static str {
    use std::io::ErrorKind;
    match error
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
    {
        Some(ErrorKind::NotFound) => "文件不存在",
        Some(ErrorKind::PermissionDenied) => "访问被拒绝",
        Some(ErrorKind::TimedOut) => "操作超时",
        Some(ErrorKind::InvalidData) => "数据无效",
        Some(_) => "输入输出错误",
        None => "未分类错误",
    }
}

fn prepare(spec: &Create<'_>) -> Result<PutRequest> {
    document::exact(
        spec.task,
        &["kind", "bucket", "key", "relative", "metadata"],
        "参考恢复对象任务",
    )?;
    if spec.task["kind"] != "object" {
        return Err("参考恢复条件创建只接受对象任务".into());
    }
    common::scope_id(spec.scope)?;
    let bucket = document::text(&spec.task["bucket"], "参考恢复对象桶")?;
    let key = document::text(&spec.task["key"], "参考恢复对象键")?;
    if !BUCKETS.contains(&bucket) {
        return Err("参考恢复对象桶未登记".into());
    }
    s3::protocol::validate_key(spec.scope, key, false)?;
    // 在首轮现场核验之后才解析清单并读取原件，写意图前仍校验持有的载荷。
    let binding =
        super::model::bound_artifact(spec.artifact_root, spec.manifest, &spec.task["relative"])?;
    let root = common::local_directory(spec.backend, spec.artifact_root, "原备份根目录")?;
    let relative = document::text(&spec.task["relative"], "原备份对象相对路径")?;
    let source = digest::safe_file(&root, relative)?;
    let source = common::common_file(spec.backend, &source, "原备份对象载荷")?;
    let artifact = document::exact(&binding, &["path", "bytes", "sha256"], "原备份对象绑定")?;
    if source != Path::new(document::text(&artifact["path"], "原备份对象路径")?) {
        return Err("参考恢复对象任务与原备份文件路径不同".into());
    }
    let expected_bytes = artifact["bytes"].as_u64().ok_or("原对象字节数无效")?;
    let expected_sha256 = document::text(&artifact["sha256"], "原对象摘要")?.to_owned();
    Ok(PutRequest {
        configuration: Configuration::read_app_binding(spec.configuration_root, spec.target_s3)?,
        bucket: bucket.to_owned(),
        key: key.to_owned(),
        source,
        expected_bytes,
        expected_sha256,
        metadata: metadata::copy(&spec.task["metadata"])?,
    })
}

fn intent(spec: &Create<'_>, request: &PutRequest) -> Value {
    json!({"format_version":1,"kind":"ryframe-native-s3-put-if-absent-intent","transport":"rust-s3-sigv4",
        "scope_id":spec.scope,"endpoint":spec.target_s3["endpoint"],"region":spec.target_s3["region"],
        "bucket":request.bucket,"key":request.key,"source":request.source,
        "expected":{"bytes":request.expected_bytes,"sha256":request.expected_sha256},"metadata":request.metadata})
}

struct Attempt {
    request: PathBuf,
    diagnostic: PathBuf,
    pending: Value,
    pending_digest: digest::FileDigest,
}

impl Attempt {
    fn new(work: &Path, intent: &Value) -> Result<Self> {
        let request = work.join(format!(
            "object-create-{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        let diagnostic = request.with_extension("diagnostic.json");
        publication::publish(&request, intent)?;
        let pending = Outcome::Unknown(Some("WriteResultNotRecorded")).diagnostic(&request);
        publication::publish(&diagnostic, &pending)?;
        let pending_digest = digest::file(&diagnostic)?;
        Ok(Self {
            request,
            diagnostic,
            pending,
            pending_digest,
        })
    }

    fn finish(self, outcome: Outcome, detail: &str) -> Result<Value> {
        let record = outcome.diagnostic(&self.request);
        if digest::file(&self.diagnostic)? != self.pending_digest
            || document::read(&self.diagnostic)? != self.pending
        {
            return Err("对象条件创建诊断变化；保留原现场，禁止自动重试".into());
        }
        document::write_replace(&self.diagnostic, &record)?;
        if document::read(&self.diagnostic)? != record {
            return Err("对象条件创建诊断在发布后变化；保留现场".into());
        }
        if let Outcome::Created(response) = outcome {
            return Ok(json!({"status":"created_unverified","response":response,
                "request_file":self.request,"diagnostic_file":self.diagnostic}));
        }
        Err(format!(
            "对象条件创建未确认：{}；{detail}；检查 {}；禁止降级或自动重试",
            outcome.fields().0,
            self.diagnostic.display()
        )
        .into())
    }
}

enum Outcome {
    NotStarted,
    AlreadyExists,
    Denied,
    Created(Value),
    Unknown(Option<&'static str>),
}

impl Outcome {
    fn fields(&self) -> (&'static str, Option<&'static str>, bool) {
        match self {
            Self::NotStarted => ("not_started", Some("PreconditionsChanged"), false),
            Self::AlreadyExists => ("already_exists", None, false),
            Self::Denied => ("denied", None, false),
            Self::Created(_) => ("created_unverified", None, true),
            Self::Unknown(error) => ("needs_reconciliation", *error, true),
        }
    }

    fn diagnostic(&self, request: &Path) -> Value {
        let (status, error_type, may_write) = self.fields();
        // 进程内调用无子进程退出码，字段保留为空。
        json!({"format_version":1,"request_file":request,"outcome":status,"returncode":null,
            "error_type":error_type,"remote_write_may_have_occurred":may_write,"automatic_retry_permitted":false})
    }
}

fn classify(result: Result<Value>) -> (Outcome, &'static str) {
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            return (
                Outcome::Unknown(Some("NativePutFailed")),
                cause(error.as_ref()),
            );
        }
    };
    if value["automatic_retry_permitted"] != false
        || value.as_object().is_none_or(|fields| {
            fields.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "status"
                        | "reason"
                        | "http_status"
                        | "response"
                        | "remote_write_may_have_occurred"
                        | "automatic_retry_permitted"
                )
            })
        })
    {
        return (
            Outcome::Unknown(Some("InvalidOutcome")),
            "返回字段或重试约束无效",
        );
    }
    match (
        value["status"].as_str(),
        value["http_status"].as_u64(),
        value["remote_write_may_have_occurred"].as_bool(),
    ) {
        (Some("created_unverified"), Some(200), Some(true)) => {
            match response_identity(&value["response"]) {
                Some(response) => (Outcome::Created(response), "创建响应待核验"),
                None => (Outcome::Unknown(Some("InvalidOutcome")), "创建响应身份无效"),
            }
        }
        (Some("already_exists"), Some(412), Some(false)) => (Outcome::AlreadyExists, "对象已存在"),
        (Some("denied"), Some(401 | 403), Some(false)) => (Outcome::Denied, "对象服务拒绝请求"),
        (Some("needs_reconciliation"), status, Some(true)) => {
            let reason = match value["reason"].as_str() {
                Some("timeout") => "条件创建超时",
                Some("connect") => "对象服务连接失败",
                Some("transport") => "条件创建传输失败",
                Some("source_changed") => "发送期间原始载荷变化",
                Some("configuration_binding_changed") => "发送期间配置绑定变化",
                Some("success_response_incomplete") => "成功响应缺少完整标识",
                _ if matches!(status, Some(500..=599)) => "对象服务端错误",
                _ => "条件创建结果未确认",
            };
            (Outcome::Unknown(None), reason)
        }
        _ => (
            Outcome::Unknown(Some("InvalidOutcome")),
            "返回状态与写入标志不匹配",
        ),
    }
}

pub(in crate::recovery) fn response_identity(value: &Value) -> Option<Value> {
    let fields = value.as_object()?;
    let text = |key| {
        fields
            .get(key)?
            .as_str()
            .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
    };
    let etag = text("ETag")?;
    match fields.len() {
        1 => Some(json!({"ETag":etag})),
        2 => Some(json!({"ETag":etag,"VersionId":text("VersionId")?})),
        _ => None,
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/object_write_tests.rs"]
mod tests;
