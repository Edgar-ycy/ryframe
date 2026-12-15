use std::{fs, path::Path};

use serde::Serialize;
use serde_json::Value;

use super::document;
use crate::Result;

#[derive(Serialize)]
struct Summary<'a> {
    status: String,
    sha256: &'a str,
    value: &'a Value,
}

pub(crate) fn finish(
    operation: &str,
    output: Option<&Path>,
    value: &Value,
    rebuild: impl Fn() -> Result<Value>,
) -> Result<()> {
    if let Some(target) = output {
        publish_verified(target, value, || Ok(rebuild()? == *value))?;
    }
    let written = output.is_some();
    let sha256 = document::hash(value)?;
    println!(
        "{}",
        serde_json::to_string(&Summary {
            status: format!(
                "restore_{operation}_{}",
                if written { "published" } else { "planned" }
            ),
            sha256: &sha256,
            value,
        })?
    );
    Ok(())
}

/// 写前与写后使用调用方的原权威重验，发布通过同目录硬链接保持独占。
pub(in crate::recovery) fn publish_verified(
    target: &Path,
    value: &Value,
    mut unchanged: impl FnMut() -> Result<bool>,
) -> Result<()> {
    if !unchanged()? {
        return Err("正式恢复输入在发布前发生变化".into());
    }
    let content = document::canonical_bytes(value)?;
    let parent = target.parent().ok_or("正式恢复输入缺少父目录")?;
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or("正式恢复输入文件名必须为 UTF-8")?;
    let pending = parent.join(format!(".{name}.{}.pending", uuid::Uuid::new_v4().simple()));
    let publish_result: Result<()> = (|| {
        if !document::write_pending_and_link(target, value, &pending)? {
            return Err("正式恢复输入发布未完成".into());
        }
        document::verify_published(target, value, &content)?;
        if !unchanged()? {
            return Err("正式恢复输入在发布后发生变化；保留文件且禁止重放".into());
        }
        Ok(())
    })();
    if let Err(error) = fs::remove_file(&pending)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return match publish_result {
            Ok(()) => {
                Err(format!("正式恢复输入已写入，但临时文件未封口；保留现场：{error}").into())
            }
            Err(publish) => Err(format!("{publish}；临时文件清理失败：{error}").into()),
        };
    }
    publish_result?;
    document::verify_published(target, value, &content)?;
    let metadata = fs::symlink_metadata(target)?;
    if crate::recovery::clone::native::resources::common::link_count_for(target, &metadata)? != 1 {
        return Err("正式恢复输入仍存在额外硬链接；保留文件且禁止重放".into());
    }
    match fs::symlink_metadata(&pending) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法复核正式恢复输入的临时文件封口：{error}").into()),
        Ok(_) => Err("正式恢复输入临时文件在封口时重新出现；保留现场".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn publication_rejects_an_additional_link_and_keeps_the_original_bytes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("reference.json");
        let extra = directory.path().join("extra.json");
        let value = json!({"plan":"original"});
        let error = publish_verified(&output, &value, || {
            if output.exists() {
                fs::hard_link(&output, &extra)?;
            }
            Ok(true)
        })
        .unwrap_err();
        assert!(error.to_string().contains("额外硬链接"));
        assert_eq!(fs::read(&output)?, document::canonical_bytes(&value)?);
        assert_eq!(fs::read(&extra)?, fs::read(&output)?);
        assert!(publish_verified(&output, &json!({"plan":"replacement"}), || Ok(true)).is_err());
        assert_eq!(fs::read(&output)?, document::canonical_bytes(&value)?);
        Ok(())
    }

    #[test]
    fn publication_does_not_sign_when_pending_cleanup_fails() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("registration.json");
        let value = json!({"registration":"original"});
        let error = publish_verified(&output, &value, || {
            if output.exists() {
                let pending = fs::read_dir(directory.path())?
                    .find_map(|entry| {
                        let entry = entry.ok()?;
                        (entry.path().extension()?.to_str()? == "pending").then(|| entry.path())
                    })
                    .ok_or("找不到测试临时文件")?;
                fs::remove_file(&pending)?;
                fs::create_dir(&pending)?;
            }
            Ok(true)
        })
        .unwrap_err();
        assert!(error.to_string().contains("临时文件未封口"));
        assert_eq!(fs::read(&output)?, document::canonical_bytes(&value)?);
        let fresh = directory.path().join("fresh.json");
        publish_verified(&fresh, &value, || Ok(true))?;
        assert_eq!(fs::read(fresh)?, document::canonical_bytes(&value)?);
        Ok(())
    }
}
