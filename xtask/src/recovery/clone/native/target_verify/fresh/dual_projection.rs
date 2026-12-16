//! r4next 只消费唯一签收的双服务后继。原候选及其他部署沿用原选择路径。
use super::{
    super::resume_runtime::storage_projection,
    dual_history::{self, History},
    registration::combine,
    selection::Selected,
};
use crate::{
    Result,
    recovery::{
        clone::native::{cache::host_control, resources::common},
        fixture_control::services::lifecycle::query,
    },
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn select(
    backend: &Path,
    run: &Path,
    descriptor: &Value,
    request: &Value,
    original: &Value,
    live: bool,
) -> Result<(Selected, Value)> {
    // 不以目录存在与否选择代次。指定后继未签收、目录缺失或损坏时必须停止。
    let history = dual_history::read(backend, run, descriptor, request, original)?;
    if live {
        combine(observe(backend, &history), history.check())?;
    }
    project(
        &request["storage"],
        &history.result,
        &history.storage_request,
        &history.terminal,
        &history.receipt,
        &history.verified,
    )
}

fn observe(backend: &Path, history: &History) -> Result<()> {
    let result = &history.result;
    query::check_dual_storage(backend, &history.child, &result["rustfs"])?;
    let cache = &result["redis"];
    let request = common::read_bound(backend, &cache["request"], "双后继 Redis 请求")?;
    let runtime = common::read_bound(backend, &cache["runtime"], "双后继 Redis 运行代次")?;
    // 复核实时进程、监听和认证事实。三侧空像仅属于启动签收，不能作为初始化后的前提。
    if runtime["redis"] != cache["redis"]
        || host_control::observe(backend, &request, &runtime)? != runtime
    {
        return Err("双后继 Redis 实际身份变化".into());
    }
    Ok(())
}

fn project(
    original: &Value,
    result: &Value,
    storage_request: &Value,
    terminal: &Value,
    receipt: &Value,
    verified: &Value,
) -> Result<(Selected, Value)> {
    let rustfs = storage_projection(&result["rustfs"]["storage"]);
    let cache = &result["redis"];
    let redis = &cache["redis"];
    let before = &original["redis"];
    let mut allowed = before.clone();
    if before["platform"] != "windows" || redis["run_id"] == before["run_id"] {
        return Err("双后继必须具有新的 Windows Redis 认证代次".into());
    }
    for field in ["pid", "started", "run_id"] {
        allowed[field] = redis[field].clone();
    }
    if allowed != *redis
        || rustfs["identity"] == original["rustfs"]["identity"]
        || rustfs["sha256"] != original["rustfs"]["sha256"]
        || rustfs["identity"]["executable"] != original["rustfs"]["identity"]["executable"]
    {
        return Err("双服务后继使用了原进程或改变了原工具、Redis 配置或端口".into());
    }
    let runtime = json!({"kind":"candidate-dual-service-successor","storage":rustfs,
        "data_directory":storage_request["data_directory"],"api_url":storage_request["api_url"],
        "console_url":storage_request["console_url"],
        "lineage":{"terminal":terminal,"result":receipt,"verified":verified}});
    let selected = Selected {
        value: json!({"rustfs":rustfs,"redis":redis}),
        runtime: Some(runtime),
    };
    let evidence = json!({"redis":redis,"request":cache["request"],
        "runtime":cache["runtime"],"restart_result":receipt});
    Ok((selected, evidence))
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/target_verify/fresh/dual_projection.rs"]
mod tests;
