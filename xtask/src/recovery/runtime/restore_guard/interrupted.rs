//! 独立测量复制中断时只处理原登记的锁。观察模式不发布、不接替。
use super::{Owner, control_root};
use crate::{
    Result,
    recovery::{
        clone::native::lifecycle::lock::ProcessGuard,
        runtime::{REGISTRATION_GUARD, REGISTRATION_LOCK},
    },
};
use serde_json::Value;
use std::{fs, path::Path};

const PAIR: &str = concat!(
    "cc104cfecc12087c3cb83b471e5fe6fc2428e8da6a94b742615c5084b211198f:",
    "3e0dc17b9fabb98f3779363bf1c3093ff39bb6d660cb452732e9ad9918cb951b"
);

pub(in crate::recovery) fn inspect<T>(
    backend: &Path,
    body: impl FnOnce(&Value) -> Result<T>,
) -> Result<T> {
    let control = control_root(backend)?;
    Owner::inspect_interrupted(&control, &format!("restore:{PAIR}"), body)
}

pub(in crate::recovery) fn reconcile<P, T>(
    backend: &Path,
    prepare: impl FnOnce(&Value) -> Result<P>,
    release: impl FnOnce(P, Value, &dyn Fn() -> Result<()>) -> Result<T>,
    publish: impl FnOnce(T, &dyn Fn() -> Result<()>) -> Result<()>,
) -> Result<()> {
    let control = control_root(backend)?;
    let lock = control.join(REGISTRATION_LOCK);
    let recovery = format!("runtime-recover:{PAIR}");
    let original = format!("restore:{PAIR}");
    // 只允许原始 owner。保留前次未封口的接替，不二次执行局部收口。
    inspect(backend, |_| Ok(()))?;
    let result = Owner::recover_with(
        &control,
        &recovery,
        &lock.join("owner.json"),
        &[original.clone(), recovery.clone()],
        |receipt| {
            if receipt["operation"] != original {
                return Err("控制 owner 已被接替，须核对前次收口".into());
            }
            prepare(receipt)
        },
        |owner, archive, prepared| release(prepared, archive, &|| owner.check()),
    )?;

    // 上一窗口已结束。重新取得内核互斥，只核对封口条件，禁止沿用旧窗口的实时观察。
    let guard = ProcessGuard::acquire_existing_named(&control, REGISTRATION_GUARD)?;
    let check = || {
        guard.check_named(&control, REGISTRATION_GUARD)?;
        match fs::symlink_metadata(&lock) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err("运行登记锁未完全释放或出现新持有人".into()),
        }
    };
    check()?;
    publish(result, &check)?;
    check()
}
