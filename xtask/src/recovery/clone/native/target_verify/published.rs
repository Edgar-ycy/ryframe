//! 重读完整初始化历史；持锁模式只接受保护同一目标的真实 Generation。
use std::{fs, io::ErrorKind, path::Path};

use serde_json::{Value, json};

#[cfg(windows)]
use super::resume_baseline::HeldPrepareHistory;
use super::{
    super::digest, binding_request, evidence_model::*, evidence_protocol::inventory_history, guard,
    proof, resume_baseline::HistorySource,
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
};

pub(in crate::recovery::clone::native) use super::fresh::successor::IndependentSuccessor;

mod failure;
#[cfg(windows)]
pub(in crate::recovery) mod held_tree;
pub(super) mod tree;

pub(crate) fn request_binding(backend: &Path, request: &Value) -> Result<Value> {
    binding_request::validate(backend, request, &Value::Null)
}

fn unlocked(target: &Path) -> Result<()> {
    match fs::symlink_metadata(target.join("initialize.lock")) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err("初始化历史仍有 initialize.lock；本入口不支持持锁 checkpoint".into()),
    }
}

pub(crate) fn unlocked_history(backend: &Path, filename: &Path) -> Result<(Value, Value)> {
    observe_unlocked_history(backend, filename, |initialized, request| {
        Ok((initialized, request))
    })
}

pub(super) fn registered_history(
    backend: &Path,
    filename: &Path,
    successor: Option<&super::fresh::successor::Admission>,
) -> Result<(Value, Value)> {
    match successor {
        Some(proof) => history(
            backend,
            filename,
            None,
            HistorySource::Successor(proof),
            #[cfg(windows)]
            None,
            |value, request| Ok((value, request)),
        ),
        None => unlocked_history(backend, filename),
    }
}

pub(crate) fn owned_history(
    backend: &Path,
    filename: &Path,
    owner: &guard::Generation,
) -> Result<(Value, Value)> {
    history(
        backend,
        filename,
        Some(owner),
        HistorySource::Original(None),
        #[cfg(windows)]
        None,
        |initialized, request| Ok((initialized, request)),
    )
}

#[cfg(windows)]
pub(in crate::recovery::clone::native) fn open_prepare_history(
    backend: &Path,
    filename: &Path,
    owner: &guard::Generation,
    storage: &Path,
) -> Result<((Value, Value), Option<HeldPrepareHistory>)> {
    let target = filename.parent().ok_or("初始化历史缺少目标目录")?;
    check(
        filename == target.join("initialized.json"),
        "初始化历史必须读取固定 initialized.json",
    )?;
    owner.protects(target)?;
    let request = read(backend, &target.join("request.json"))?;
    let held = HeldPrepareHistory::open(backend, target, &request, storage)?;
    owner.protects(target)?;
    let validated = match &held {
        Some(history) => {
            owned_prepare_with_held_originals(backend, filename, owner, storage, Some(history))?
        }
        None => owned_history(backend, filename, owner)?,
    };
    Ok((validated, held))
}

#[cfg(windows)]
pub(in crate::recovery::clone::native) fn owned_prepare_with_held_originals(
    backend: &Path,
    filename: &Path,
    owner: &guard::Generation,
    storage: &Path,
    held: Option<&HeldPrepareHistory>,
) -> Result<(Value, Value)> {
    let source = held.map_or(HistorySource::Original(Some(storage)), |history| {
        HistorySource::Held { storage, history }
    });
    history(
        backend,
        filename,
        Some(owner),
        source,
        None,
        |initialized, request| Ok((initialized, request)),
    )
}

