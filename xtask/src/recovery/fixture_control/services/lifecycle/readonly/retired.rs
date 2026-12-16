//! 仅供原 r4 关闭证明使用。ARM 的无锁读取和持锁段分别进入，绝不跨锁借用。
use super::{Path, Result, Value, common};
use crate::recovery::clone::native::target_verify::guard::Inputs;
use std::{cell::RefCell, path::PathBuf};

struct Proof {
    path: PathBuf,
    binding: Value,
    members: Value,
    held: Inputs,
}

enum State {
    Empty,
    Verified(Box<Proof>),
    Failed,
}

thread_local! {
    static ACTIVE: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        ACTIVE.with(|cell| {
            cell.borrow_mut().take();
        });
    }
}

pub(super) fn within<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    ACTIVE.with(|cell| -> Result<()> {
        let mut slot = cell.try_borrow_mut()?;
        if slot.is_some() {
            return Err("原 RustFS 关闭证明不能嵌套借用".into());
        }
        *slot = Some(State::Empty);
        Ok(())
    })?;
    let _reset = Reset;
    let result = operation();
    let end = ACTIVE.with(|cell| -> Result<()> {
        match cell.try_borrow()?.as_ref() {
            Some(State::Verified(proof)) => proof.held.check(),
            Some(State::Empty) => Ok(()),
            _ => Err("原 RustFS 关闭证明未完成或已失效".into()),
        }
    });
    match (result, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(err), Ok(())) | (Ok(_), Err(err)) => Err(err),
        (Err(err), Err(end)) => Err(format!("{err}；历史成员终检也失败：{end}").into()),
    }
}

// 调用方仍须从原终态、失败、树及固定摘要重新核对原件。仅免重复打开已证明退出的旧身份。
pub(super) fn verify(
    path: &Path,
    binding: &Value,
    members: &Value,
    observe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    ACTIVE.with(|cell| {
        let mut slot = cell.try_borrow_mut()?;
        let Some(state) = slot.as_mut() else {
            drop(slot);
            return observe();
        };
        let previous = std::mem::replace(state, State::Failed);
        let proof = match previous {
            State::Empty => {
                let held = Inputs::hold_file(path)?;
                if common::binding(path)? != *binding {
                    return Err("原 RustFS 关闭证明在持有前变化".into());
                }
                observe()?;
                Box::new(Proof {
                    path: path.to_owned(),
                    binding: binding.clone(),
                    members: members.clone(),
                    held,
                })
            }
            State::Verified(proof) => {
                if proof.path.as_os_str() != path.as_os_str()
                    || proof.binding != *binding
                    || proof.members != *members
                {
                    return Err("原 RustFS 退出成员、路径或收据发生变化".into());
                }
                proof
            }
            State::Failed => return Err("原 RustFS 退出核验已失败".into()),
        };
        proof.held.check()?;
        *state = State::Verified(proof);
        Ok(())
    })
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/fixture_control/services/lifecycle/readonly/retired.rs"]
mod tests;
