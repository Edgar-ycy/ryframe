use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::clone::native::{digest, resources::common::link_count_for, source},
};
use std::{fs, io::ErrorKind, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::recovery) enum RestoreEntry {
    Legacy,
    TypeScript,
}

impl RestoreEntry {
    pub(in crate::recovery) const LEGACY_PATH: &'static str = "scripts/restore-build.mjs";
    const TYPESCRIPT_PATH: &'static str = "scripts/restore-build.ts";

    pub(in crate::recovery) fn capture(root: &Path) -> Result<Self> {
        validate_absolute_path(root, LocalTestPathKind::ExistingDirectory)?;
        let git_root = source::git(root, &["rev-parse", "--show-toplevel"])?;
        let git_root = Path::new(std::str::from_utf8(&git_root)?.trim_end_matches(['\r', '\n']));
        if !git_root.is_absolute() || git_root.canonicalize()? != root.canonicalize()? {
            return Err("前端恢复构建入口必须来自实际 Git 工作区根目录".into());
        }
        let index = source::git(
            root,
            &[
                "ls-files",
                "--stage",
                "-z",
                "--",
                Self::LEGACY_PATH,
                Self::TYPESCRIPT_PATH,
            ],
        )?;
        let record = std::str::from_utf8(&index)?
            .strip_suffix('\0')
            .filter(|record| !record.contains('\0'))
            .ok_or("Git 索引必须绑定唯一前端恢复构建入口")?;
        let (metadata, relative) = record.split_once('\t').ok_or("前端恢复构建索引条目无效")?;
        let mut fields = metadata.split(' ');
        let (Some("100644" | "100755"), Some(object), Some("0"), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("前端恢复构建入口索引必须是无冲突的普通文件".into());
        };
        if !matches!(object.len(), 40 | 64) || !object.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("前端恢复构建入口索引对象无效".into());
        }
        let entry = match relative {
            Self::LEGACY_PATH => Self::Legacy,
            Self::TYPESCRIPT_PATH => Self::TypeScript,
            _ => return Err("Git 索引包含未知的前端恢复构建入口".into()),
        };
        entry.verify_files(root)?;
        Ok(entry)
    }

    pub(in crate::recovery) fn relative(self) -> &'static str {
        match self {
            Self::Legacy => Self::LEGACY_PATH,
            Self::TypeScript => Self::TYPESCRIPT_PATH,
        }
    }

    pub(in crate::recovery) fn verify_files(self, root: &Path) -> Result<()> {
        let path = digest::safe_file(root, self.relative())?;
        if link_count_for(&path, &fs::symlink_metadata(&path)?)? != 1 {
            return Err("前端恢复构建入口不能使用硬链接".into());
        }
        let alternate = match self {
            Self::Legacy => Self::TYPESCRIPT_PATH,
            Self::TypeScript => Self::LEGACY_PATH,
        };
        match fs::symlink_metadata(root.join(alternate)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => Err("前端检出存在未绑定的恢复构建入口".into()),
        }
    }
}
