//! 原控制器同步重读 ARM 时只允许借用本次已独立核准的第五代证明。
use super::{Path, Result, Value, document, json};
use document::{Document, binding};
use std::{cell::RefCell, rc::Rc};
pub(in crate::recovery) mod fifth;
use fifth::approved::Approved;

thread_local! {
    static CURRENT: RefCell<Option<Rc<Approved>>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        CURRENT.with(|slot| slot.borrow_mut().take());
    }
}

pub(in crate::recovery) fn with_approval<T>(
    backend: &Path,
    approval: &Document,
    review: &Document,
    report: &Document,
    operation: impl FnOnce(Option<&Approved>) -> Result<T>,
) -> Result<T> {
    if CURRENT.with(|slot| slot.borrow().is_some()) {
        return Err("禁止嵌套领用续传批准".into());
    }
    if review.value["format_version"] == 1 {
        return operation(None);
    }
    let held = Rc::new(Approved::open(backend, approval, review, report)?);
    CURRENT.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&held)));
    let reset = Reset;
    let result = operation(Some(&held));
    drop(reset);
    match (result, held.finish()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(e), Ok(())) | (Ok(_), Err(e)) => Err(e),
        (Err(e), Err(end)) => Err(format!("{e}；第五代原件终检失败：{end}").into()),
    }
}

pub(in crate::recovery) fn check_arm(intent: &Document, expected: &Value) -> Result<()> {
    CURRENT.with(|slot| {
        let slot = slot.try_borrow()?;
        if let Some(held) = slot.as_ref() {
            held.checkpoint()?;
            held.fifth().check_arm(intent, expected)
        } else if intent.value == *expected {
            Ok(())
        } else {
            Err("独立 B1 ARM 意图与当前源历史、目标初始化或存储账本不同".into())
        }
    })
}
