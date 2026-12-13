//! 保持监督启动期间 Git 的内核进程对象可打开，避免短命成员退出后 PID 提前失效。
use std::process::{Command, Output};

#[cfg(windows)]
use std::{
    cell::RefCell,
    os::windows::io::{AsHandle, OwnedHandle},
    process::Stdio,
};

#[cfg(windows)]
thread_local! {
    static HELD: RefCell<Option<Vec<(u32,OwnedHandle)>>> = const { RefCell::new(None) };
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
            *held = Some(Vec::new());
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

pub(in crate::recovery) fn output(command: &mut Command) -> std::io::Result<Output> {
    #[cfg(windows)]
    if HELD.with_borrow(Option::is_some) {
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
        HELD.with_borrow_mut(|held| {
            if let Some(handles) = held {
                handles.push((pid, handle));
            }
        });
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
    let pid = HELD.with_borrow(|held| held.as_ref().unwrap()[0].0);
    let reopened = HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    )?;
    assert_eq!(reopened.WaitForSingleObject(Some(0))?, co::WAIT::OBJECT_0);
    drop(reopened);
    drop(window);
    assert!(HELD.with_borrow(Option::is_none));
    Ok(())
}
