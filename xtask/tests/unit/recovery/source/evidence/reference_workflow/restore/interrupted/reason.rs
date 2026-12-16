use super::redacted_reason;

#[test]
fn interrupted_reason_rejects_handle_text_and_untrusted_suffixes() {
    let arm = "原测量 ARM 或重建的当前服务绑定不同";
    for (message, expected) in [
        (arm, "原 ARM 与当前登记不符"),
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
