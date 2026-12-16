//! 仅复用本次独立恢复窗口已按正式目标绑定的候选来源清单。
use std::path::Path;

use serde_json::Value;

use super::{ReadGuard, with_set};
use crate::{
    Result,
    recovery::{
        clone::native::digest::FileDigest,
        inputs::document::{self, Document},
    },
};

pub(super) struct Manifest {
    document: Document,
    digest: FileDigest,
}

pub(in crate::recovery) fn bind(document: &Document, descriptor: &Value) -> Result<()> {
    bind_in_window(document, descriptor, false)
}

/// 仅限已完成恢复的只读核验。文件夹和 Git 来源仍在当前窗口首尾逐项验证。
pub(in crate::recovery) fn bind_completed(document: &Document, descriptor: &Value) -> Result<()> {
    bind_in_window(document, descriptor, true)
}

fn bind_in_window(document: &Document, descriptor: &Value, completed: bool) -> Result<()> {
    with_set(|set| {
        if set.track_directories != completed || (!completed && !set.reuse) {
            return Ok(());
        }
        let path = &document.path;
        let registered = std::path::absolute(path)?;
        let Some(guard) = set.files.get_mut(&registered) else {
            // 由其他窗口读取的 Frame 仍走原始逐次读取。
            return Ok(());
        };
        if let Some(manifest) = &set.candidate
            && manifest.document.path.as_os_str() != path.as_os_str()
        {
            return Err("同一恢复窗口不能切换候选来源清单".into());
        }
        if &document::binding(document) != descriptor {
            return Err("候选来源清单与正式目标绑定不一致".into());
        }
        // Frame::published 在启用大文件保护前读取。原句柄复核通过后才能交接；
        // 集合此时已取出，打开新句柄与窗口终检都会直接读取原件。
        let digest = if let Some(digest) = guard.digest(&registered)? {
            digest
        } else {
            let held = ReadGuard::open(&registered, true)?;
            let Some(digest) = held.digest(&registered)? else {
                return Ok(());
            };
            guard.assert_unchanged(&registered)?;
            *guard = held;
            digest
        };
        if descriptor["bytes"] != digest.bytes
            || descriptor["sha256"] != digest.sha256
            || serde_json::from_slice::<Value>(&document.raw)? != document.value
        {
            return Err("候选来源清单与持有原件不一致".into());
        }
        set.candidate = Some(Manifest {
            document: document.clone(),
            digest,
        });
        Ok(())
    })
}

fn lookup<T>(path: &Path, inspect: impl FnOnce(&Document) -> T) -> Result<Option<T>> {
    let mut observed = None;
    with_set(|set| {
        if let Some(manifest) = &set.candidate
            && manifest.document.path.as_os_str() == path.as_os_str()
        {
            let (registered, guard) = set
                .files
                .get_key_value(path)
                .ok_or("候选来源清单缺少原件保护")?;
            if guard.digest(registered)?.as_ref() != Some(&manifest.digest) {
                return Err("候选来源清单的保护身份或摘要变化".into());
            }
            observed = Some(inspect(&manifest.document));
        }
        Ok(())
    })?;
    Ok(observed)
}

pub(in crate::recovery) fn read(path: &Path) -> Result<Option<Document>> {
    lookup(path, Document::clone)
}

pub(in crate::recovery) fn matches(document: &Document) -> Result<bool> {
    match lookup(&document.path, |held| {
        held.raw == document.raw && held.value == document.value
    })? {
        Some(false) => Err("核验期间候选来源清单被替换或修改".into()),
        Some(true) => Ok(true),
        None => Ok(false),
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/runtime/dataset_authority/candidate.rs"]
mod tests;
