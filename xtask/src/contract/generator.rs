use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    process::{child_command, run},
    recovery::clone::native::resources::common::link_count_for,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntryPaths {
    names: [&'static str; 2],
    label: &'static str,
}

const GENERATOR: EntryPaths = EntryPaths {
    names: [
        "scripts/generate-api-artifacts.mjs",
        "scripts/generate-api-artifacts.ts",
    ],
    label: "前端契约生成",
};
const FORMAL_SYNC: EntryPaths = EntryPaths {
    names: [
        "scripts/sync-api-contract.mjs",
        "scripts/sync-api-contract.ts",
    ],
    label: "正式契约同步",
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GeneratorEntry {
    paths: EntryPaths,
    worktree: PathBuf,
    git_directory: PathBuf,
    index_record: String,
    relative: &'static str,
    bytes: Vec<u8>,
}

impl GeneratorEntry {
    pub(crate) fn capture(frontend: &Path) -> Result<Self> {
        Self::capture_with_paths(frontend, GENERATOR)
    }

    pub(crate) fn capture_formal_sync(frontend: &Path) -> Result<Self> {
        Self::capture_with_paths(frontend, FORMAL_SYNC)
    }

    fn capture_with_paths(frontend: &Path, paths: EntryPaths) -> Result<Self> {
        // 显式配置允许使用相邻仓库的相对路径。选定输入后只从真实 Git 根读取。
        let worktree = frontend.canonicalize()?;
        let git_directory = checkout_git_directory(&worktree, paths.label)?;
        let [legacy, current] = paths.names;
        let index = git(
            &worktree,
            &["ls-files", "--stage", "-z", "--", legacy, current],
            paths.label,
        )?;
        let (relative, index_record) = index_entry(&index, paths)?;
        let (actual, bytes) = read_entry(&worktree, paths)?;
        if relative != actual {
            return Err(format!("{}入口与 Git 工作区索引不一致", paths.label).into());
        }
        Ok(Self {
            paths,
            worktree,
            git_directory,
            index_record: index_record.to_owned(),
            relative,
            bytes,
        })
    }

    pub(crate) fn relative(&self) -> &'static str {
        self.relative
    }

    pub(crate) fn arguments(&self) -> [&str; 2] {
        [self.relative, "--write"]
    }

    pub(crate) fn verify_source(&self, frontend: &Path) -> Result<()> {
        if Self::capture_with_paths(frontend, self.paths)? != *self {
            return Err(format!("{}入口或 Git 来源在事务期间发生变化", self.paths.label).into());
        }
        Ok(())
    }

    pub(crate) fn verify_staging(&self, staging: &Path) -> Result<()> {
        self.verify_staging_in(&self.worktree, staging)
    }

    pub(super) fn verify_staging_in(&self, frontend: &Path, staging: &Path) -> Result<()> {
        let name = staging.file_name().ok_or("前端契约暂存目录缺少名称")?;
        let expected = frontend.join(".local-tests").join(name);
        validate_absolute_path(&expected, LocalTestPathKind::ExistingDirectory)?;
        if staging.canonicalize()? != expected.canonicalize()? {
            return Err("前端契约暂存目录不属于已核验工作区".into());
        }
        self.verify_copy(&expected)
    }

    pub(super) fn verify_copy(&self, directory: &Path) -> Result<()> {
        let (relative, bytes) = read_entry(directory, self.paths)?;
        if relative != self.relative || bytes != self.bytes {
            return Err(format!("{}入口与原暂存输入的路径或字节不一致", self.paths.label).into());
        }
        Ok(())
    }

    pub(super) fn run(&self, frontend: &Path, staging: &Path) -> Result<()> {
        self.run_checked(staging, || self.verify(frontend, staging))
    }

    pub(super) fn run_checked(
        &self,
        staging: &Path,
        verify: impl Fn() -> Result<()>,
    ) -> Result<()> {
        verify()?;
        let executed = run(staging, "node", &self.arguments());
        let after = verify();
        executed.and(after)
    }

    pub(super) fn verify(&self, frontend: &Path, staging: &Path) -> Result<()> {
        self.verify_source(frontend)?;
        self.verify_staging(staging)
    }
}

fn checkout_git_directory(worktree: &Path, label: &str) -> Result<PathBuf> {
    let identity = git(
        worktree,
        &["rev-parse", "--show-toplevel", "--absolute-git-dir"],
        label,
    )?;
    let mut paths = identity.lines();
    let root = paths.next().ok_or("Git 缺少前端工作区根目录")?;
    let directory = paths.next().ok_or("Git 缺少前端元数据目录")?;
    let (root, directory) = (Path::new(root), Path::new(directory));
    if paths.next().is_some()
        || !root.is_absolute()
        || !directory.is_absolute()
        || root.canonicalize()? != worktree
    {
        return Err(format!("{label}必须绑定实际的 Git 工作区根目录").into());
    }
    Ok(directory.canonicalize()?)
}

fn index_entry(index: &str, paths: EntryPaths) -> Result<(&'static str, &str)> {
    let label = paths.label;
    let record = index
        .strip_suffix('\0')
        .filter(|record| !record.contains('\0'))
        .ok_or_else(|| format!("Git 索引必须有且只有一个已登记的{label}入口"))?;
    let (metadata, relative) = record
        .split_once('\t')
        .ok_or_else(|| format!("{label}入口索引无效"))?;
    let mut fields = metadata.split(' ');
    let (Some("100644" | "100755"), Some(object), Some("0"), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(format!("{label}入口索引必须是无冲突的普通文件").into());
    };
    if !matches!(object.len(), 40 | 64) || !object.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{label}入口索引对象无效").into());
    }
    let relative = paths
        .names
        .into_iter()
        .find(|expected| *expected == relative)
        .ok_or_else(|| format!("Git 索引包含未知的{label}入口"))?;
    Ok((relative, record))
}

fn read_entry(root: &Path, paths: EntryPaths) -> Result<(&'static str, Vec<u8>)> {
    let label = paths.label;
    validate_absolute_path(&root.join("scripts"), LocalTestPathKind::ExistingDirectory)?;
    let mut found = None;
    for relative in paths.names {
        let path = root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if found.replace((relative, path, metadata)).is_some() {
                    return Err(format!("工作区同时存在两个{label}入口").into());
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let (relative, path, metadata) = found.ok_or_else(|| format!("工作区缺少{label}入口"))?;
    validate_absolute_path(&path, LocalTestPathKind::ExistingFile)?;
    if link_count_for(&path, &metadata)? != 1 {
        return Err(format!("{label}入口不能使用硬链接").into());
    }
    Ok((relative, fs::read(path)?))
}

fn git(root: &Path, args: &[&str], label: &str) -> Result<String> {
    let mut command = child_command("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    let output = command
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .current_dir(root)
        .output()?;
    if !output.status.success() {
        return Err(format!("无法核验{label}入口的实际 Git 工作区或索引").into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
