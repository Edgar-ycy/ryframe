use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
};

use super::generator::GeneratorEntry;

pub(crate) struct CandidateFrontend {
    directory: PathBuf,
    source: Option<PathBuf>,
    entry: GeneratorEntry,
}

impl CandidateFrontend {
    pub(super) fn checkout(directory: &Path) -> Result<Self> {
        let entry = GeneratorEntry::capture(directory)?;
        Ok(Self {
            directory: directory.to_owned(),
            source: None,
            entry,
        })
    }

    pub(crate) fn managed(source: &Path, directory: &Path) -> Result<Self> {
        validate_absolute_path(source, LocalTestPathKind::ExistingDirectory)?;
        validate_absolute_path(directory, LocalTestPathKind::ExistingDirectory)?;
        let source = source.canonicalize()?;
        let directory = directory.canonicalize()?;
        verify_managed_directory(&source, &directory)?;
        let entry = GeneratorEntry::capture(&source)?;
        entry.verify_copy(&directory)?;
        let candidate = Self {
            source: Some(source),
            directory,
            entry,
        };
        candidate.verify_files(&[candidate.directory.join("src/api/generated/ownership.json")])?;
        Ok(candidate)
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(super) fn verify(&self) -> Result<()> {
        if let Some(source) = &self.source {
            verify_managed_directory(source, &self.directory)?;
            self.entry.verify_source(source)?;
            self.entry.verify_copy(&self.directory)?;
        } else {
            self.entry.verify_source(&self.directory)?;
        }
        Ok(())
    }

    pub(super) fn verify_files(&self, files: &[PathBuf]) -> Result<()> {
        if self.source.is_some() {
            for path in files {
                if !path.starts_with(&self.directory) {
                    return Err("候选契约文件不属于受管前端候选".into());
                }
                let kind = match fs::symlink_metadata(path) {
                    Ok(_) => LocalTestPathKind::ExistingFile,
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        LocalTestPathKind::OutputFile
                    }
                    Err(error) => return Err(error.into()),
                };
                validate_absolute_path(path, kind)?;
            }
        }
        Ok(())
    }

    pub(super) fn verify_staging(&self, staging: &Path) -> Result<()> {
        self.verify()?;
        if self.source.is_some() {
            validate_absolute_path(staging, LocalTestPathKind::ExistingDirectory)?;
            self.entry.verify_staging_in(&self.directory, staging)
        } else {
            self.entry.verify_staging(staging)
        }
    }

    pub(super) fn run(&self, staging: &Path) -> Result<()> {
        self.entry
            .run_checked(staging, || self.verify_staging(staging))
    }
}

fn verify_managed_directory(source: &Path, directory: &Path) -> Result<()> {
    validate_absolute_path(source, LocalTestPathKind::ExistingDirectory)?;
    validate_absolute_path(directory, LocalTestPathKind::ExistingDirectory)?;
    let root = source.join(".local-tests");
    let relative = directory
        .strip_prefix(root)
        .map_err(|_| "候选契约目的地必须属于原前端的业务生成目录")?;
    let mut parts = relative.components();
    let (Some(Component::Normal(container)), Some(Component::Normal(workspace)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err("候选契约目的地必须是业务生成目录内的 workspace".into());
    };
    let valid_container = container
        .to_str()
        .and_then(|name| name.strip_prefix("business-generation-"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    if workspace != "workspace" || !valid_container {
        return Err("候选契约目的地必须是业务生成目录内的 workspace".into());
    }
    match fs::symlink_metadata(directory.join(".git")) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("业务生成候选不能包含自己的 Git 元数据".into()),
    }
    for name in ["openapi", ".local-tests"] {
        validate_absolute_path(&directory.join(name), LocalTestPathKind::StateDirectory)?;
    }
    Ok(())
}
