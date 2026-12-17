//! 第五代批准的只读投影。仅持有原工作锁，不进入运行登记、存储或对象写入。
use super::{
    Cell, Document, History, Original, Path, PendingApply, RegisteredSelection, Result, combine,
    continuation_review, now_order_key, path, redacted_reason, verify_execution,
};
use crate::recovery::runtime::dataset_authority::reads::Window;

// 在错误被合并前保留首错类型与各项终检的固定阶段。绝不拼入外部错误文本。
#[derive(Default)]
struct Diagnostics(std::cell::RefCell<Vec<String>>);

impl Diagnostics {
    fn record(&self, label: &'static str, result: Result<()>) -> Result<()> {
        if let Err(error) = &result {
            self.0
                .borrow_mut()
                .push(format!("{label}（{}）", redacted_reason(error.as_ref())));
        }
        result
    }

    fn message(self, stage: &'static str, error: &(dyn std::error::Error + 'static)) -> String {
        let mut failures = self.0.into_inner();
        if failures.is_empty() {
            failures.push(format!("{stage}（{}）", redacted_reason(error)));
        }
        failures.join("；")
    }
}

// 即使取得工作锁的过程或投影失败，也要在释放后确认原目录恢复，不能将 Drop 当作退出凭据。
fn with_claim<L>(
    notes: &Diagnostics,
    acquire: impl FnOnce() -> Result<L>,
    observe: impl FnOnce(&L) -> Result<()>,
    locked: impl Fn(&L) -> Result<()>,
    released: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let result = acquire()
        .inspect_err(|error| {
            notes.0.borrow_mut().push(format!(
                "取得短期工作锁（{}）",
                redacted_reason(error.as_ref())
            ));
        })
        .and_then(|claim| {
            let result = notes
                .record("工作锁前检", locked(&claim))
                .and_then(|()| observe(&claim));
            let result = combine(result, notes.record("工作锁终检", locked(&claim)));
            drop(claim);
            result
        });
    combine(result, notes.record("工作锁释放后核验", released()))
}

pub(in crate::recovery) fn verify_interrupted_projection(
    backend: &Path,
    input: &Document,
    directory: &Path,
    check: &dyn Fn() -> Result<()>,
) -> std::result::Result<(), String> {
    let notes = Diagnostics::default();
    let stage = Cell::new("原终态和未决写入");
    let result = (|| -> Result<()> {
        check()?;
        let original = Original::read(backend, &input.value, directory)?;
        let history = History {
            original: &original,
            stage: &stage,
            opened: now_order_key(),
        };
        stage.set("原运行登记和开始交接");
        let request = &original.request;
        let selection = RegisteredSelection::read(backend, request)?;
        let plan = super::super::begin::independent_plan(
            &selection.selected.reference,
            &selection.selected.target,
        )?
        .clone();
        let work = path(&plan["work_dir"])?;
        let pending = PendingApply::read(backend, request, selection)?;
        let guard = |locked| {
            combine(
                combine(original.check(locked), continuation_review::absent(work)),
                check(),
            )
        };
        guard(false)?;
        stage.set("短期工作目录锁");
        // 先取得锁，随后把 pending 的所有权交给与正式接续相同的只读入口。
        let claimed = pending.claim(backend);
        with_claim(
            &notes,
            || claimed,
            |claim| {
                let mut retained = None;
                let result = (|| {
                    let snapshot = pending.verify_for(
                        backend,
                        request,
                        claim,
                        Some(&history),
                        Some(&mut retained),
                    )?;
                    history.mark("测量审阅和执行根");
                    verify_execution(backend, &snapshot, &original)?;
                    claim.check(work, &plan)?;
                    guard(true)?;
                    snapshot.check_final_for(backend, request, claim, Some(&history))
                })();
                let result = notes.record(stage.get(), result);
                let end = retained
                    .as_ref()
                    .map_or(Ok(()), |held| Window::direct()?.finish(held.check_end()));
                combine(result, notes.record("持有导出终检", end))
            },
            |claim| combine(claim.check(work, &plan), guard(true)),
            || guard(false),
        )
    })();
    result.map_err(|error| notes.message(stage.get(), error.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn projection_rechecks_before_release_and_after_failed_ownership() {
        struct Lock<'a>(&'a RefCell<Vec<&'static str>>);
        impl Drop for Lock<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("drop");
            }
        }
        for (acquired, passed) in [(false, false), (true, false), (true, true)] {
            let trace = RefCell::new(Vec::new());
            let result = with_claim(
                &Diagnostics::default(),
                || {
                    if acquired {
                        Ok(Lock(&trace))
                    } else {
                        Err("occupied".into())
                    }
                },
                |_| {
                    trace.borrow_mut().push("read");
                    if passed { Ok(()) } else { Err("failed".into()) }
                },
                |_| {
                    trace.borrow_mut().push("locked");
                    Ok(())
                },
                || {
                    trace.borrow_mut().push("released");
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), passed);
            let expected = if acquired {
                vec!["locked", "read", "locked", "drop", "released"]
            } else {
                vec!["released"]
            };
            assert_eq!(*trace.borrow(), expected);
        }
    }

    #[test]
    fn projection_never_accepts_a_missing_release_or_replaces_an_observation_error() {
        for passed in [false, true] {
            let notes = Diagnostics::default();
            let result = with_claim(
                &notes,
                || Ok(()),
                |_| {
                    if passed {
                        Ok(())
                    } else {
                        notes.record(
                            "原目标投影",
                            Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                "private-primary",
                            )
                            .into()),
                        )
                    }
                },
                |_| Ok(()),
                || Err("release".into()),
            );
            let error = result.unwrap_err();
            let message = notes.message("持有导出终检", error.as_ref());
            assert!(message.contains("工作锁释放后核验"));
            assert_eq!(message.contains("原目标投影（PermissionDenied）"), !passed);
            assert!(
                !message.contains("持有导出终检")
                    && !message.contains("private-primary")
                    && !message.contains("release")
            );
        }
    }
}
