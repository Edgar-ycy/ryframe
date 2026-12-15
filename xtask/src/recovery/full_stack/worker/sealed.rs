//! 仅在同一恢复控制锁内记住原 STOP 已经证实的历史退出事实。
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

thread_local! {
    static SEALED: RefCell<Option<BTreeMap<PathBuf, Stopped>>> = const { RefCell::new(None) };
}

pub(in crate::recovery) fn with_history<T>(action: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SEALED.take();
        }
    }
    if SEALED.with_borrow(Option::is_some) {
        return Err("历史退出证明窗口不可嵌套".into());
    }
    SEALED.set(Some(BTreeMap::new()));
    let _reset = Reset;
    let result = action();
    let originals = SEALED.take().ok_or("历史退出证明窗口缺失")?;
    let after = originals
        .values()
        .try_for_each(|entry| entry.original.check());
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
        if let Some(entry) = history.get(file) {
            if entry.binding != *binding || entry.tree != *tree || entry.proof != *proof {
                return Err("已封口的历史进程树、成员身份或 STOP 绑定发生变化".into());
            }
            return entry.original.check_identities();
        }
        let original = Inputs::hold_file(file)?;
        if common::binding(file)? != *binding || super::operation::read(file)? != *proof {
            return Err("持有的退出证明与原收据不同".into());
        }
        observe()?;
        original.check()?;
        history.insert(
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
