//! Windows 重启后只闭合 h 第 97 代的来源验证控制区间。
use std::path::Path;

use serde_json::Value;

use crate::{Result, cli::SeedSourceOptions};

#[cfg(windows)]
#[path = "reboot_interruption/ledger.rs"]
mod ledger;
#[cfg(windows)]
#[path = "reboot_interruption/windows.rs"]
mod windows;

pub(in crate::recovery) fn run(backend: &Path, options: &SeedSourceOptions) -> Result<Value> {
    #[cfg(windows)]
    return windows::run(backend, options);
    #[cfg(not(windows))]
    {
        let _ = (backend, options);
        Err("h 第 97 代重启收口仅支持原 Windows 环境".into())
    }
}
