//! 只在原 r4next 存储锁和已保护四树的一次同步观察中借用发布库存。
use super::{Context, bound::SuccessorConfiguration, digest, document, maintenance};
use crate::{
    Result,
    recovery::{
        clone::native::{
            bridge, cache::handoff::locks::Storage, lifecycle::lock::ProcessGuard,
            resources::common,
        },
        fixture_control::{
            source_pair::execution::held_backend_snapshot,
            successor::arm_target::projection::Projection,
        },
        inputs::target::TargetRequest,
        runtime::dataset_authority::reads,
    },
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

#[derive(PartialEq)]
struct Binding {
    backend: PathBuf,
    execution: PathBuf,
    manifest: Value,
    review: Value,
    publication: Value,
    maintenance: Value,
    snapshot: Value,
}

impl SuccessorConfiguration {
    /// 调用方在同一工作、运行和存储锁内，先进入原来源保护，再执行本次检查。
    /// 完整首检、首次对照和终检在作用域外走原路径。
    pub(in crate::recovery) fn with_restore_maintenance<T>(
        backend: &Path,
        request: &TargetRequest,
        projection: &Projection,
        storage: &Storage,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let boundary = || {
            storage.check()?;
            projection.fresh_inventory(backend)?;
            ProcessGuard::require_existing_named_held(&storage.directory, "run-control.guard")?;
            request.document.assert_unchanged()?;
            let target = &request.document.value;
            let manifest = storage
                .directory
                .join("candidate-source-export/dual-successor/manifest.json");
            let descriptor =
                common::binding(&common::common_file(backend, &manifest, "原双后继清单")?)?;
            let manifest = common::read_bound(backend, &descriptor, "原双后继清单")?;
            let snapshot =
                held_backend_snapshot(&request.execution).ok_or("后继维护来源未受保护")?;
            let publication = &target["execution_backend"]["execution_source"];
            if target["target"]["scope_id"] != "fixture-candidate-v1p14r4next"
                || target["kind"] != "devex-clone-fresh-target-successor"
                || manifest["successor_request"] != document::binding(&request.document)
                || request.execution_binding["execution_source"] != *publication
                || request.execution_binding["source"] != snapshot
            {
                return Err("后继维护核验必须绑定原存储、签发请求和发布执行树".into());
            }
            Ok(Binding {
                backend: backend.to_owned(),
                execution: request.execution.clone(),
                manifest: descriptor,
                review: target["review"].clone(),
                publication: publication.clone(),
                maintenance: target["maintenance_build"].clone(),
                snapshot,
            })
        };
        scoped(boundary, operation)
    }
}

struct Window {
    binding: Binding,
    busy: Cell<bool>,
    failed: Cell<bool>,
    used: Cell<bool>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Window>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        ACTIVE.take();
    }
}

fn scoped<T>(
    boundary: impl Fn() -> Result<Binding>,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    ACTIVE.with_borrow(|active| -> Result<()> {
        if let Some(window) = active {
            window.failed.set(true);
            return Err("后继维护保护不能嵌套".into());
        }
        Ok(())
    })?;
    let binding = boundary()?;
    ACTIVE.set(Some(Window {
        binding,
        busy: Cell::new(false),
        failed: Cell::new(false),
        used: Cell::new(false),
    }));
    let _reset = Reset;
    let result = operation();
    let after = boundary();
    let window = ACTIVE.take().ok_or("后继维护保护已丢失")?;
    let checked = after.and_then(|current| {
        if current != window.binding
            || window.failed.get()
            || (result.is_ok() && !window.used.get())
        {
            return Err("后继维护原件、锁或核验状态不符".into());
        }
        Ok(())
    });
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(format!("{error}；后继维护后验也失败：{after}").into()),
    }
}

fn observe<T>(operation: impl FnOnce(&Binding) -> Result<T>) -> Result<Option<T>> {
    ACTIVE.with_borrow(|active| {
        let Some(window) = active else {
            return Ok(None);
        };
        if window.failed.get() || window.busy.replace(true) {
            window.failed.set(true);
            return Err("后继维护保护已失效".into());
        }
        let observed = operation(&window.binding);
        window.busy.set(false);
        if observed.is_err() {
            window.failed.set(true);
        }
        let value = observed?;
        if window.failed.get() {
            return Err("后继维护保护曾被嵌套使用".into());
        }
        window.used.set(true);
        Ok(Some(value))
    })
}

pub(super) fn reject_publish() -> Result<()> {
    observe::<()>(|_| Err("后继配置签发不能借用恢复维护来源".into())).map(drop)
}

pub(super) fn verify(root: &Path, context: &Context) -> Result<Option<Value>> {
    observe(|bound| {
        let mut review = document::binding(&context.review);
        review["canonical_sha256"] = json!(digest::plan_hash(&context.review.value)?);
        if !reads::is_active()
            || root.as_os_str() != bound.backend.as_os_str()
            || context.execution.as_os_str() != bound.execution.as_os_str()
            || review != bound.review
            || document::binding(&context.publication) != bound.publication
            || context.bootstrap.value["maintenance"] != bound.maintenance
            || context.projection["candidate"]["scope_id"] != "fixture-candidate-v1p14r4next"
            || held_backend_snapshot(&context.execution).as_ref() != Some(&bound.snapshot)
        {
            return Err("后继维护核验跨越原审阅、发布清单、协调根或执行根".into());
        }
        let execution = &context.execution;
        let path = &context.maintenance;
        super::require_file(root, path, &bound.maintenance)?;
        let verified = maintenance::verify_evidence(execution, path, None)?;
        let inventory = &context.publication.value["published"]["backend"]["inventory"];
        verify_inventory(inventory, &bound.snapshot, &verified)?;
        let versions = maintenance::toolchain(execution, &maintenance::DefaultRunner)?;
        let jobs = bridge::build_jobs(execution)?;
        maintenance::require_build_jobs(&verified, jobs)?;
        if verified["toolchain"] != versions || bridge::build_jobs(execution)? != jobs {
            return Err("后继维护工具链或并发度发生变化".into());
        }
        super::require_file(root, path, &bound.maintenance)?;
        context.publication.assert_unchanged()?;
        Ok(verified)
    })
}

// execution::Window 只在原 publication 逐字段相同且四树已持有时复用。
// 使用该原件的完整库存，不能只比较缺少工作区指纹、文件及索引的快照。
fn verify_inventory(inventory: &Value, snapshot: &Value, receipt: &Value) -> Result<()> {
    let source = &inventory["source"];
    let mut current = source["snapshot"].clone();
    current
        .as_object_mut()
        .ok_or("维护发布库存缺少完整源码快照")?
        .remove("clean");
    if &current != snapshot
        || receipt["source"] != *source
        || receipt
            .get("source_inventory")
            .is_some_and(|actual| actual != inventory)
    {
        return Err("后继维护构建来源与同锁发布库存不同".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/fixture_control/environment/prepare_successor_held.rs"]
mod tests;
