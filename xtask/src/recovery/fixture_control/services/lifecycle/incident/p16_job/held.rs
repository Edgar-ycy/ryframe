//! 仅在第五代测量的既有三锁窗口借用原事故的历史快照。实时观察不走此入口。
use super::{
    Origins, Path, PathBuf, RECEIPTS, Result, Snapshot, VARIANT, Value, actor_binding, check,
    common, fs, historical, history_reads, json,
};
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Bound {
    failed: AtomicBool,
    backend: PathBuf,
    rustfs: PathBuf,
    redis: PathBuf,
    modified: [std::time::SystemTime; 2],
    snapshot: Snapshot,
    fence: history_reads::Fence,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Bound>>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        CURRENT.with(|current| {
            current.replace(None);
        });
    }
}

pub(in crate::recovery) struct IncidentWindow(Arc<Bound>);

impl IncidentWindow {
    pub(in crate::recovery) fn open(
        backend: &Path,
        run: &Path,
        observation: &Value,
    ) -> Result<Self> {
        check(
            CURRENT.with(|slot| slot.borrow().is_none()),
            "测量首代历史禁止从已有窗口重新捕获",
        )?;
        let paths = Origins::new(backend, run, &run.join("rustfs"), &run.join("redis"))?;
        let evidence = &observation["evidence"];
        check(
            evidence["variant"] == VARIANT && evidence["receipts_sha256"] == RECEIPTS,
            "测量首代事故与固定原件范围不同",
        )?;
        let modified = role_times(&paths.rustfs, &paths.redis)?;
        let (snapshot, fence) = history_reads::Fence::capture(|| {
            let snapshot = historical(&paths, &evidence["host_boot"])?;
            check(
                super::super::termination(snapshot.evidence.clone()) == *observation,
                "测量首代事故与原签收不一致",
            )?;
            for directory in data_directories(backend, &snapshot)? {
                check(
                    history_reads::directory(&directory)?,
                    "测量首代数据目录保护未生效",
                )?;
            }
            Ok(snapshot)
        })?;
        let held = Self(Arc::new(Bound {
            failed: AtomicBool::new(false),
            backend: backend.to_owned(),
            rustfs: paths.rustfs,
            redis: paths.redis,
            modified,
            snapshot,
            fence,
        }));
        held.check()?;
        Ok(held)
    }

    pub(in crate::recovery) fn observe(&self, live: impl FnOnce() -> Result<()>) -> Result<()> {
        check(
            !self.0.failed.load(Ordering::Acquire),
            "测量首代事故保护已失效",
        )?;
        if let Err(error) = self.0.checkpoint() {
            self.0.failed.store(true, Ordering::Release);
            return Err(error);
        }
        CURRENT.with(|cell| -> Result<()> {
            let mut slot = cell.try_borrow_mut()?;
            check(slot.is_none(), "测量首代历史窗口不允许嵌套")?;
            *slot = Some(self.0.clone());
            Ok(())
        })?;
        let reset = Reset;
        let result = live();
        drop(reset);
        let end = self.0.checkpoint();
        if result.is_err() || end.is_err() {
            self.0.failed.store(true, Ordering::Release);
        }
        match (result, end) {
            (Err(error), Err(after)) => {
                Err(format!("{error}；测量首代历史终检也失败：{after}").into())
            }
            (primary, secondary) => primary.and(secondary),
        }
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.0.fence.check()?;
        self.0.identities()?;
        check(!self.0.failed.load(Ordering::Acquire), "测量首代历史已失效")
    }
}

fn data_directories(backend: &Path, snapshot: &Snapshot) -> Result<[PathBuf; 2]> {
    Ok([
        common::directory_identity(backend, &snapshot.requests["rustfs"]["data_directory"])?,
        common::directory_identity(backend, &snapshot.requests["redis"]["directory"])?,
    ])
}

// 两个首代收据目录已经封口。只对这两个目录补查成员增删留下的修改时间，
// 数据目录仍允许受管服务正常写入。
fn role_times(rustfs: &Path, redis: &Path) -> Result<[std::time::SystemTime; 2]> {
    Ok([
        fs::symlink_metadata(rustfs)?.modified()?,
        fs::symlink_metadata(redis)?.modified()?,
    ])
}

impl Bound {
    fn checkpoint(&self) -> Result<()> {
        self.fence.checkpoint()?;
        self.check_roles()?;
        check(
            !self.failed.load(Ordering::Acquire),
            "测量首代事故保护在观察期间失效",
        )
    }

    fn check_roles(&self) -> Result<()> {
        check(
            role_times(&self.rustfs, &self.redis)? == self.modified,
            "测量首代事故目录修改时间变化",
        )
    }

    fn identities(&self) -> Result<()> {
        self.check_roles()?;
        let role = |path: &Path| common::device_inode_for(path, &fs::symlink_metadata(path)?);
        let evidence = &self.snapshot.evidence;
        check(
            json!([role(&self.rustfs)?, role(&self.redis)?]) == evidence["directory_identities"],
            "测量首代事故目录身份变化",
        )?;
        data_directories(&self.backend, &self.snapshot)?;
        actor_binding::verify_snapshot(&evidence["monitor_contract"]["actor"])
    }
}

pub(super) fn lookup(paths: &Origins<'_>, boot: &Value) -> Result<Option<Snapshot>> {
    CURRENT.with(|slot| {
        let current = slot.try_borrow()?;
        let Some(bound) = current.as_ref() else {
            return Ok(None);
        };
        check(
            !bound.failed.load(Ordering::Acquire)
                && !history_reads::is_active()
                && !crate::recovery::runtime::dataset_authority::reads::is_active()
                && paths.backend.as_os_str() == bound.backend.as_os_str()
                && paths.rustfs.as_os_str() == bound.rustfs.as_os_str()
                && paths.redis.as_os_str() == bound.redis.as_os_str()
                && *boot == bound.snapshot.evidence["host_boot"],
            "测量首代历史读取窗口、目录或启动证明变化",
        )?;
        bound.identities()?;
        Ok(Some(bound.snapshot.clone()))
    })
}
#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/fixture_control/services/lifecycle/incident/p16_job/held.rs"]
mod tests;
