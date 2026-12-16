//! 后继 ARM 仅承接已签收的请求和该工作区的独立复验，不改变原夹具首代登记。
use super::{
    IndependentB1Review, Target, direct, disjoint, file_binding, fixture_storage, fresh,
    read_registration, verify_environment, verify_maintenance,
};
use crate::{
    Result,
    recovery::{
        clone::native::{json as document, resources::common, target_verify::guard::Inputs},
        inputs::target::verify_successor_inventory,
    },
};
use serde_json::Value;
use std::path::Path;

pub(super) fn observe(
    backend: &Path,
    workspace: &Path,
    source: &direct::Source,
    next: &direct::Successor,
    live: bool,
    #[cfg(windows)] protected: Option<&super::projection::Projection>,
) -> Result<(Target, IndependentB1Review)> {
    let workspace = common::local_directory(backend, workspace, "后继 ARM 工作区")?;
    let init = workspace.join("target/initialized.json");
    let register = workspace.join("registration.json");
    let released = workspace.join("initialized-files.json");
    let verify = common::bound_file(backend, &next.verification, "后继 ARM 复验")?;
    let observation = verify.parent().ok_or("后继 ARM 复验缺少目录")?;
    let guards = Inputs::open([
        register.clone(),
        init.clone(),
        released.clone(),
        verify.clone(),
    ])?;
    let root = Inputs::directory(observation)?;
    let registration = file_binding(backend, &register, "后继 ARM 登记")?;
    let initialized = file_binding(backend, &init, "后继 ARM 初始化")?;
    let files = file_binding(backend, &released, "后继 ARM 释放快照")?;
    let registered = read_registration(backend, &workspace, &registration)?;
    let environment = registered["environment"].clone();
    verify_environment(backend, &environment)?;
    let fixture = fixture_storage::resolve(backend, &registration, None, live)?
        .ok_or("后继 ARM 必须使用原夹具服务")?;
    super::super::arm_input::require_disjoint_paths(observation, &workspace)?;
    super::super::arm_input::require_disjoint_paths(observation, &fixture.run)?;
    let state = fixture.state_binding().clone();
    let bridges = document::array(source.bridges(), "后继 ARM 原构建桥接")?;
    let result = fresh::observe_successor_arm(
        backend,
        &workspace,
        &next.relation,
        observation,
        bridges,
        live,
        |original, request| {
            let saved = common::read_bound(backend, &registered["request"], "后继目标请求")?;
            let prepared = document::read(&workspace.join("target/prepare.json"))?;
            if request != &saved || prepared["request"] != registered["request"] {
                return Err("后继 ARM 目标登记与原初始化绑定不同".into());
            }
            match_target(request, source.binding(), &next.relation)?;
            disjoint(&source.request["source"], &request["target"])?;
            verify_successor_inventory(
                backend,
                &next.verification,
                &initialized,
                original,
                request,
            )?;
            #[cfg(windows)]
            match protected {
                Some(held) => {
                    // 仅借用维护构建。上面的后继初始化历史、库存和代次仍完整核对。
                    held.fresh_inventory(backend)?;
                    let boundary = || require_held(&fixture.run, request, bridges, live);
                    boundary()?;
                    super::super::arm_input::finish(
                        held.checkpoint(backend, request, bridges),
                        boundary(),
                    )?;
                }
                None => verify_maintenance(backend, request, bridges)?,
            }
            #[cfg(not(windows))]
            verify_maintenance(backend, request, bridges)?;
            Ok(IndependentB1Review {
                binding: request["review"].clone(),
                collision_projection: next.relation["collision_projection"].clone(),
            })
        },
    );
    let review = super::super::arm_input::finish(
        result,
        (|| {
            guards.check()?;
            root.check()?;
            fixture.check(backend)?;
            source.check(backend)?;
            common::bound_file(backend, &next.verification, "后继 ARM 复验")?;
            Ok(())
        })(),
    )?;
    Ok((
        Target {
            registration,
            initialized,
            files,
            environment,
            generation: fixture.binding,
            state,
            side: "candidate".to_owned(),
        },
        review,
    ))
}

#[cfg(windows)]
fn require_held(run: &Path, request: &Value, bridges: &[Value], live: bool) -> Result<()> {
    if live
        || !bridges.is_empty()
        || request["target"]["scope_id"] != "fixture-candidate-v1p14r4next"
    {
        return Err("后继维护构建仅在 r4next 无桥接的独立恢复读窗内复用".into());
    }
    crate::recovery::clone::native::lifecycle::lock::ProcessGuard::require_existing_named_held(
        run,
        "run-control.guard",
    )
}

fn match_target(request: &Value, binding: &Value, relation: &Value) -> Result<()> {
    if request["format_version"] != 2
        || request["kind"] != "devex-clone-fresh-target-successor"
        || request["side"] != "candidate"
        || request["candidate_relationship"] != *binding
        || request["review"] != relation["review"]
        || request["target"]["scope_id"] != relation["target"]["scope_id"]
        || request["reset"]["sentinel_key"] != relation["target"]["sentinel_key"]
    {
        return Err("后继 ARM 的原关系、审阅、候选范围或哨兵不同".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/successor/arm_target_successor.rs"]
mod tests;