/// 已发布来源只消费原阶段事实；当前树用于防漂移，不补称历史全树封存。
pub(crate) fn evidence_history(
    backend: &Path,
    filename: &Path,
    owner: Option<&guard::Generation>,
) -> Result<(Value, Value)> {
    let target = filename.parent().ok_or("初始化历史缺少目标目录")?;
    validate_local_test_path(target, backend, LocalTestPathKind::ExistingDirectory)?;
    check(
        filename == target.join("initialized.json"),
        "初始化历史路径无效",
    )?;
    protection(target, owner)?;
    let (filename, registration) = tree::registered(backend, filename)?;
    let target = filename.parent().ok_or("登记初始化历史缺少目标目录")?;
    protection(target, owner)?;
    let before = super::tree::protected_snapshot(backend, target, owner)?;
    let inputs = guard::Inputs::open(super::tree::files(target, &before)?)?;
    let resolved = failure::resolved(backend, target, owner)?;
    let initialized = read(backend, &filename)?;
    let prepared = read(backend, &target.join("prepare.json"))?;
    let request = read(backend, &bound(backend, &prepared["request"])?)?;
    initialization(
        backend,
        target,
        &initialized,
        &prepared,
        &request,
        owner,
        || {
            inventory_history::verify(
                backend,
                target,
                &inventory_input(&initialized, &request, resolved),
            )
            .map(drop)
        },
    )?;
    if super::tree::protected_snapshot(backend, target, owner)? != before {
        return Err("已发布 seed 初始化内容或当前文件树在核验期间变化".into());
    }
    inputs.check()?;
    registration.check()?;
    protection(target, owner)?;
    Ok((initialized, request))
}

pub(super) fn unresolved(backend: &Path, target: &Path) -> bool {
    failure::resolved(backend, target, None).is_err()
}

fn protection(target: &Path, owner: Option<&guard::Generation>) -> Result<()> {
    match owner {
        Some(owner) => owner.protects(target),
        None => unlocked(target),
    }
}

pub(in crate::recovery) fn observe_unlocked_history<T>(
    backend: &Path,
    filename: &Path,
    observe: impl FnOnce(Value, Value) -> Result<T>,
) -> Result<T> {
    history(
        backend,
        filename,
        None,
        HistorySource::Original(None),
        #[cfg(windows)]
        None,
        observe,
    )
}

pub(in crate::recovery) fn observe_arm_history<T>(
    backend: &Path,
    filename: &Path,
    #[cfg(windows)] held: Option<&held_tree::HeldTree>,
    observe: impl FnOnce(Value, Value) -> Result<T>,
) -> Result<T> {
    #[cfg(windows)]
    if let Some(tree) = held {
        return history(
            backend,
            filename,
            None,
            tree.history_source(),
            Some(tree),
            observe,
        );
    }
    observe_unlocked_history(backend, filename, observe)
}

pub(super) fn observe_successor_arm_history<T>(
    backend: &Path,
    filename: &Path,
    proof: &super::fresh::successor::Admission,
    observe: impl FnOnce(Value, Value) -> Result<T>,
) -> Result<T> {
    history(
        backend,
        filename,
        None,
        HistorySource::Successor(proof),
        #[cfg(windows)]
        None,
        observe,
    )
}

fn history<T>(
    backend: &Path,
    filename: &Path,
    owner: Option<&guard::Generation>,
    source: HistorySource<'_>,
    #[cfg(windows)] held: Option<&held_tree::HeldTree>,
    observe: impl FnOnce(Value, Value) -> Result<T>,
) -> Result<T> {
    let target = filename.parent().ok_or("初始化历史缺少目标目录")?;
    validate_local_test_path(target, backend, LocalTestPathKind::ExistingDirectory)?;
    check(
        filename == target.join("initialized.json"),
        "初始化历史必须读取固定 initialized.json",
    )?;
    protection(target, owner)?;
    let (filename, registration) = tree::registered(backend, filename)?;
    let target = filename.parent().ok_or("登记初始化历史缺少目标目录")?;
    protection(target, owner)?;
    let snapshot = || {
        tree::initialized_snapshot(
            backend,
            target,
            owner,
            source,
            #[cfg(windows)]
            held,
        )
    };
    let before = snapshot()?;
    let open = || guard::Inputs::open(super::tree::files(target, &before.files)?);
    #[cfg(windows)]
    let inputs = if held.is_some() { None } else { Some(open()?) };
    #[cfg(not(windows))]
    let inputs = open()?;
    let resumed = failure::resolved(backend, target, owner)?;
    let initialized = read(backend, &filename)?;
    let prepared = read(backend, &target.join("prepare.json"))?;
    let request = read(backend, &bound(backend, &prepared["request"])?)?;
    if let HistorySource::Successor(proof) = source {
        proof.review(backend, &request)?;
    } else {
        request_binding(backend, &request)?;
    }
    initialization(
        backend,
        target,
        &initialized,
        &prepared,
        &request,
        owner,
        || {
            let input = inventory_input(&initialized, &request, resumed);
            #[cfg(windows)]
            if let Some(tree) = held {
                return tree.verify_inventory(backend, target, &input);
            }
            inventory_history::verify(backend, target, &input).map(drop)
        },
    )?;
    let observed = observe(initialized, request);
    let checked = (|| {
        #[cfg(windows)]
        if let Some(inputs) = inputs {
            inputs.check()?;
        } else {
            held.ok_or("缺少独立恢复目标原件")?.checkpoint(target)?;
        }
        #[cfg(not(windows))]
        inputs.check()?;
        registration.check()?;
        protection(target, owner)?;
        check(snapshot()? == before, "初始化历史读取期间文件树或绑定变化")?;
        protection(target, owner)?;
        Ok(())
    })();
    super::execution::combine(observed, checked)
}

