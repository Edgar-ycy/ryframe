//! 仅在独立候选恢复的当前观察窗口复用大文件摘要。
#[cfg(windows)]
use crate::recovery::clone::native::{
    digest::{FileDigest, held::HeldDigests},
    resources::common,
    target_verify::guard::Inputs,
};
use crate::{Result, recovery::monitoring::execution::ProtectedInputs};
use std::path::Path;

pub(super) enum ReadGuard {
    Original(ProtectedInputs),
    #[cfg(windows)]
    Held {
        inputs: Inputs,
        identity: (u64, u64),
    },
}

impl ReadGuard {
    pub(super) fn open(path: &Path, reuse: bool) -> Result<Self> {
        #[cfg(windows)]
        if reuse {
            let metadata = std::fs::symlink_metadata(path)?;
            // 小文件沿用普通读取，避免额外路径检查比读取本身更昂贵。
            if metadata.len() >= 1024 * 1024 {
                let identity = common::device_inode_for(path, &metadata)?;
                let inputs = Inputs::hold_file(path)?;
                let guard = Self::Held { inputs, identity };
                guard.digest(path)?.ok_or("保护文件路径不符")?;
                return Ok(guard);
            }
        }
        #[cfg(not(windows))]
        let _ = reuse;
        Ok(Self::Original(ProtectedInputs::open([path.to_owned()])?))
    }

    #[cfg(windows)]
    pub(super) fn digest(&self, path: &Path) -> Result<Option<FileDigest>> {
        let Self::Held { inputs, identity } = self else {
            return Ok(None);
        };
        if common::device_inode_for(path, &std::fs::symlink_metadata(path)?)? != *identity {
            return Err("独立恢复大文件的完整卷号或文件身份发生变化".into());
        }
        inputs.lookup(path)
    }

    pub(super) fn assert_unchanged(&self, path: &Path) -> Result<()> {
        match self {
            Self::Original(original) => {
                let _ = path;
                original.assert_unchanged()
            }
            #[cfg(windows)]
            Self::Held { inputs, .. } => {
                self.digest(path)?.ok_or("保护文件路径不符")?;
                inputs.check()
            }
        }
    }
}
