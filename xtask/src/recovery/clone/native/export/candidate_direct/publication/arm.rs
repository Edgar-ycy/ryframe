//! ARM 首尾各做一次完整导出重建。发布和保护只共享同次重建的结果。
//! 每次仍独立读取发布账本、原 STOP、存储配置和库存，并核对全部发布字段。
use super::{HeldPayloads, Path, Published, Result, Value, read_published, read_published_using};
use crate::recovery::timing::{Phase, measure};

pub(in crate::recovery) fn open_arm_publication(
    backend: &Path,
    descriptor: &Value,
) -> Result<(Published, HeldPayloads)> {
    let mut held = None;
    let publication = measure(Phase::Export, || {
        // 在真实账本、STOP、路径和文件绑定全部通过后才允许建立保护。
        read_published_using(backend, descriptor, None, None, |export| {
            let guard = measure(Phase::ArmBind, || {
                HeldPayloads::for_restore(backend, export, true)
            })?;
            held.insert(guard).first_export()
        })
    });
    accept(publication, held, HeldPayloads::check_end)
}

fn accept<P, H>(
    publication: Result<P>,
    held: Option<H>,
    check: impl FnOnce(&H) -> Result<()>,
) -> Result<(P, H)> {
    match (publication, held) {
        (Ok(value), Some(held)) => Ok((value, held)),
        (Ok(_), None) => Err("首次完整发布未绑定源导出原件".into()),
        (Err(error), None) => Err(error),
        (Err(error), Some(held)) => combine(Err(error), check(&held)),
    }
}

pub(in crate::recovery) fn close_arm_publication(
    backend: &Path,
    full: &Published,
    held: &HeldPayloads,
) -> Result<()> {
    let result = &full.identity["result"];
    let mut observed = false;
    let end = held.finish_export(|root, original, verified| {
        observed = true;
        let current = measure(Phase::Export, || {
            read_published_using(backend, result, None, None, |export| {
                require_same(root, original, backend, export)?;
                Ok(verified)
            })
        })?;
        compare(full, &current)
    });
    // 原件重建先失败时仍执行原独立发布终检，包括实时 STOP 核对。
    if !observed {
        return combine(
            end,
            read_published(backend, result).and_then(|current| compare(full, &current)),
        );
    }
    end
}

fn compare(full: &Published, current: &Published) -> Result<()> {
    if full != current {
        return Err("后继 ARM 发布投影与首次完整核验不同".into());
    }
    Ok(())
}

fn require_same(root: &Path, original: &Value, backend: &Path, export: &Value) -> Result<()> {
    if root.as_os_str() != backend.as_os_str() || original != export {
        return Err("ARM 完整发布与受保护的导出原件不一致".into());
    }
    Ok(())
}

fn combine<T>(value: Result<T>, end: Result<()>) -> Result<T> {
    match (value, end) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(end)) => Err(format!("{error}；完整发布终检也失败：{end}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arm_boundary_only_accepts_the_same_root_and_complete_export() {
        let root = Path::new("backend");
        let original = json!({"path":"run/export.json","bytes":44,"sha256":"a".repeat(64)});
        require_same(root, &original, root, &original).unwrap();
        assert!(require_same(root, &original, Path::new("sibling"), &original).is_err());
        for field in ["path", "bytes", "sha256"] {
            let mut drift = original.clone();
            drift[field] = Value::Null;
            assert!(require_same(root, &original, root, &drift).is_err());
        }
    }

    #[test]
    fn arm_boundary_keeps_primary_and_terminal_errors_even_after_capture() {
        let result = accept::<(), _>(Err("publication".into()), Some(7), |guard| {
            assert_eq!(*guard, 7);
            Err("protection".into())
        });
        let message = result.unwrap_err().to_string();
        assert!(message.contains("publication") && message.contains("protection"));
        assert!(accept(Ok(1), None::<u32>, |_| panic!()).is_err());
        assert_eq!(accept(Ok(1), Some(7), |_| panic!()).unwrap(), (1, 7));
    }
}
