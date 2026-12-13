//! 按绑定链逐级核对已归档的启动和准备事故，不接受额外控制历史。
use super::{common, document, expected_files};
use crate::Result;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

pub(super) fn previous(backend: &Path, runtime: &Path, data: &Value) -> Result<Vec<String>> {
    let mut keys = vec!["format_version", "operation_id", "initialized", "files"];
    if matches!(data["format_version"].as_u64(), Some(2 | 3)) {
        keys.push("previous_archive");
    }
    document::exact(data, &keys, "事故请求")?;
    let version = match data["format_version"].as_u64() {
        Some(1) => return Ok(Vec::new()),
        Some(v @ (2 | 3)) => v,
        _ => return Err("事故请求版本无效".into()),
    };
    let archive = common::read_bound(backend, &data["previous_archive"], "原事故归档")?;
    let id = document::text(&archive["operation_id"], "原归档代次")?;
    let expected_kind = if version == 2 {
        "windows-api-interrupted-start-incident"
    } else {
        "windows-api-preparation-incident"
    };
    let directory = runtime.join(format!("interrupted-start-{id}"));
    let intent = common::read_bound(backend, &archive["intent"], "原事故意图")?;
    let verified = common::read_bound(backend, &intent["current"], "原事故比对")?;
    let manifest = common::read_bound(backend, &verified["incident_request"], "原事故请求")?;
    super::archive::matching(
        &common::read_bound(backend, &intent["original"], "原事故首次比对")?,
        &verified,
    )?;
    if archive["remote_writes"] != 0
        || archive["automatic_retry"] != false
        || archive["restore_qualified"] != false
        || intent["remote_writes"] != 0
        || intent["automatic_retry"] != false
        || verified["incident"]["kind"] != expected_kind
        || archive["status"] != "interrupted_api_archived"
        || archive["archive"] != serde_json::json!(directory)
        || archive.get("normal_job_exit_proof") != Some(&Value::Null)
        || intent["status"] != "interrupted_api_archive_requested"
        || intent["archive"] != archive["archive"]
        || intent["operation_id"] != id
        || verified["incident"]["operation_id"] != id
        || verified["status"] != "interrupted_api_preimage_verified"
        || verified["initialized"] != data["initialized"]
        || manifest["operation_id"] != id
        || manifest["format_version"] != version - 1
        || manifest["initialized"] != data["initialized"]
        || data["operation_id"] == id
    {
        return Err("准备事故未绑定同一初始化及前代完整收口".into());
    }
    // 版本逐级递减，至多读取两次历史，拒绝自引用和跳代。
    let mut prior = previous(backend, runtime, &manifest)?;
    let original = layout(id, &prior)?;
    if manifest["files"].as_object().map(|m| m.len()) != Some(original.len()) {
        return Err("历史文件清单数量不符".into());
    }
    for name in original {
        let key = archived(&name, id);
        if !manifest["files"][name.as_str()].is_object()
            || manifest["files"][name.as_str()] != data["files"][key.as_str()]
        {
            return Err("准备事故原件与前代归档不符".into());
        }
    }
    prior.push(id.to_owned());
    Ok(prior)
}

fn archived(name: &str, id: &str) -> String {
    if name.starts_with("api") && name != "api-control.guard" {
        format!("interrupted-start-{id}/{name}")
    } else {
        name.to_owned()
    }
}

pub(super) fn layout(id: &str, prior: &[String]) -> Result<BTreeSet<String>> {
    let original = expected_files(id)?;
    let old = match prior {
        [] => return Ok(original),
        [first] => first,
        [first, second] => {
            if id == first || id == second {
                return Err("禁止重用历史代次".into());
            }
            let mut names: BTreeSet<_> = layout(second, &prior[..1])?
                .iter()
                .map(|n| archived(n, second))
                .collect();
            names.extend(original);
            names.insert("api-control.lock/preparation-failed.json".into());
            return Ok(names);
        }
        _ => return Err("未识别的启动事故历史".into()),
    };
    if id == old {
        return Err("准备事故不能复用原代次".into());
    }
    let mut names: BTreeSet<_> = expected_files(old)?
        .iter()
        .map(|name| archived(name, old))
        .collect();
    names.extend(
        original
            .into_iter()
            .filter(|name| name.starts_with("api-members-")),
    );
    for name in ["owner", "request", "preparation-failed"] {
        names.insert(format!("api-control.lock/{name}.json"));
    }
    Ok(names)
}

#[test]
fn preparation_layout_preserves_prior_lock_and_rejects_same_generation() {
    let id = "a".repeat(32);
    let old = "b".repeat(32);
    let names = layout(&id, std::slice::from_ref(&old)).unwrap();
    assert_eq!(names.len(), 26);
    let second = "c".repeat(32);
    let history = [old.clone(), second.clone()];
    let ready = layout(&id, &history).unwrap();
    assert_eq!(ready.len(), 37);
    assert!(
        ready.contains("api-control.lock/preparation-failed.json") && ready.contains("api.json")
    );
    assert!(ready.contains(&format!(
        "interrupted-start-{second}/api-control.lock/preparation-failed.json"
    )));
    assert!(layout(&old, &history).is_err() && layout(&second, &history).is_err());
    assert!(layout(&id, &[old.clone(), old.clone()]).is_err());
    assert!(names.contains(&format!(
        "interrupted-start-{old}/api-control.lock/progress.json"
    )));
    assert!(!names.contains("api.json") && !names.contains("api-control.lock/candidate.json"));
    assert!(layout(&id, std::slice::from_ref(&id)).is_err());
}

pub(super) fn check_entries(
    root: &Path,
    names: &BTreeSet<String>,
    empty: Option<&Path>,
) -> Result<()> {
    use std::{collections::BTreeMap, ffi::OsString, fs, path::PathBuf};
    let mut dirs = BTreeMap::<PathBuf, BTreeSet<OsString>>::new();
    if let Some(path) = empty {
        dirs.entry(path.to_owned()).or_default();
    }
    for path in names
        .iter()
        .map(|name| root.join(name))
        .chain(empty.map(Path::to_owned))
    {
        let mut child = path.as_path();
        while child != root {
            let parent = child.parent().ok_or("事故路径无效")?;
            dirs.entry(parent.to_owned())
                .or_default()
                .insert(child.file_name().ok_or("事故原件无名")?.to_owned());
            child = parent;
        }
    }
    for (dir, expected) in &dirs {
        let meta = fs::symlink_metadata(dir)?;
        if super::digest::linked(&meta) || !meta.is_dir() {
            return Err("事故目录被替换".into());
        }
        let actual = fs::read_dir(dir)?
            .map(|item| item.map(|e| e.file_name()))
            .collect::<std::io::Result<BTreeSet<_>>>()?;
        if &actual != expected {
            return Err("事故目录缺失原件或已有其他操作".into());
        }
        for entry in actual {
            let path = dir.join(entry);
            let meta = fs::symlink_metadata(&path)?;
            if super::digest::linked(&meta)
                || if dirs.contains_key(&path) {
                    !meta.is_dir()
                } else {
                    !meta.is_file()
                }
            {
                return Err("事故目录拒绝链接或未知类型".into());
            }
        }
    }
    Ok(())
}
