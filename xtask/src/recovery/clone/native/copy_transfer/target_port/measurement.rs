//! 仅在第 5 代测量续传的原工作锁、运行控制锁与两侧存储锁内借用初始化树。
use super::{
    History, PortWindow, ReferenceTarget, Result, Storage, TargetBinding, reference_fence,
};
use crate::recovery::{
    clone::native::target_verify::published,
    fixture_control::successor::arm_target::projection::Projection,
    inputs::{document::binding, measurement::resumed::fifth::approved::Approved},
};

impl ReferenceTarget<'_> {
    pub(in crate::recovery) fn with_fifth_history<T>(
        &self,
        storage: &Storage,
        projection: &Projection,
        approved: &Approved,
        live: &dyn Fn() -> Result<()>,
        execute: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T>,
    ) -> Result<T> {
        let target = &self.target;
        let TargetBinding::Independent(bound, None) = &target.binding else {
            return Err("续传初始化保护仅支持原独立测量目标".into());
        };
        let fifth = approved.fifth();
        if !std::ptr::eq(storage, self.storage)
            || target.request["target"]["scope_id"] != "fixture-candidate-v1p16r4"
            || bound.registration != binding(fifth.registration)
            || bound.state != binding(fifth.state)
            || bound.generation["generation"] != binding(fifth.restart)
            || fifth.generation.value["attempt"] != 5
        {
            return Err("续传初始化保护要求同一存储锁、目标登记和第五代服务".into());
        }
        let backend = &target.evidence_root;
        let lock = || {
            approved.checkpoint()?;
            self.check_storage()
        };
        let tree = reference_fence(lock, || {
            projection.measurement_tree(backend, &target.target_directory, &storage.directory)
        })?;
        // 仅在入口未提供 prepare 保护时保留原完整路径。选定后不再切换。
        let Some(tree) = tree else {
            return execute(&|| self.check());
        };
        // 先独立重读完整历史，再从已持有原件观察。同一现场观察函数重查代次、
        // 配置、停止状态及在线服务。调用方的运行登记读取窗口此时已经关闭。
        let full = || {
            reference_fence(live, || {
                reference_fence(lock, || {
                    target.check_observed(None, PortWindow::Closed, || {
                        History::read(backend, &target.binding, None)
                    })
                })
            })
        };
        let held = || {
            reference_fence(lock, || {
                target.check_observed(None, PortWindow::Closed, || {
                    History::read_with(backend, &target.binding, |file| {
                        published::observe_arm_history(
                            backend,
                            file,
                            Some(tree),
                            |initialized, request| Ok((initialized, request)),
                        )
                    })
                })
            })
        };
        compared(full, held, execute)
    }
}

// 首轮比较在续传登记与第一个对象意图之前。失败仍用原规则终检，不能采信局部成功。
pub(super) fn compared<T, H: PartialEq>(
    full: impl Fn() -> Result<H>,
    held: impl Fn() -> Result<H>,
    execute: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T>,
) -> Result<T> {
    let (result, end) = match full() {
        Ok(initial) => {
            let compare = |observed| -> Result<()> {
                if initial != observed {
                    return Err("续传目标初始化、请求或登记与完整首验不同".into());
                }
                Ok(())
            };
            let check = || compare(held()?);
            let result = check().and_then(|()| execute(&check));
            (result, full().and_then(compare))
        }
        Err(error) => (Err(error), full().map(drop)),
    };
    match (result, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(format!("续传目标初始化完整终检失败：{error}").into()),
        (Err(error), Err(end)) => {
            Err(format!("{error}；续传目标初始化完整终检也失败：{end}").into())
        }
    }
}
