//! 中断复制只记录第一个失败检查的固定名称，不捕获参数、错误文本或路径。
use crate::Result;
use std::cell::Cell;

thread_local! {
    static FAILURE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

struct Reset(Option<&'static str>);

impl Drop for Reset {
    fn drop(&mut self) {
        FAILURE.set(self.0);
    }
}

pub(in crate::recovery) fn track<T>(
    mark: impl FnOnce(&'static str),
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let _reset = Reset(FAILURE.replace(Some("")));
    let result = operation();
    if result.is_err()
        && let Some(stage) = FAILURE.get().filter(|s| !s.is_empty())
    {
        mark(stage);
    }
    result
}

pub(in crate::recovery) fn at<T>(stage: &'static str, result: Result<T>) -> Result<T> {
    if result.is_err() && FAILURE.get() == Some("") {
        FAILURE.set(Some(stage));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_preserves_primary_error_and_never_reuses_a_previous_failure() {
        let label = Cell::new("");
        let result = track(
            |name| label.set(name),
            || {
                let original =
                    at::<()>("原 ARM", Err(std::io::Error::other("private-value").into()));
                let _ = at::<()>("后验", Err("private-after".into()));
                at("计划", original)
            },
        );
        assert_eq!(label.get(), "原 ARM");
        assert!(result.unwrap_err().is::<std::io::Error>());
        assert!(FAILURE.get().is_none());
        track(|_| panic!(), || at("新窗口", Ok(()))).unwrap();
        assert!(FAILURE.get().is_none());
    }
}