fn initialization(
    backend: &Path,
    target: &Path,
    initialized: &Value,
    prepared: &Value,
    request: &Value,
    owner: Option<&guard::Generation>,
    verify_inventory: impl FnOnce() -> Result<()>,
) -> Result<()> {
    check(
        initialized["status"] == "fresh_target_initialized"
            && initialized["controlled_generation_never_started"] == true
            && initialized["prepare_sha256"]
                == binding(backend, &target.join("prepare.json"))?["sha256"]
            && read(backend, &target.join("initialized-candidate.json"))? == *initialized
            && read(backend, &target.join("request.json"))? == *request
            && initialized["history"] == proof::history(backend, target)?
            && initialized["generation"] == prepared["generation"]
            && prepared["request_sha256"] == digest::plan_hash(request)?
            && initialized["id"] == request["id"]
            && initialized["scope_id"] == request["target"]["scope_id"],
        "初始化历史候选、请求、代次或未启动声明不一致",
    )?;
    crate::recovery::timing::measure(crate::recovery::timing::Phase::Inventory, verify_inventory)?;
    check(
        super::evidence_reset::history(
            backend,
            target,
            request,
            &initialized["generation"],
            owner,
        )?["completed"]
            == initialized["reset"],
        "初始化历史 reset 完成证据变化",
    )
}

fn inventory_input(initialized: &Value, request: &Value, resumed: bool) -> Value {
    json!({
        "initial":initialized["inventory"], "request":request,
        "resumed":resumed,"inventory_directory":null
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn held_arm_history_preserves_projection_and_detects_new_members_on_exit() {
        let fixture = crate::published_target_fixture::complete();
        let filename = fixture.target.join("initialized.json");
        let original = unlocked_history(&fixture.backend, &filename).unwrap();
        let held = held_tree::HeldTree::open(&fixture.backend, &fixture.target).unwrap();
        let observed =
            observe_arm_history(&fixture.backend, &filename, Some(&held), |init, request| {
                Ok((init, request))
            })
            .unwrap();
        assert_eq!(observed, original);
        held.check_end(&fixture.backend).unwrap();
        let added = fixture.target.join("late-directory");
        let result = observe_arm_history(&fixture.backend, &filename, Some(&held), |_, _| {
            fs::create_dir(&added)?;
            Ok(())
        });
        assert!(added.is_dir());
        assert!(result.is_err());
        assert!(held.check_end(&fixture.backend).is_err());
    }

    #[test]
    fn published_history_rejects_directory_added_during_observation() {
        let fixture = crate::published_target_fixture::complete();
        let filename = fixture.target.join("initialized.json");
        let added = fixture.target.join("late-directory");
        let error = observe_unlocked_history(&fixture.backend, &filename, |_, _| {
            fs::create_dir(&added)?;
            Ok(())
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("文件树"), "{error}");
        assert!(added.is_dir());
    }
}
