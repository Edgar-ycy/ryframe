//! 正式来源验证父执行链；远端未知结果只保留证据，不重放生产者或缓存事务。
pub(super) use super::session::Mode;
use super::{
    candidate_direct, producer,
    session::{CandidateSession, Session},
};
use crate::{
    Result,
    recovery::clone::native::{
        export::transport::{SystemTransport, Transport},
        json as document,
        resources::common,
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[path = "execution/normal.rs"]
mod normal;
#[path = "execution/recover.rs"]
mod recover;
#[path = "execution/saved.rs"]
pub(super) mod saved;
#[path = "execution/warm.rs"]
mod warm;

pub(in crate::recovery::source) fn run(
    backend: &Path,
    start: &Path,
    output: &Path,
    recover: bool,
) -> Result<Value> {
    if !recover {
        let binding = common::binding(start)?;
        let request = common::read_bound(backend, &binding, "来源运行验证请求")?;
        if request["kind"] == super::candidate_direct::REQUEST_KIND {
            return normal::candidate::run(backend, &request, output, &SystemTransport);
        }
    }
    let mode = if recover { Mode::Recover } else { Mode::Verify };
    run_with(backend, start, output, mode, &SystemTransport)
}

pub(super) fn run_retry(
    backend: &Path,
    start: &Path,
    predecessor: &Path,
    output: &Path,
) -> Result<Value> {
    run_with(
        backend,
        start,
        output,
        Mode::RetryBeforeProducer(predecessor),
        &SystemTransport,
    )
}

pub(in crate::recovery::source) fn run_resume(
    backend: &Path,
    start: &Path,
    predecessor: &Path,
    output: &Path,
) -> Result<Value> {
    run_with(
        backend,
        start,
        output,
        Mode::ResumeBeforeProducer(predecessor),
        &SystemTransport,
    )
}

// 正式入口与验收仅选择资源端口；来源、锁、阶段与发布仍由同一 Session 执行。
pub(super) fn run_with<T: Transport + Sync>(
    backend: &Path,
    start: &Path,
    output: &Path,
    mode: Mode<'_>,
    transport: &T,
) -> Result<Value> {
    let session = Session::open(backend, start, output, mode, transport)?;
    let result = if session.recover {
        recover::run(&session)
    } else {
        normal::run(&session)
    };
    let result = match result {
        Err(error) if !session.recover && session.directory.is_dir() => {
            let failed = session.directory.join("failed.json");
            let published = document::write_new(
                &failed,
                &json!({"status":"failed","error":"SourceRuntimeError"}),
            );
            match published {
                Ok(()) => Err(error),
                Err(publication) => Err(format!("来源验证失败：{error}；失败收据 {} 发布也失败：{publication}；保留现场，禁止重放",failed.display()).into()),
            }
        }
        result => result,
    };
    session.finish(result)
}

pub(in crate::recovery::source::evidence) struct Facts {
    pub(in crate::recovery::source::evidence) authority: Value,
    pub(in crate::recovery::source::evidence) descriptor: Value,
    pub(in crate::recovery::source::evidence) lineage: Value,
    pub(in crate::recovery::source::evidence) model: Value,
}

impl Facts {
    pub(in crate::recovery::source::evidence) fn from_parts(
        admission: &candidate_direct::Admission,
        authority: &Value,
        descriptor: &Value,
        lineage: Value,
    ) -> Self {
        Self {
            authority: authority.clone(),
            descriptor: descriptor.clone(),
            model: json!({"start_descriptor":authority,"request":admission.initialized.request,
                "receipt":{"dataset_lineage":descriptor},"lineage":lineage}),
            lineage,
        }
    }

    pub(in crate::recovery::source::evidence) fn producer<'a, T>(
        &'a self,
        session: &'a CandidateSession<'_, T>,
        tool: &'a Path,
        execution_sha: &'a str,
    ) -> producer::Inputs<'a> {
        producer::Inputs {
            backend: &session.admission.backend,
            execution: &session.admission.runtime.execution,
            directory: &session.directory,
            start: &self.authority,
            lineage: &self.descriptor,
            environment: &session.environment,
            tool,
            coordinator: &session.coordinator,
            execution_sha,
            historical: false,
        }
    }
}

pub(in crate::recovery::source::evidence) fn producer_origin<T>(
    session: &CandidateSession<'_, T>,
) -> Result<(PathBuf, String)> {
    let actual = crate::rate_limit::current_tool_binding()?;
    let path = PathBuf::from(document::text(&actual["path"], "候选原生业务工具路径")?);
    Ok((path, execution_sha(&session.admission)?))
}

pub(in crate::recovery::source::evidence) fn execution_sha(
    admission: &candidate_direct::Admission,
) -> Result<String> {
    let receipt = document::read(&admission.runtime.output.join("backend-build.json"))?;
    let sha = document::text(
        &receipt["sources"]["full"]["source"]["snapshot"]["head"],
        "候选实际构建源码",
    )?;
    Ok(sha.to_owned())
}

pub(in crate::recovery::source::evidence) fn refresh_lease(
    execution: &Path,
    configuration: &Value,
) -> Result<i64> {
    use crate::recovery::clone::native::s3::app_configuration;
    let mut snapshots = Vec::new();
    let settings = app_configuration::load(execution, configuration, &mut snapshots)?;
    let raw = settings
        .get("auth")
        .and_then(toml::Value::as_table)
        .and_then(|auth| auth.get("refresh_token_expire"))
        .and_then(toml::Value::as_str)
        .ok_or("候选 API 缺少已绑定的刷新会话租期")?
        .trim();
    let (number, scale) = match raw.as_bytes().last() {
        Some(b'h') => (&raw[..raw.len() - 1], 3_600_i64),
        Some(b'm') => (&raw[..raw.len() - 1], 60),
        Some(b's') => (&raw[..raw.len() - 1], 1),
        _ => (raw, 1),
    };
    let lease = number
        .trim()
        .parse::<i64>()?
        .checked_mul(scale)
        .filter(|lease| (1..=604_800).contains(lease))
        .ok_or("候选 API 刷新会话租期越界")?;
    app_configuration::unchanged(&snapshots)?;
    Ok(lease)
}
