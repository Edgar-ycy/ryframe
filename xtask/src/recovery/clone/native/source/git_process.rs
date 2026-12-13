//! 保持监督启动期间 Git 的内核进程对象可打开，避免短命成员退出后 PID 提前失效。
use std::process::{Command, Output};

#[cfg(windows)]
use std::{
    cell::RefCell,
    os::windows::io::{AsHandle, OwnedHandle},
    process::Stdio,
};

#[cfg(windows)]
type Handles = std::sync::Arc<std::sync::Mutex<Vec<(u32, OwnedHandle)>>>;
#[cfg(windows)]
thread_local! {
    static HELD: RefCell<Option<Handles>> = const { RefCell::new(None) };
}

#[cfg(windows)]
pub(in crate::recovery) struct SupervisorHandles(std::marker::PhantomData<std::rc::Rc<()>>);

#[cfg(windows)]
impl SupervisorHandles {
    pub(in crate::recovery) fn begin() -> crate::Result<Self> {
        HELD.with_borrow_mut(|held| {
            if held.is_some() {
                return Err("Git 进程句柄保护窗口重复".into());
            }
            *held = Some(Handles::default());
            Ok(Self(std::marker::PhantomData))
        })
    }
}

#[cfg(windows)]
impl Drop for SupervisorHandles {
    fn drop(&mut self) {
        HELD.with_borrow_mut(|held| *held = None);
    }
}

// 在父线程捕获保护窗口，显式传递给四根来源的独立观察线程。退出或展开时解除线程绑定。
pub(in crate::recovery) fn inherit<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    #[cfg(windows)]
    let parent = HELD.with_borrow(Clone::clone);
    #[cfg(not(windows))]
    {
        work
    }
    #[cfg(windows)]
    move || {
        let _window = parent.map(|handles| {
            assert!(
                HELD.replace(Some(handles)).is_none(),
                "观察线程已有监督窗口"
            );
            SupervisorHandles(std::marker::PhantomData)
        });
        work()
    }
}

pub(in crate::recovery) fn output(command: &mut Command) -> std::io::Result<Output> {
    #[cfg(windows)]
    if let Some(handles) = HELD.with_borrow(Clone::clone) {
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // 在 wait_with_output 消耗 Child 之前复制同一内核对象的所有权。复制失败也必须先回收子进程。
        let pid = child.id();
        let handle = child.as_handle().try_clone_to_owned();
        let result = child.wait_with_output();
        let handle = handle?;
        handles
            .lock()
            .map_err(|_| std::io::Error::other("Git 进程句柄集合失效"))?
            .push((pid, handle));
        return result;
    }
    command.output()
}

#[cfg(all(test, windows))]
#[test]
fn supervisor_git_keeps_exited_child_openable_until_guard_drop() -> crate::Result<()> {
    use winsafe::{HPROCESS, co, prelude::kernel_Hprocess};
    let window = SupervisorHandles::begin()?;
    assert!(SupervisorHandles::begin().is_err());
    let result = output(Command::new("git").arg("--version"))?;
    assert!(result.status.success() && result.stdout.starts_with(b"git version "));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(inherit(|| {
                assert!(
                    output(Command::new("git").arg("--version"))
                        .unwrap()
                        .status
                        .success()
                )
            }));
        }
    });
    let pids = HELD.with_borrow(|held| {
        held.as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.0)
            .collect::<Vec<_>>()
    });
    assert_eq!(pids.len(), 5);
    for pid in pids {
        let reopened = HPROCESS::OpenProcess(
            co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
            false,
            pid,
        )?;
        assert_eq!(reopened.WaitForSingleObject(Some(0))?, co::WAIT::OBJECT_0);
        drop(reopened);
    }
    drop(window);
    assert!(HELD.with_borrow(Option::is_none));
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn supervisor_git_parallel_job_observes_short_lived_children() -> crate::Result<()> {
    use crate::recovery::process_tree::Group;
    use std::time::{Duration, Instant};
    const PROBE: &str = "RYFRAME_TEST_SUPERVISOR_GIT_CHILD";
    if std::env::var_os(PROBE).is_some() {
        let _guard = SupervisorHandles::begin()?;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(inherit(|| {
                    for _ in 0..16 {
                        assert!(
                            output(Command::new("git").arg("--version"))
                                .unwrap()
                                .status
                                .success()
                        );
                    }
                }));
            }
        });
        assert_eq!(
            HELD.with_borrow(|held| held.as_ref().unwrap().lock().unwrap().len()),
            64
        );

        return Ok(());
    }
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "supervisor_git_parallel_job_observes_short_lived_children",
            "--test-threads=1",
        ])
        .env(PROBE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut group = Group::spawn(command, Duration::from_secs(30))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let observed = (|| -> crate::Result<()> {
        while Instant::now() < deadline {
            if let Some(status) = group.observe_supervisor()? {
                if status.success()
                    && group.members().iter().any(|m| {
                        m["executable"]
                            .as_str()
                            .is_some_and(|exe| exe.to_ascii_lowercase().ends_with("git.exe"))
                    })
                {
                    return Ok(());
                }
                return Err("Git 子进程观察不完整".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Err("监督观察超时".into())
    })();
    group.close()?;
    observed
}
