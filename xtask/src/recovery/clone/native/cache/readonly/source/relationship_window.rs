//! 仅在同一后继 ARM 观察段或独立计划读取窗口内持有导出原件。
//! 每次仍重建发布账本、STOP、配置、库存关系并检查受保护树。
use crate::recovery::clone::native::export::candidate_direct::{
    Published, close_arm_publication, open_arm_publication, read_published,
};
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

// 一次同步 ARM 观察只需要一份刚通过 STOP、账本、库存及受保护原件核验的发布。
// 窗口不跨越读取、写入、锁切换或下一次检查。仅下游四处关系重建借用结果，
// 直接入口每次都重新进入 read_published_with_payloads。
struct Observation {
    root: PathBuf,
    result: Value,
    published: Option<Published>,
    failed: bool,
    used: bool,
}

thread_local! {
    static OBSERVATION: RefCell<Option<Observation>> = const { RefCell::new(None) };
}

struct ReleaseObservation;

impl Drop for ReleaseObservation {
    fn drop(&mut self) {
        OBSERVATION.take();
    }
}

pub(in crate::recovery) fn with_held_relations<T>(
    backend: &Path,
    result: &Value,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if result["sha256"] != RESULT {
        return operation();
    }
    OBSERVATION.with(|cell| -> Result<()> {
        let mut slot = cell.try_borrow_mut()?;
        if let Some(active) = slot.as_mut() {
            active.failed = true;
            return Err("同次 ARM 关系重建禁止嵌套".into());
        }
        if ACTIVE.with_borrow(Option::is_some) {
            return Err("同次 ARM 关系不能借用其他命令窗口".into());
        }
        *slot = Some(Observation {
            root: backend.to_owned(),
            result: result.clone(),
            published: None,
            failed: false,
            used: false,
        });
        Ok(())
    })?;
    let _release = ReleaseObservation;
    let value = operation()?;
    let check = OBSERVATION.take().ok_or("同次 ARM 关系窗口失效")?;
    if check.failed || !check.used {
        return Err("同次 ARM 关系未使用已核验的直接发布".into());
    }
    Ok(value)
}

fn observe<T>(action: impl FnOnce(&mut Observation) -> Result<T>) -> Result<Option<T>> {
    OBSERVATION.with(|cell| {
        let mut slot = cell.try_borrow_mut()?;
        let Some(active) = slot.as_mut() else {
            return Ok(None);
        };
        if active.failed {
            return Err("同次 ARM 关系已失效".into());
        }
        active.failed = true;
        let value = action(active)?;
        active.failed = false;
        Ok(Some(value))
    })
}

pub(in crate::recovery) fn read_held_direct(
    backend: &Path,
    result: &Value,
    held: &HeldPayloads,
) -> Result<Published> {
    let published = read_published_with_payloads(backend, result, Some(held))?;
    remember(backend, &published)?;
    Ok(published)
}

fn remember(backend: &Path, published: &Published) -> Result<()> {
    observe(|active| {
        require_binding(
            &active.root,
            &published.identity,
            backend,
            &active.result,
            None,
        )?;
        if active.published.replace(published.clone()).is_some() {
            return Err("同次 ARM 直接发布不能重绑".into());
        }
        Ok(())
    })?;
    Ok(())
}

fn observed(root: &Path, identity: &Value) -> Result<Option<Published>> {
    observe(|active| {
        let current = active
            .published
            .as_ref()
            .ok_or("ARM 关系缺少本次直接发布")?;
        require_binding(
            &active.root,
            &current.identity,
            root,
            &active.result,
            Some(identity),
        )?;
        active.used = true;
        Ok(current.clone())
    })
}

const RESULT: &str = "947991ec58e2ba2ceb7c769ce733fea020aff355aefef62fa6ffb460fd9f3e9e";

struct Proof {
    root: PathBuf,
    full: Published,
    held: HeldPayloads,
}

impl Proof {
    fn open(root: &Path, result: &Value, identity: Option<&Value>) -> Result<Self> {
        let (full, held) = measure(Phase::ArmFull, || open_arm_publication(root, result))?;
        if let Err(error) = require_binding(root, &full.identity, root, result, identity) {
            return combine(Err(error), held.check_end());
        }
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
            close_arm_publication(&self.root, &self.full, &self.held)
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
    // 每次 within 独有。与 Window::direct 的存续区间相交才可复用。
    digest_owner: std::rc::Rc<()>,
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
    if let Some(published) = observed(root, identity)? {
        return Ok(published);
    }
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
        if result["sha256"] != RESULT {
            return Err("后继 ARM 导出保护期间来源或绑定变化".into());
        }
        let current = crate::recovery::runtime::dataset_authority::reads::with_arm_digests(
            &state.digest_owner,
            || {
                let proof = match &mut state.proof {
                    Some(proof) => proof,
                    None => state
                        .proof
                        .insert(Box::new(Proof::open(root, result, identity)?)),
                };
                proof.read(root, result, identity)
            },
        )?;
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
    within_checked(operation, |proof| proof.map_or(Ok(()), Proof::finish))
}

fn within_checked<T>(
    operation: impl FnOnce() -> Result<T>,
    terminal: impl FnOnce(Option<&Proof>) -> Result<()>,
) -> Result<T> {
    if OBSERVATION.with_borrow(Option::is_some) {
        return Err("ARM 命令窗口不能嵌套在直接关系观察内".into());
    }
    ACTIVE.with(|cell| -> Result<()> {
        let mut slot = cell.try_borrow_mut()?;
        if slot.is_some() {
            return Err("后继 ARM 导出保护窗口禁止嵌套".into());
        }
        *slot = Some(Window::default());
        Ok(())
    })?;
    let _reset = Reset;
    // 导出终检也会重建 STOP。先停用导出复用，直到终检结束才复核并释放历史退出原件。
    crate::recovery::full_stack::worker::sealed::with_arm_history(|| {
        let result = operation();
        let state = ACTIVE.take().ok_or("后继 ARM 导出保护窗口失效")?;
        let after = terminal(state.proof.as_deref());
        let result = if state.failed && result.is_ok() {
            Err("后继 ARM 导出核验未完成".into())
        } else {
            result
        };
        combine(result, after)
    })
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/relationship_window.rs"]
mod tests;
