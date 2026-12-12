//! 被生成器读写的源码夹具独立于 Cargo 构建缓存，避免依赖默认 target 或经过缓存联接。
use std::{fs, io, path::Path};

pub(super) fn create(prefix: &str) -> io::Result<tempfile::TempDir> {
    let framework = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("生成器应位于框架 crates 目录");
    let root = framework.join(".local-tests");
    fs::create_dir_all(&root)?;
    tempfile::Builder::new().prefix(prefix).tempdir_in(root)
}
