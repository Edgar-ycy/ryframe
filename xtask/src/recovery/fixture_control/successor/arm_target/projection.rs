//! 维护构建只在已持有的同一发布树、协调树及独立恢复锁内复用。
pub(in crate::recovery) use super::held::claim_kind;
use super::{Result, Value, held::HeldMaintenance};
use crate::recovery::clone::native::target_verify::evidence_protocol::inventory_history::FreshWindow;
use crate::recovery::inputs::target::TargetRequest;
use crate::recovery::{
    clone::native::{source, target_verify::published::held_tree::HeldTree},
    fixture_control::source_pair::execution::{HeldSourceRoot, held_backend_snapshot},
};
use std::path::{Path, PathBuf};

pub(in crate::recovery) struct Projection {
    root: PathBuf,
    inventory: source::Inventory,
    coordinator: HeldSourceRoot,
    build: HeldMaintenance,
    target_tree: std::cell::OnceCell<HeldTree>,
    fresh: Option<FreshWindow>,
}

impl Projection {
    pub(in crate::recovery) fn open(
        backend: &Path,
        target: &TargetRequest,
        bridges: &[Value],
    ) -> Result<Self> {
        let inventory = source::capture(backend)?;
        if !inventory.source.snapshot.clean {
            return Err("独立恢复协调源码必须保持干净".into());
        }
        let coordinator = HeldSourceRoot::open_backend(backend, &inventory)?;
        let build = HeldMaintenance::open(backend, target, bridges)?;
        let value = Self {
            root: backend.to_owned(),
            inventory,
            coordinator,
            build,
            target_tree: std::cell::OnceCell::new(),
            fresh: None,
        };
        value.verify_root()?;
        Ok(value)
    }

    pub(in crate::recovery) fn hold_prepare(
        mut self,
        initialized: &Value,
        request: &Value,
        storage: &crate::recovery::clone::native::cache::handoff::locks::Storage,
    ) -> Result<Self> {
        use crate::recovery::clone::native::resources::common;
        storage.check()?;
        self.build.check_storage(request, &storage.directory)?;
        let original = common::bound_file(&self.root, initialized, "原独立目标初始化")?;
        if original.file_name().and_then(|name| name.to_str()) != Some("initialized.json") {
            return Err("独立恢复必须持有固定初始化文件的父目录".into());
        }
        let target = original.parent().ok_or("独立恢复缺少初始化目录")?;
        let tree = HeldTree::open_with_prepare(&self.root, target, request, &storage.directory)?;
        self.fresh = Some(FreshWindow::open(&storage.directory)?);
        storage.check()?;
        self.target_tree
            .set(tree)
            .map_err(|_| "独立恢复初始化树重复登记")?;
        Ok(self)
    }

    pub(in crate::recovery) fn fresh_inventory(&self, backend: &Path) -> Result<&FreshWindow> {
        if backend.as_os_str() != self.root.as_os_str() || self.target_tree.get().is_none() {
            return Err("库存复用要求同一协调根和已持有的初始化树".into());
        }
        self.fresh
            .as_ref()
            .ok_or_else(|| "独立恢复缺少原目标运行锁保护".into())
    }

    /// 续传只借用本次 hold_prepare 已绑定的原树，不能走下方普通 ARM 的懒加载。
    pub(in crate::recovery) fn measurement_tree(
        &self,
        backend: &Path,
        target: &Path,
        storage: &Path,
    ) -> Result<Option<&HeldTree>> {
        self.fresh_inventory(backend)?.check_end()?;
        let tree = self.target_tree.get().ok_or("续传缺少原目标初始化保护")?;
        Ok(tree.measurement_prepare(target, storage)?.then_some(tree))
    }

    pub(super) fn tree(&self, backend: &Path, target: &Path) -> Result<&HeldTree> {
        if backend.as_os_str() != self.root.as_os_str() {
            return Err("初始化树与持有的协调根不一致".into());
        }
        if self.target_tree.get().is_none() {
            self.target_tree
                .set(HeldTree::open(backend, target)?)
                .map_err(|_| "独立恢复初始化树重复登记")?;
        }
        self.target_tree
            .get()
            .ok_or_else(|| "独立恢复初始化树缺失".into())
    }

    fn verify_root(&self) -> Result<()> {
        self.coordinator.checkpoint()?;
        if source::capture(&self.root)? != self.inventory {
            return Err("恢复维护构建保护期间协调源码变化".into());
        }
        self.coordinator.checkpoint()
    }

    pub(super) fn checkpoint(
        &self,
        backend: &Path,
        target: &Value,
        bridges: &[Value],
    ) -> Result<()> {
        let execution = Path::new(
            target["execution_backend"]["path"]
                .as_str()
                .ok_or("恢复维护构建缺少执行根")?,
        );
        if backend.as_os_str() != self.root.as_os_str()
            || held_backend_snapshot(execution).is_none()
        {
            return Err("维护构建复用必须位于原协调树及同一发布树保护期间".into());
        }
        self.coordinator.checkpoint()?;
        self.build.checkpoint(backend, target, bridges)?;
        self.coordinator.checkpoint()
    }

    pub(in crate::recovery) fn check_end(&self) -> Result<()> {
        let tree = self
            .target_tree
            .get()
            .map_or(Ok(()), |tree| tree.check_end(&self.root));
        let inventory = self.fresh.as_ref().map_or(Ok(()), FreshWindow::check_end);
        let tree = match (tree, inventory) {
            (Err(a), Err(b)) => Err(format!("初始化树终检失败：{a}；显式库存终检失败：{b}").into()),
            (result, Ok(())) | (Ok(()), result) => result,
        };
        let checked = match (self.build.check_end(), tree) {
            (Err(a), Err(b)) => Err(format!("维护构建终检失败：{a}；初始化树终检失败：{b}").into()),
            (result, Ok(())) | (Ok(()), result) => result,
        };
        match (checked, self.verify_root()) {
            (Err(a), Err(b)) => {
                Err(format!("恢复维护构建终检失败：{a}；协调源码终检失败：{b}").into())
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
    }
}
