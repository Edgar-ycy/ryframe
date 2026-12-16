//! fresh-target 正式生命周期；写操作保持显式意图、真实前后像和持锁发布。
mod status;
mod storage;
pub(crate) use status::observe;

pub(crate) fn storage_run(
    backend: &std::path::Path,
    descriptor: &serde_json::Value,
    owner: Option<&super::guard::Generation>,
) -> crate::Result<std::path::PathBuf> {
    storage::load_owned(backend, descriptor, owner)
}

#[cfg(windows)]
pub(in crate::recovery) mod dual_history;
#[cfg(windows)]
pub(super) mod dual_projection;
mod environment;
mod failure;
pub(crate) mod initialize;
pub(crate) mod initialized_objects;
pub(crate) mod objects;
mod prepare;
mod receipts;
pub(crate) mod reconcile;
pub(crate) mod registration;
pub(crate) mod resources;
mod resume_prepare;
pub(crate) mod selection;
mod snapshot;
pub(super) mod successor;
pub(in crate::recovery) use successor::observe_arm as observe_successor_arm;
pub(crate) mod verify;
pub(crate) use prepare::{prepare, resume as resume_prepare};

pub(crate) fn dispatch(
    backend: &std::path::Path,
    options: &crate::cli::FreshTargetOptions,
) -> crate::Result<serde_json::Value> {
    super::cli::execute(
        backend,
        &options.workspace,
        "cli-dispatch",
        &serde_json::json!({
        "operation":options.operation.as_str(),"write":options.write,"supplied":[options.request.is_some(),
        options.environment.is_some(),options.storage_run.is_some(),options.observation_dir.is_some()]}),
    )?;
    if let crate::cli::FreshTargetOperation::PrepareSuccessor { bytes, sha256 } = options.operation
    {
        return prepare::prepare_with(
            backend,
            &options.workspace,
            options.request.as_deref().ok_or("后继准备缺少请求")?,
            options.environment.as_deref().ok_or("后继准备缺少环境")?,
            options
                .storage_run
                .as_deref()
                .ok_or("后继准备缺少原服务账本")?,
            Some((bytes, sha256)),
        );
    }
    match options.operation.as_str() {
        "prepare" => prepare(
            backend,
            &options.workspace,
            options.request.as_deref().ok_or("prepare 缺少请求")?,
            options
                .environment
                .as_deref()
                .ok_or("prepare 缺少环境文件")?,
            options
                .storage_run
                .as_deref()
                .ok_or("prepare 缺少存储运行")?,
        ),
        "resume-prepare" => resume_prepare(backend, &options.workspace),
        "initialize" => initialize::execute(backend, &options.workspace, false),
        "resume-initialize" => initialize::execute(backend, &options.workspace, true),
        "reconcile-preflight" => reconcile::execute(backend, &options.workspace),
        "verify" | "verify-incident" | "close-incident" => verify::execute(
            options.request.as_deref(),
            options.operation == crate::cli::FreshTargetOperation::CloseIncident,
            backend,
            &options.workspace,
            options
                .observation_dir
                .as_deref()
                .ok_or("verify 缺少观察目录")?,
        ),
        _ => Err("原生 fresh 入口拒绝未接线的生命周期操作".into()),
    }
}
