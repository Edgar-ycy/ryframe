//! 分开登记原构建源码和测量期间实际观察的完整工作树。
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::inputs::Observation;
use crate::{
    devex::runtime_native::failure::{Failure, NativeResult},
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::clone::native::source::{self, Inventory},
};

pub(super) struct Sources {
    pub(super) product_backend: PathBuf,
    pub(super) snapshots: Value,
    pub(super) execution_sources: Value,
    backend: Pair,
    frontend: Pair,
    driver: Tree,
}

impl Sources {
    pub(super) fn read(request: &Value, input: &Observation) -> NativeResult<Self> {
        let runtime = &input.runtime.value;
        let backend_snapshot = built(runtime, request, "backend", "backend_source")?;
        let product_backend = product_path(runtime, "backend_product_source")?;
        let backend = Pair::read(
            &input.backend,
            "backend_source",
            &product_backend,
            "backend_product_source",
        )?;
        let product = backend.other();
        product.require_product(runtime, "backend_product_source")?;
        let frontend_snapshot = built(runtime, request, "frontend", "frontend_source")?;
        let frontend = Pair::read(
            &input.frontend,
            "frontend_source",
            &input.runner_frontend,
            "runner_frontend_source",
        )?;
        let runner_frontend = frontend.other();
        let driver = Tree::read(&input.driver, "driver_source")?;
        let driver_source = driver.execution_source("driver_source")?;
        let runner_source = runner_frontend.execution_source("runner_frontend_source")?;
        driver.require_fingerprint(&request["driver_fingerprint"], "driver_source")?;
        runner_frontend.require_fingerprint(
            &request["runner_frontend_fingerprint"],
            "runner_frontend_source",
        )?;
        let snapshots = json!({
            "backend_execution":backend_snapshot,"frontend":frontend_snapshot,
            "backend_product":source::binding_value(&product.inventory.source)["snapshot"],
            "driver":driver_source["snapshot"],"runner_frontend":runner_source["snapshot"],
        });
        Ok(Self {
            product_backend,
            snapshots,
            execution_sources: json!({"driver":driver_source,"runner_frontend":runner_source}),
            backend,
            frontend,
            driver,
        })
    }

    pub(super) fn assert_unchanged(
        &self,
        request: &Value,
        input: &Observation,
    ) -> NativeResult<()> {
        let runtime = &input.runtime.value;
        let product_path = product_path(runtime, "backend_product_source_stable")?;
        for (trees, path, role, field, category, second, second_category) in [
            (
                &self.backend,
                &input.backend,
                "backend",
                "backend_execution",
                "backend_source_stable",
                &product_path,
                "backend_product_source_stable",
            ),
            (
                &self.frontend,
                &input.frontend,
                "frontend",
                "frontend",
                "frontend_source_stable",
                &input.runner_frontend,
                "runner_frontend_source_stable",
            ),
        ] {
            trees.assert_unchanged(path, category, second, second_category)?;
            if built(runtime, request, role, category)? != self.snapshots[field] {
                return Err(Failure::new(category));
            }
        }
        self.driver
            .assert_unchanged(&input.driver, "driver_source_stable")?;
        self.driver
            .require_fingerprint(&request["driver_fingerprint"], "driver_source_stable")?;
        self.frontend.other().require_fingerprint(
            &request["runner_frontend_fingerprint"],
            "runner_frontend_source_stable",
        )?;
        self.backend
            .other()
            .require_product(runtime, "backend_product_source_stable")
    }
}

// 仅合并相邻、同一工具的完整清单采集。构建收据与各角色断言始终独立。
struct Pair {
    first: Tree,
    separate: Option<Tree>,
}

impl Pair {
    fn read(
        path: &Path,
        category: &'static str,
        other: &Path,
        other_category: &'static str,
    ) -> NativeResult<Self> {
        let first = Tree::read(path, category)?;
        let separate = if path.as_os_str() == other.as_os_str() {
            first.check_root(other, other_category)?;
            None
        } else {
            Some(Tree::read(other, other_category)?)
        };
        Ok(Self { first, separate })
    }

