//! r4next 只消费唯一签收的双服务后继。原候选及其他部署沿用原选择路径。
use super::{
    super::{guard::Inputs, resume_runtime::storage_projection},
    dual_history::{self, History},
    registration::combine,
    selection::Selected,
};
use crate::{
    Result,
    recovery::{
        clone::native::{cache::host_control, json as document, resources::common},
        fixture_control::services::lifecycle::query,
    },
};
use serde_json::{Value, json};
use std::path::Path;

const MANIFEST: &str = "8e68e935639bc8c2d11135cbdbf98db6f43ae08d4db44f92a2a9f479fdba0104";

// 历史选择只有请求值，必须从该次事故的子清单取回原签发绑定。
// 这里不能经 Admission 重建请求，重建来源会再次读取 prepare 历史。
pub(in crate::recovery::clone::native::target_verify) fn registered(
    backend: &Path,
    run: &Path,
    request: &Value,
    live: bool,
    registration: Option<&Value>,
) -> Result<(Selected, Value)> {
    let run = common::local_directory(backend, run, "r4 原服务目录")?;
    let child = run.join("candidate-source-export/dual-successor");
    let binding = common::binding(&common::common_file(
        backend,
        &child.join("manifest.json"),
        "双后继清单",
    )?)?;
    if binding["sha256"] != MANIFEST {
        return Err("r4next 的唯一子清单与已签事故代次不同".into());
    }
    let manifest = common::read_bound(backend, &binding, "r4next 双后继清单")?;
    let descriptor = &manifest["successor_request"];
    let terminal = common::read_bound(backend, &manifest["terminal"], "双后继原终态")?;
    let original = common::read_bound(backend, &terminal["original_request"], "终态原请求")?;
    if let Some(reg) = registration {
        let state = common::binding(&common::common_file(
            backend,
            &run.join("state.json"),
            "原夹具状态",
        )?)?;
        require_registration(reg, &run, &manifest, &state)?;
    }
    let history = dual_history::read(backend, &run, descriptor, request, &original)?;
    if history.child != child
        || history.result["manifest"] != binding
        || history.terminal != manifest["terminal"]
    {
        return Err("r4next 选择与已验子账本、终态或清单不一致".into());
    }
    from_history(backend, request, &history, live)
}

fn require_registration(
    registration: &Value,
    run: &Path,
    manifest: &Value,
    state: &Value,
) -> Result<()> {
    if registration["request"] != manifest["successor_request"]
        || registration["storage_run"]
            != json!({"path":run, "manifest":manifest["service_manifest"],"state":state})
    {
        return Err("准备登记与 r4next 原请求、服务清单或状态不一致".into());
    }
    Ok(())
}

pub(in crate::recovery::clone::native::target_verify) fn prepared(
    backend: &Path,
    target: &Path,
    request: &Value,
) -> Result<Value> {
    let root = target.parent().ok_or("后继准备目标缺少登记目录")?;
    let path = common::common_file(backend, &root.join("registration.json"), "后继准备登记")?;
    let held = Inputs::open([path.clone()])?;
    let result = (|| {
        let registration = document::read(&path)?;
        document::exact(
            &registration,
            &[
                "format_version",
                "kind",
                "request",
                "environment",
                "storage_run",
                "target_directory",
            ],
            "后继准备登记",
        )?;
        if target != root.join("target")
            || registration["format_version"] != 1
            || registration["kind"] != "devex-clone-fresh-target-registration"
            || registration["target_directory"] != json!(target)
        {
            return Err("r4next 目标与原准备登记不同".into());
        }
        let run = Path::new(document::text(
            &registration["storage_run"]["path"],
            "后继服务目录",
        )?);
        let (selected, _) = registered(backend, run, request, false, Some(&registration))?;
        Ok(selected.value)
    })();
    combine(result, held.check())
}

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
    from_history(backend, request, &history, live)
}

fn from_history(
    backend: &Path,
    request: &Value,
    history: &History,
    live: bool,
) -> Result<(Selected, Value)> {
    if live {
        combine(observe(backend, history), history.check())?;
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
