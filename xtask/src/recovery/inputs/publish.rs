use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::Value;

use super::document;
use crate::{
    Result,
    recovery::{
        fixture_control::successor::arm_input::with_arm_reads,
        runtime::dataset_authority::reads::Window,
    },
};

// 只有当前命令的创建闭包能给重建函数传入此借用，不能从已发布目标或外部参数构造。
pub(super) struct ArmPublication {
    _private: (),
}

pub(super) fn project<T>(
    publication: Option<&ArmPublication>,
    rebuild: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let window = Window::direct()?;
    let result = match publication {
        Some(_) => rebuild(),
        None => with_arm_reads(rebuild),
    };
    window.finish(result)
}

#[cfg(windows)]
pub(super) fn arm_plan(
    backend: &Path,
    operation: &str,
    target: &Path,
    build: impl Fn(&ArmPublication) -> Result<Value>,
) -> Result<()> {
    let value = arm_value(backend, target, build)?;
    print_summary(operation, true, &value)
}

#[cfg(any(windows, test))]
fn arm_value(
    backend: &Path,
    target: &Path,
    build: impl Fn(&ArmPublication) -> Result<Value>,
) -> Result<Value> {
    use crate::{
        local_test_path::{LocalTestPathKind, validate_local_test_path},
        recovery::clone::native::target_verify::guard::Inputs,
    };

    // 不跨工作锁。三次构建各自关闭读取窗口，静态 ARM 原件在这一次命令退出时完整终检。
    let (value, pending, held) = with_arm_reads(|| {
        let scope = ArmPublication { _private: () };
        let value = build(&scope)?;
        validate_local_test_path(target, backend, LocalTestPathKind::OutputFile)?;
        let pending = publish_and_close(target, &value, || Ok(build(&scope)? == value))?;
        // 发布器已清除 pending；在外层终检期间固定正式文件的身份和内容。
        let held = Inputs::open([target.to_owned()])?;
        Ok((value, pending, held))
    })?;
    held.check()?;
    verify_seal(
        target,
        &pending,
        &value,
        &document::canonical_bytes(&value)?,
    )?;
    Ok(value)
}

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
    print_summary(operation, output.is_some(), value)
}

fn print_summary(operation: &str, written: bool, value: &Value) -> Result<()> {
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
    unchanged: impl FnMut() -> Result<bool>,
) -> Result<()> {
    publish_and_close(target, value, unchanged).map(drop)
}

fn publish_and_close(
    target: &Path,
    value: &Value,
    mut unchanged: impl FnMut() -> Result<bool>,
) -> Result<PathBuf> {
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
    verify_seal(target, &pending, value, &content)?;
    Ok(pending)
}

fn verify_seal(target: &Path, pending: &Path, value: &Value, content: &[u8]) -> Result<()> {
    document::verify_published(target, value, content)?;
    let metadata = fs::symlink_metadata(target)?;
    if crate::recovery::clone::native::resources::common::link_count_for(target, &metadata)? != 1 {
        return Err("正式恢复输入仍存在额外硬链接；保留文件且禁止重放".into());
    }
    match fs::symlink_metadata(pending) {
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

    fn publication_root() -> Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join(".local-tests"))?;
        Ok(root)
    }

    #[test]
    fn arm_publication_equivalent_bytes_keep_three_distinct_direct_windows() -> Result<()> {
        use crate::recovery::runtime::dataset_authority::reads;

        let root = publication_root()?;
        let target = root.path().join(".local-tests/product.json");
        let reference = json!({"plan":"base","nested":{"value":12}});
        let observed = std::cell::RefCell::new(Vec::new());
        let expected = project(None, || Ok(reference.clone()))?;
        let actual = arm_value(root.path(), &target, |scope| {
            assert!(!reads::is_active());
            project(Some(scope), || {
                assert!(reads::is_active());
                #[cfg(windows)]
                assert!(with_arm_reads(|| Ok(())).is_err());
                observed.borrow_mut().push(target.try_exists()?);
                Ok(reference.clone())
            })
        })?;
        assert_eq!(actual, expected);
        assert_eq!(*observed.borrow(), [false, false, true]);
        assert_eq!(fs::read(&target)?, document::canonical_bytes(&expected)?);
        assert_eq!(fs::read_dir(target.parent().unwrap())?.count(), 1);
        assert!(!reads::is_active());
        with_arm_reads(|| Ok(()))?;
        assert!(arm_value(root.path(), &target, |_| Ok(json!({"plan":"next"}))).is_err());
        assert_eq!(fs::read(target)?, document::canonical_bytes(&expected)?);
        Ok(())
    }

    #[test]
    fn arm_publication_drift_and_failed_rebuild_never_replay_or_confirm() -> Result<()> {
        for (at, fails) in [(1, true), (2, false), (2, true), (3, false), (3, true)] {
            let root = publication_root()?;
            let target = root.path().join(".local-tests/reference.json");
            let calls = std::cell::Cell::new(0);
            let error = arm_value(root.path(), &target, |scope| {
                project(Some(scope), || {
                    calls.set(calls.get() + 1);
                    if calls.get() == at && fails {
                        return Err("原动态核验失败".into());
                    }
                    Ok(json!({"changed":calls.get() == at}))
                })
            })
            .unwrap_err();
            assert_eq!(calls.get(), at);
            assert!(error.to_string().contains(if fails {
                "原动态核验失败"
            } else {
                "发生变化"
            }));
            assert_eq!(target.try_exists()?, at == 3);
            assert_eq!(
                fs::read_dir(target.parent().unwrap())?.count(),
                usize::from(at == 3)
            );
            if at == 3 {
                assert_eq!(
                    fs::read(&target)?,
                    document::canonical_bytes(&json!({"changed":false}))?
                );
            }
            with_arm_reads(|| Ok(()))?;
            assert!(!crate::recovery::runtime::dataset_authority::reads::is_active());
        }
        Ok(())
    }

    #[test]
    fn arm_publication_terminal_seal_rejects_pending_reappearance_or_reencoded_output() -> Result<()>
    {
        let root = publication_root()?;
        let target = root.path().join(".local-tests/reference.json");
        let value = json!({"reference":"original"});
        let bytes = document::canonical_bytes(&value)?;
        let pending = publish_and_close(&target, &value, || Ok(true))?;
        verify_seal(&target, &pending, &value, &bytes)?;
        fs::write(&pending, &bytes)?;
        assert!(verify_seal(&target, &pending, &value, &bytes).is_err());
        assert_eq!(fs::read(&pending)?, bytes);
        fs::remove_file(&pending)?;
        fs::write(&target, serde_json::to_vec(&value)?)?;
        assert!(verify_seal(&target, &pending, &value, &bytes).is_err());
        Ok(())
    }
}
