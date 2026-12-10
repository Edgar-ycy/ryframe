use std::path::Path;

use serde_json::{Map, Value};

use crate::{Result, cli::FixtureServicesCommand, local_test_path::LocalTestPathKind};

use super::{insert_optional_path, insert_path};

#[path = "services/history.rs"]
pub(crate) mod history;
#[path = "services/initial.rs"]
pub(super) mod initial;
#[path = "services/lifecycle.rs"]
pub(crate) mod lifecycle;
#[path = "services/storage.rs"]
mod storage;

/// 在调用方持有原复制与服务账本保护时，从原服务清单复核跨启动观察。
#[cfg(windows)]
pub(in crate::recovery) fn observe_retained_reboot(
    backend: &Path,
    service: &Path,
) -> Result<Value> {
    use crate::recovery::clone::native::resources::common;

    let service = common::local_directory(backend, service, "h 原服务账本目录")?;
    let manifest_file = service.join("manifest.json");
    let manifest_binding = common::binding(&manifest_file)?;
    let manifest = common::read_bound(backend, &manifest_binding, "h 原服务清单")?;
    history::validate_manifest(&manifest)?;
    let review = common::bound_file(backend, &manifest["review"], "h 原服务审阅")?;
    let bootstrap = common::bound_file(backend, &manifest["bootstrap"], "h 原服务引导")?;
    let mut observation = lifecycle::execute(
        backend,
        "retained-redis-status",
        &review,
        &bootstrap,
        None,
        false,
    )?;
    let owner = common::binding(&service.join("state.json"))?;
    if observation["status"] != "retained_services_host_reboot_observed"
        || observation["owner"] != owner
        || observation["remote_writes"] != 0
    {
        return Err("h 原服务未形成可用于复制账本接续的跨启动观察".into());
    }
    common::bound_file(backend, &manifest_binding, "h 原服务清单尾验")?;
    common::bound_file(backend, &manifest["review"], "h 原服务审阅尾验")?;
    common::bound_file(backend, &manifest["bootstrap"], "h 原服务引导尾验")?;
    observation["inputs"] = serde_json::json!({
        "manifest":manifest_binding,"review":manifest["review"],"bootstrap":manifest["bootstrap"]
    });
    Ok(observation)
}

pub(super) fn fields(command: &FixtureServicesCommand, root: &Path) -> Result<Map<String, Value>> {
    let FixtureServicesCommand::Run(options) = command else {
        return Err("services 帮助没有私有请求".into());
    };
    let mut fields = Map::new();
    insert_path(
        &mut fields,
        "review",
        &options.review,
        root,
        LocalTestPathKind::ExistingFile,
    )?;
    insert_path(
        &mut fields,
        "environment",
        &options.environment,
        root,
        LocalTestPathKind::ExistingFile,
    )?;
    insert_optional_path(
        &mut fields,
        "owner_binding",
        options.owner_binding.as_ref(),
        root,
        LocalTestPathKind::ExistingFile,
    )?;
    Ok(fields)
}
