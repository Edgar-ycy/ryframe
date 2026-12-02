//! 从代次根选择唯一验证尝试，严格分发不同接续的原件核验。
use super::{pre_producer_attempt, resume_attempt};
use crate::{
    Result,
    recovery::{
        clone::native::{json as document, resources::common},
        inputs::source_runtime::{
            RESUME_DIRECTORY, RETRY_DIRECTORY, RETRY_INTENT, VERIFICATION_DIRECTORY,
        },
    },
};
use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(super) fn selected_directory(
    backend: &Path,
    generation: &Path,
    start: &Value,
) -> Result<PathBuf> {
    for name in [RESUME_DIRECTORY, RETRY_DIRECTORY] {
        let directory = generation.join(name);
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
            Ok(_) => {
                let path =
                    common::common_file(backend, &directory.join(RETRY_INTENT), "来源接续意图")?;
                let intent = document::read(&path)?;
                check(backend, generation, &directory, start, &intent)?;
                return Ok(directory);
            }
        }
    }
    Ok(generation.join(VERIFICATION_DIRECTORY))
}

pub(super) fn check(
    backend: &Path,
    generation: &Path,
    directory: &Path,
    start: &Value,
    intent: &Value,
) -> Result<()> {
    if directory.parent() != Some(generation) {
        return Err("来源接续意图必须属于已核验代次".into());
    }
    match directory.file_name().and_then(|name| name.to_str()) {
        Some(RETRY_DIRECTORY) => pre_producer_attempt::check(backend, generation, start, intent),
        Some(RESUME_DIRECTORY) => resume_attempt::verify_saved(backend, generation, start, intent),
        _ => Err("来源验证目录没有受管接续意图".into()),
    }
}
