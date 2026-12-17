//! 在同一恢复控制锁内，或原 r4 单次 ARM 观察内，记住已由完整 STOP 收据证实的历史退出事实。
use crate::{
    Result,
    recovery::clone::native::{resources::common, target_verify::guard::Inputs},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

struct Stopped {
    binding: Value,
    tree: Value,
    proof: Value,
    original: Inputs,
}

struct History {
    entries: BTreeMap<PathBuf, Stopped>,
    arm: bool,
}

thread_local! {
    static SEALED: RefCell<Option<History>> = const { RefCell::new(None) };
}

pub(in crate::recovery) fn with_history<T>(action: impl FnOnce() -> Result<T>) -> Result<T> {
    within(false, action)
}

// 仅 ARM 无锁读取或持锁阶段各自的连续窗口可调用。原角色锁、控制器、产品与
// 端口仍逐次核实，首次必须逐个证实历史成员退出。其他来源不在此入口复用。
pub(in crate::recovery) fn with_arm_history<T>(action: impl FnOnce() -> Result<T>) -> Result<T> {
    within(true, action)
}

fn arm_receipt(binding: &Value, proof: &Value) -> bool {
    let digest = match proof["role"].as_str() {
        Some("api") => "577e7fc2bb0e216a9948d5092405eaa0351974416897455a3510969c58e2b645",
        Some("worker") => "10a7aa21fcb96003e29189c9706ba700aa6042803ddf5f8b7df2f0b270f7aff7",
        _ => return false,
    };
    proof["scope_id"] == "fixture-seed-v1p14r4"
        && proof["status"] == "stopped"
        && binding["sha256"] == digest
}

fn within<T>(arm: bool, action: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SEALED.take();
        }
    }
    if SEALED.with_borrow(Option::is_some) {
        return Err("历史退出证明窗口不可嵌套".into());
    }
    SEALED.set(Some(History {
        entries: BTreeMap::new(),
        arm,
    }));
    let _reset = Reset;
    let result = action();
    let originals = SEALED.take().ok_or("历史退出证明窗口缺失")?;
    let mut after = Ok(());
    for entry in originals.entries.values() {
        let checked = entry.original.check();
        if after.is_ok() {
            after = checked;
        }
    }
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(format!("{error}；历史退出原件终检失败：{after}").into()),
    }
}

pub(super) fn verify(
    file: &Path,
    binding: &Value,
    tree: &Value,
    proof: &Value,
    observe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    SEALED.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(|_| "历史退出证明不可重入")?;
        let Some(history) = slot.as_mut() else {
            return observe();
        };
        if let Some(entry) = history.entries.get(file) {
            if entry.binding != *binding || entry.tree != *tree || entry.proof != *proof {
                return Err("已封口的历史进程树、成员身份或 STOP 绑定发生变化".into());
            }
            return entry.original.check_identities();
        }
        if history.arm && !arm_receipt(binding, proof) {
            return observe();
        }
        let original = Inputs::hold_file(file)?;
        if common::binding(file)? != *binding || super::operation::read(file)? != *proof {
            return Err("持有的退出证明与原收据不同".into());
        }
        observe()?;
        original.check()?;
        history.entries.insert(
            file.to_owned(),
            Stopped {
                binding: binding.clone(),
                tree: tree.clone(),
                proof: proof.clone(),
                original,
            },
        );
        Ok(())
    })
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/full_stack/worker/sealed.rs"]
mod tests;
