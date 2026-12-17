use super::redacted_reason;

#[test]
fn interrupted_stop_guard_distinguishes_contention_from_identity_failure() -> crate::Result<()> {
    use crate::recovery::{
        clone::native::lifecycle::lock::ProcessGuard,
        timing::projection::{at, track},
    };
    let directory = tempfile::tempdir()?;
    let name = "frozen-role.guard";
    let first = ProcessGuard::acquire_named(directory.path(), name)?;
    let mut label = "";
    let result = track(
        |step| label = step,
        || {
            at(
                "ARM 来源与唯一正式导出",
                at(
                    "STOP 原 API 与 Worker 角色互斥",
                    ProcessGuard::acquire_existing_named(directory.path(), name),
                ),
            )
        },
    );
    let Err(error) = result else {
        panic!("角色互斥应阻止第二个核验者")
    };
    assert_eq!(label, "STOP 原 API 与 Worker 角色互斥");
    assert_eq!(redacted_reason(error.as_ref()), "互斥锁已有持有者");
    drop(first);
    let next = ProcessGuard::acquire_existing_named(directory.path(), name)?;
    next.check_named(directory.path(), name)
}

#[test]
fn interrupted_reason_rejects_handle_text_and_untrusted_suffixes() {
    let arm = "原测量 ARM 或重建的当前服务绑定不同";
    for (message, expected) in [
        (arm, "原 ARM 与当前登记不符"),
        ("控制或锁恢复正在执行，拒绝并发操作", "互斥锁已有持有者"),
        ("控制互斥文件已被替换或改变，拒绝继续", "互斥文件身份变化"),
        (
            "控制或锁恢复正在执行，拒绝并发操作 private-value",
            "原件、归属或现场核验失败",
        ),
        ("角色归档与原 STOP 封口绑定不同", "角色归档与退出证明不同"),
        (
            "候选正式来源导出发布或原账本发生变化",
            "导出封口、目录或锁状态变化",
        ),
        (
            "续传守卫未观察到同一第五代存储与缓存",
            "第五代服务或事故证据不符",
        ),
        (
            "核对事故原进程 37940 的 Windows 句柄失败：private-value",
            "原件、归属或现场核验失败",
        ),
        (&format!("{arm} private-value"), "原件、归属或现场核验失败"),
    ] {
        let error: Box<dyn std::error::Error> = message.into();
        assert_eq!(redacted_reason(error.as_ref()), expected);
    }
    let io = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "private-value");
    assert_eq!(redacted_reason(&io), "PermissionDenied");
}