    fn other(&self) -> &Tree {
        self.separate.as_ref().unwrap_or(&self.first)
    }

    fn assert_unchanged(
        &self,
        path: &Path,
        category: &'static str,
        other: &Path,
        other_category: &'static str,
    ) -> NativeResult<()> {
        self.other().check_root(other, other_category)?;
        self.first.assert_unchanged(path, category)?;
        match &self.separate {
            Some(second) => second.assert_unchanged(other, other_category),
            None => self.first.check_root(other, other_category),
        }
    }
}

struct Tree {
    path: PathBuf,
    canonical: PathBuf,
    identity: same_file::Handle,
    inventory: Inventory,
}

fn root(path: &Path, category: &'static str) -> NativeResult<(PathBuf, same_file::Handle)> {
    validate_absolute_path(path, LocalTestPathKind::ExistingDirectory)
        .map_err(|_| Failure::new(category))?;
    let canonical = path.canonicalize().map_err(|_| Failure::new(category))?;
    let identity = same_file::Handle::from_path(path).map_err(|_| Failure::new(category))?;
    Ok((canonical, identity))
}

impl Tree {
    fn read(path: &Path, category: &'static str) -> NativeResult<Self> {
        let (canonical, identity) = root(path, category)?;
        let inventory = source::capture(path).map_err(|_| Failure::new(category))?;
        let tree = Self {
            path: path.to_owned(),
            canonical,
            identity,
            inventory,
        };
        tree.check_root(path, category)?;
        Ok(tree)
    }

    fn check_root(&self, path: &Path, category: &'static str) -> NativeResult<()> {
        let (canonical, identity) = root(path, category)?;
        if path.as_os_str() != self.path.as_os_str()
            || canonical != self.canonical
            || identity != self.identity
        {
            return Err(Failure::new(category));
        }
        Ok(())
    }

    fn assert_unchanged(&self, path: &Path, category: &'static str) -> NativeResult<()> {
        self.check_root(path, category)?;
        if source::capture(path).map_err(|_| Failure::new(category))? != self.inventory {
            return Err(Failure::new(category));
        }
        self.check_root(path, category)
    }

    fn require_fingerprint(&self, requested: &Value, category: &'static str) -> NativeResult<()> {
        if requested.as_str() != Some(self.inventory.source.worktree_fingerprint.as_str()) {
            return Err(Failure::new(category));
        }
        Ok(())
    }

    fn require_product(&self, runtime: &Value, category: &'static str) -> NativeResult<()> {
        let snapshot = &self.inventory.source.snapshot;
        if !snapshot.clean
            || runtime["source"]["backend_product_sha"].as_str() != Some(snapshot.head.as_str())
        {
            return Err(Failure::new(category));
        }
        Ok(())
    }

    fn execution_source(&self, category: &'static str) -> NativeResult<Value> {
        source::execution_source(&self.inventory).map_err(|_| Failure::new(category))
    }
}

fn product_path(runtime: &Value, category: &'static str) -> NativeResult<PathBuf> {
    let path = runtime["paths"]["backend_product_root"]
        .as_str()
        .map(Path::new)
        .ok_or_else(|| Failure::new(category))?;
    validate_absolute_path(path, LocalTestPathKind::ExistingDirectory)
        .map_err(|_| Failure::new(category))
}

fn built(
    runtime: &Value,
    request: &Value,
    role: &str,
    category: &'static str,
) -> NativeResult<Value> {
    // 构建快照来自登记收据；实际源码、产物和工具链由在线核验器交叉检查。
    let inventory = source::validate_inventory(&runtime[role]["sources"]["full"])
        .map_err(|_| Failure::new(category))?;
    if request["source_fingerprints"][role].as_str()
        != Some(inventory.source.worktree_fingerprint.as_str())
    {
        return Err(Failure::new(category));
    }
    Ok(source::binding_value(&inventory.source)["snapshot"].clone())
}

#[cfg(test)]
#[path = "../../../../tests/unit/devex/provenance_sources.rs"]
mod tests;
