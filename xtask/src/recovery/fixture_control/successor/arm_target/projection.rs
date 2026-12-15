//! 维护构建只在已持有的同一发布树、协调树及独立恢复锁内复用。
use super::{Result, Value, held::HeldMaintenance};
use crate::recovery::{
    clone::native::source,
    fixture_control::source_pair::execution::{HeldSourceRoot, held_backend_snapshot},
};
use std::path::{Path, PathBuf};

pub(in crate::recovery) struct Projection {
    root: PathBuf,
    inventory: source::Inventory,
    coordinator: HeldSourceRoot,
    build: HeldMaintenance,
}

impl Projection {
    pub(in crate::recovery) fn open(
        backend: &Path,
        target: &Value,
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
        };
        value.verify_root()?;
        Ok(value)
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
        let checked = self.build.check_end();
        match (checked, self.verify_root()) {
            (Err(a), Err(b)) => {
                Err(format!("恢复维护构建终检失败：{a}；协调源码终检失败：{b}").into())
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
    }
}
