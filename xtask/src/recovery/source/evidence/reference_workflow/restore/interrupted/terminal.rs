//! 中断会话原件终检。保留首个失败的类型和阶段，其他失败只附加脱敏诊断。
use super::{Cell, Result, redacted_reason};
use std::cell::RefCell;

pub(super) struct Checks<'a> {
    stage: &'a Cell<&'static str>,
    additional: RefCell<Vec<String>>,
}

impl<'a> Checks<'a> {
    pub(super) fn new(stage: &'a Cell<&'static str>) -> Self {
        Self {
            stage,
            additional: RefCell::default(),
        }
    }

    pub(super) fn detail(&self, error: &(dyn std::error::Error + 'static)) -> String {
        let mut detail = redacted_reason(error);
        for note in self.additional.borrow().iter() {
            detail.push('；');
            detail.push_str(note);
        }
        detail
    }

    fn after<T>(&self, result: Result<T>, label: &'static str, checked: Result<()>) -> Result<T> {
        match (result, checked) {
            (Err(first), Err(error)) => {
                self.additional
                    .borrow_mut()
                    .push(format!("{label}（{}）", redacted_reason(error.as_ref())));
                Err(first)
            }
            (Ok(_), Err(error)) => {
                self.stage.set(label);
                Err(error)
            }
            (result, Ok(())) => result,
        }
    }

    pub(super) fn claimed<L, T>(
        &self,
        claim: Result<L>,
        run: impl FnOnce(&L) -> Result<T>,
        owner: impl FnOnce(&L) -> Result<()>,
        original: impl Fn(bool) -> Result<()>,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<T> {
        let result = claim.and_then(|lock| {
            let result = original(true).and_then(|()| run(&lock));
            let result = self.after(result, "工作锁归属终检", owner(&lock));
            let result = self.after(result, "原目录持锁终检", original(true));
            drop(lock);
            result
        });
        let result = self.after(result, "工作锁释放后核验", original(false));
        self.after(result, "外层输入终检", check())
    }

    // 借用入口若已接管导出终检，无论成败都不再执行。提前退出才在这里补验。
    pub(super) fn projected<S, T>(
        &self,
        snapshot: Result<S>,
        run: impl FnOnce(&S, &dyn Fn()) -> Result<T>,
        end: impl FnOnce() -> Result<()>,
        rebuild: impl FnOnce(&S) -> Result<()>,
    ) -> Result<(S, T)> {
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => return self.after(Err(error), "持有导出终检", end()),
        };
        let delegated = Cell::new(false);
        let mut result = run(&snapshot, &|| delegated.set(true));
        if !delegated.get() {
            result = self.after(result, "持有导出终检", end());
        }
        let original = self.stage.replace("原始绑定与控制器退出后验");
        let checked = rebuild(&snapshot);
        let terminal = self.stage.get();
        if result.is_err() {
            self.stage.set(original);
        }
        self.after(result, terminal, checked)
            .map(|observed| (snapshot, observed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn failed_projection_finishes_retained_export_and_rechecks_release() {
        struct Lock<'a>(&'a RefCell<Vec<&'static str>>);
        impl Drop for Lock<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("drop");
            }
        }
        let trace = RefCell::new(Vec::new());
        let stage = Cell::new("原件投影");
        let checks = Checks::new(&stage);
        let result = checks.claimed(
            Ok(Lock(&trace)),
            |_| {
                checks.projected::<(), ()>(
                    Err("failed".into()),
                    |_, _| unreachable!(),
                    || {
                        trace.borrow_mut().push("export");
                        Ok(())
                    },
                    |_| unreachable!(),
                )
            },
            |_| {
                trace.borrow_mut().push("owner");
                Ok(())
            },
            |held| {
                trace
                    .borrow_mut()
                    .push(if held { "locked" } else { "released" });
                Ok(())
            },
            || {
                trace.borrow_mut().push("outside");
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(
            *trace.borrow(),
            [
                "locked", "export", "owner", "locked", "drop", "released", "outside"
            ]
        );
    }

    #[test]
    fn early_exit_and_failed_borrow_both_rebuild_without_repeating_export() {
        for borrowed in [false, true] {
            let stage = Cell::new("原现场");
            let checks = Checks::new(&stage);
            let count = Cell::new(0);
            let finish = || -> Result<()> {
                count.set(count.get() + 1);
                Err(Error::new(ErrorKind::PermissionDenied, "secret").into())
            };
            let error = checks
                .projected::<(), ()>(
                    Ok(()),
                    |_, attempted| {
                        if borrowed {
                            attempted();
                            finish()
                        } else {
                            Err(Error::from(ErrorKind::NotFound).into())
                        }
                    },
                    finish,
                    |_| {
                        stage.set("后验失败");
                        Err("secret".into())
                    },
                )
                .unwrap_err();
            assert_eq!(count.get(), 1);
            assert_eq!(stage.get(), "原现场");
            let detail = checks.detail(error.as_ref());
            assert!(detail.starts_with(if borrowed {
                "PermissionDenied"
            } else {
                "NotFound"
            }));
            assert!(detail.contains("后验失败"));
            assert!(detail.contains("PermissionDenied"));
            assert!(!detail.contains("secret"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn borrowed_body_and_all_terminal_failures_reach_redaction_separately() {
        use crate::recovery::runtime::restore_guard::{borrowed_entry, finish_session_export};
        let stage = Cell::new("正文");
        let checks = Checks::new(&stage);
        let trace = RefCell::new(Vec::new());
        let calls = Cell::new(0);
        let error = checks
            .projected::<(), ()>(
                Ok(()),
                |_, delegated| {
                    borrowed_entry(
                        || {
                            calls.set(calls.get() + 1);
                            if calls.get() == 3 {
                                trace.borrow_mut().push("owner");
                                Err(Error::new(ErrorKind::TimedOut, "owner-secret").into())
                            } else {
                                Ok(())
                            }
                        },
                        || Ok(()),
                        || Err(Error::new(ErrorKind::NotFound, "body-secret").into()),
                        || {
                            delegated();
                            finish_session_export(|| {
                                trace.borrow_mut().push("export");
                                Err(Error::new(ErrorKind::PermissionDenied, "end-secret").into())
                            })
                        },
                        |_| {
                            trace.borrow_mut().push("frame");
                            Err(Error::new(ErrorKind::InvalidData, "frame-secret").into())
                        },
                    )
                },
                || panic!("不能重试失败的原件检查"),
                |_| {
                    trace.borrow_mut().push("rebuild");
                    Ok(())
                },
            )
            .unwrap_err();
        assert_eq!(*trace.borrow(), ["export", "frame", "owner", "rebuild"]);
        assert_eq!(stage.get(), "正文");
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<Error>()
                .unwrap()
                .kind(),
            ErrorKind::NotFound
        );
        let detail = checks.detail(error.as_ref());
        assert!(detail.starts_with("NotFound；"));
        assert!(detail.contains("持有导出终检执行失败（PermissionDenied）"));
        assert!(detail.contains("InvalidData"));
        assert!(detail.contains("TimedOut"));
        assert!(!detail.contains("secret"));
    }

    #[cfg(windows)]
    #[test]
    fn nested_terminal_window_refuses_without_reading_or_retrying() {
        use crate::recovery::runtime::{
            dataset_authority::reads::Window,
            restore_guard::{borrowed_entry, finish_session_export},
        };
        for borrowed in [false, true] {
            let window = Window::direct().unwrap();
            let stage = Cell::new("原现场");
            let checks = Checks::new(&stage);
            let attempts = Cell::new(0);
            let rebuilt = Cell::new(false);
            let finish = || {
                attempts.set(attempts.get() + 1);
                finish_session_export(|| panic!("开窗失败不能读取原件"))
            };
            let error = checks
                .projected::<(), ()>(
                    Ok(()),
                    |_, delegated| {
                        if !borrowed {
                            return Err(Error::new(ErrorKind::NotFound, "secret").into());
                        }
                        borrowed_entry(
                            || Ok(()),
                            || Ok(()),
                            || Ok(()),
                            || {
                                delegated();
                                finish()
                            },
                            |_| Ok(()),
                        )
                    },
                    finish,
                    |_| {
                        rebuilt.set(true);
                        Ok(())
                    },
                )
                .unwrap_err();
            assert_eq!(attempts.get(), 1);
            assert!(rebuilt.get());
            let detail = checks.detail(error.as_ref());
            assert!(detail.contains("持有导出终检未执行"));
            assert!(detail.contains("恢复静态读取窗口不能嵌套"));
            assert_eq!(detail.contains("NotFound"), !borrowed);
            assert!(!detail.contains("secret"));
            window.finish(Ok(())).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn completed_export_check_releases_its_window_before_rebuild() {
        use crate::recovery::runtime::{
            dataset_authority::reads::Window,
            restore_guard::{borrowed_entry, finish_session_export},
        };
        let stage = Cell::new("原现场");
        let checks = Checks::new(&stage);
        let trace = RefCell::new(Vec::new());
        let result = checks
            .projected(
                Ok(1),
                |_, delegated| {
                    borrowed_entry(
                        || Ok(()),
                        || Ok(()),
                        || {
                            trace.borrow_mut().push("body");
                            Ok(2)
                        },
                        || {
                            delegated();
                            finish_session_export(|| {
                                assert!(Window::direct().is_err());
                                trace.borrow_mut().push("export");
                                Ok(())
                            })
                        },
                        |_| {
                            trace.borrow_mut().push("frame");
                            Ok(())
                        },
                    )
                },
                || panic!("不能重复执行已完成的原件检查"),
                |_| {
                    trace.borrow_mut().push("rebuild");
                    Window::direct()?.finish(Ok(()))
                },
            )
            .unwrap();
        assert_eq!(result, (1, 2));
        assert_eq!(*trace.borrow(), ["body", "export", "frame", "rebuild"]);
    }

    #[test]
    fn failed_terminal_rejects_success_and_still_checks_after_release() {
        let stage = Cell::new("原现场");
        let checks = Checks::new(&stage);
        let result = checks.claimed(
            Ok(()),
            |_| {
                checks.projected(
                    Ok(()),
                    |_, _| Ok(()),
                    || Ok(()),
                    |_| Err(Error::from(ErrorKind::InvalidData).into()),
                )
            },
            |_| Ok(()),
            |held| if held { Ok(()) } else { Err("private".into()) },
            || Err("private".into()),
        );
        let error = result.unwrap_err();
        assert_eq!(stage.get(), "原始绑定与控制器退出后验");
        let detail = checks.detail(error.as_ref());
        assert!(detail.starts_with("InvalidData"));
        assert!(detail.contains("工作锁释放后核验"));
        assert!(detail.contains("外层输入终检"));
        assert!(!detail.contains("private"));
    }
}
