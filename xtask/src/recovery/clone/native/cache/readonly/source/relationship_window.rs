//! 仅在同一后继 ARM 观察段或独立计划读取窗口内持有导出原件。
//! 每次仍重建发布账本、STOP、配置、库存关系并检查受保护树。
use crate::recovery::clone::native::export::candidate_direct::{Published, read_published};
use crate::{
    Result,
    recovery::{
        clone::native::export::{
            candidate_direct::read_published_with_payloads, frozen::HeldPayloads,
        },
        timing::{Phase, measure},
    },
};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

const RESULT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";

struct Proof {
    root: PathBuf,
    full: Published,
    held: HeldPayloads,
}

impl Proof {
    fn open(root: &Path, result: &Value, identity: Option<&Value>) -> Result<Self> {
        let full = measure(Phase::ArmFull, || read_published(root, result))?;
        require_binding(root, &full.identity, root, result, identity)?;
        // 直读入口只有结果描述符。保护对象始终来自实际完整发布，不能由调用者补造。
        let held = measure(Phase::ArmBind, || {
            HeldPayloads::for_restore(root, &full.identity["export"], true)
        })?;
        Ok(Self {
            root: root.to_owned(),
            full,
            held,
        })
    }

    fn read(&self, root: &Path, result: &Value, identity: Option<&Value>) -> Result<Published> {
        require_binding(&self.root, &self.full.identity, root, result, identity)?;
        let current = measure(Phase::ArmHeld, || {
            read_published_with_payloads(root, result, Some(&self.held))
        })?;
        compare(&self.full, current)
    }

    fn finish(&self) -> Result<()> {
        measure(Phase::ArmTerminal, || {
            let full = read_published(&self.root, &self.full.identity["result"])
                .and_then(|value| compare(&self.full, value))
                .map(drop);
            combine(full, self.held.check_end())
        })
    }
}

fn require_binding(
    root: &Path,
    original: &Value,
    backend: &Path,
    result: &Value,
    identity: Option<&Value>,
) -> Result<()> {
    if root.as_os_str() != backend.as_os_str()
        || result["sha256"] != RESULT
        || original["result"] != *result
        || identity.is_some_and(|declared| declared != original)
    {
        return Err("后继 ARM 导出保护期间来源或绑定变化".into());
    }
    Ok(())
}

fn compare(full: &Published, current: Published) -> Result<Published> {
    if *full != current {
        return Err("后继 ARM 发布投影与首次完整核验不同".into());
    }
    Ok(current)
}

#[derive(Default)]
struct Window {
    proof: Option<Box<Proof>>,
    failed: bool,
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

impl Window {
    fn protects(&self, result: &Value) -> bool {
        self.proof.is_some() || result["sha256"] == RESULT
    }
}

pub(super) fn read(root: &Path, identity: &Value) -> Result<Published> {
    selected(root, &identity["result"], Some(identity))
}

/// 不跨直接读取和后继关系重建持有 TLS 可变借用。直接入口从原账本定位到
/// 最终来源核对任一环节失败，同一窗口都不再允许继续或签收成功。
pub(in crate::recovery) fn with_arm_direct<T>(
    root: &Path,
    result: &Value,
    operation: impl FnOnce(&dyn Fn() -> Result<Published>) -> Result<T>,
) -> Result<T> {
    let observed = operation(&|| selected(root, result, None));
    if observed.is_err() {
        ACTIVE.with(|slot| -> Result<()> {
            if let Some(state) = slot.try_borrow_mut()?.as_mut()
                && state.protects(result)
            {
                state.failed = true;
            }
            Ok(())
        })?;
    }
    observed
}

fn selected(root: &Path, result: &Value, identity: Option<&Value>) -> Result<Published> {
    ACTIVE.with(|slot| {
        let mut active = slot.try_borrow_mut()?;
        let Some(state) = active.as_mut() else {
            drop(active);
            return read_published(root, result);
        };
        if state.failed {
            return Err("后继 ARM 已失去导出保护".into());
        }
        if !state.protects(result) {
            drop(active);
            return read_published(root, result);
        }
        state.failed = true;
        let proof = match &mut state.proof {
            Some(proof) => proof,
            None => state
                .proof
                .insert(Box::new(Proof::open(root, result, identity)?)),
        };
        let current = proof.read(root, result, identity)?;
        state.failed = false;
        Ok(current)
    })
}

fn combine<T>(result: Result<T>, end: Result<()>) -> Result<T> {
    match (result, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(end)) => Err(format!("{error}；导出原件终检也失败：{end}").into()),
    }
}

pub(super) fn within<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    ACTIVE.with(|cell| -> Result<()> {
        let mut slot = cell.try_borrow_mut()?;
        if slot.is_some() {
            return Err("后继 ARM 导出保护窗口禁止嵌套".into());
        }
        *slot = Some(Window::default());
        Ok(())
    })?;
    let _reset = Reset;
    let result = operation();
    let state = ACTIVE.take().ok_or("后继 ARM 导出保护窗口失效")?;
    let terminal = state.proof.as_deref().map_or(Ok(()), Proof::finish);
    let result = if state.failed && result.is_ok() {
        Err("后继 ARM 导出核验未完成".into())
    } else {
        result
    };
    combine(result, terminal)
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/relationship_window.rs"]
mod tests;
