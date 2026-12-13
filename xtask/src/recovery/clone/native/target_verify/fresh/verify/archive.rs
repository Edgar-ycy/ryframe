//! 先记录意图，逐个保留原件，最后同卷移交旧锁。不得为失败代次生成正常停机证明。
use super::super::receipts;
use super::{Incident, Inputs, common, digest, directory, document, history};
use crate::Result;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) struct Closure {
    pub(crate) request: PathBuf,
    previous: Value,
    binding: Value,
    protected: Inputs,
}

impl Closure {
    pub(crate) fn load(backend: &Path, path: &Path) -> Result<Self> {
        let path = common::common_file(backend, path, "事故收口请求")?;
        let binding = document::read(&path)?;
        let proof = common::bound_file(backend, &binding, "原事故比对")?;
        if proof.file_name().and_then(|s| s.to_str()) != Some("verify.json") {
            return Err("事故收口须引用原 verify.json".into());
        }
        let protected = Inputs::open([path.clone(), proof.clone()])?;
        if document::read(&path)? != binding || common::binding(&proof)? != binding {
            return Err("事故收口请求或原证明变化".into());
        }
        let previous = document::read(&proof)?;
        validate(&previous)?;
        let request = common::bound_file(backend, &previous["incident_request"], "原事故清单")?;
        Ok(Self {
            request,
            previous,
            binding,
            protected,
        })
    }

    pub(crate) fn archive(
        self,
        backend: &Path,
        observation: &Path,
        incident: Incident,
        verified: &Value,
    ) -> Result<Value> {
        matching(&self.previous, verified)?;
        let proof = observation.join("verify.json");
        let protected = Inputs::open([proof.clone()])?;
        if document::read(&proof)? != *verified {
            return Err("事故收口的本轮证明不一致".into());
        }
        let request = common::read_bound(backend, &incident.request, "原事故清单")?;
        let runtime = directory(&incident.binding)?;
        let id = document::text(&incident.evidence["operation_id"], "启动代次")?;
        let archive = runtime.join(format!("interrupted-start-{id}"));
        let intent = json!({"status":"interrupted_api_archive_requested","operation_id":id,
            "original":self.binding,"current":common::binding(&proof)?,"archive":archive,
            "automatic_retry":false,"remote_writes":0});
        let intent_path = observation.join("archive-intent.json");
        receipts::write(&intent_path, &intent)?;
        let bound_intent = Inputs::open([intent_path.clone()])?;
        if document::read(&intent_path)? != intent {
            return Err("事故归档意图不一致".into());
        }
        incident.check(backend, &incident.binding)?;
        incident.inputs.check()?;
        self.protected.check()?;
        // Windows 保护句柄禁止改名。释放后仍独占原角色互斥，按原清单逐次核对。
        drop(incident.inputs);
        let check = || {
            incident.guard.check()?;
            self.protected.checkpoint()?;
            bound_intent.checkpoint()?;
            protected.checkpoint()
        };
        relocate(
            &runtime,
            &archive,
            id,
            &incident.prior,
            &request["files"],
            check,
        )?;
        let result = json!({"status":"interrupted_api_archived","intent":common::binding(&intent_path)?,
            "archive":archive,"operation_id":id,"normal_job_exit_proof":null,
            "remote_writes":0,"restore_qualified":false,"automatic_retry":false});
        receipts::write(&observation.join("archive.json"), &result)?;
        Ok(result)
    }
}

fn validate(value: &Value) -> Result<()> {
    if value["status"] != "interrupted_api_preimage_verified"
        || value["remote_writes"] != 0
        || value["restart_authorized"] != false
        || value["restore_qualified"] != false
        || !matches!(
            value["incident"]["kind"].as_str(),
            Some("windows-api-interrupted-start-incident" | "windows-api-preparation-incident")
        )
        || value["incident"].get("normal_job_exit_proof") != Some(&Value::Null)
        || !value["incident"]["reused_git_pids"].is_array()
        || !value["reused_git_pids_after"].is_array()
        || !value["inventory"]["observations"].is_object()
    {
        return Err("缺少原只读 API 交接事故比对证明".into());
    }
    Ok(())
}

pub(super) fn matching(before: &Value, after: &Value) -> Result<()> {
    validate(before)?;
    validate(after)?;
    let stable = |value: &Value| {
        let mut incident = value["incident"].clone();
        incident["reused_git_pids"] = Value::Null;
        json!([
            incident,
            value["incident_request"],
            value["initialized"],
            value["inventory"]["observations"]
        ])
    };
    if stable(before) != stable(after) {
        return Err("原事故比对与本轮初始化、成员或库存不同".into());
    }
    Ok(())
}

fn relocate(
    runtime: &Path,
    archive: &Path,
    id: &str,
    prior: &[String],
    files: &Value,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    let expected = history::layout(id, prior)?;
    if !cfg!(windows)
        || archive != runtime.join(format!("interrupted-start-{id}"))
        || archive.try_exists()?
    {
        return Err("事故目录已存在或平台不支持，禁止重放".into());
    }
    check()?;
    fs::create_dir(archive)?;
    let directory_id = common::device_inode_for(archive, &fs::symlink_metadata(archive)?)?;
    let mut moved = Vec::new();
    let verify = |moved: &[String]| -> Result<()> {
        check()?;
        let metadata = fs::symlink_metadata(archive)?;
        if digest::linked(&metadata)
            || !metadata.is_dir()
            || common::device_inode_for(archive, &metadata)? != directory_id
        {
            return Err("事故归档目录被替换".into());
        }
        verify_split(runtime, archive, &expected, files, moved)
    };
    for name in [
        "api.json".to_owned(),
        "api-tree.json".to_owned(),
        format!("api-{id}.log"),
        format!("api-members-{id}-ready.json"),
        format!("api-members-{id}-stopped.json"),
        "api-control.lock".to_owned(),
    ]
    .into_iter()
    .skip(if prior.len() == 1 { 3 } else { 0 })
    {
        verify(&moved)?;
        move_new(&runtime.join(&name), &archive.join(&name))?;
        moved.push(name);
    }
    verify(&moved)
}

fn verify_split(
    runtime: &Path,
    archive: &Path,
    names: &std::collections::BTreeSet<String>,
    files: &Value,
    moved: &[String],
) -> Result<()> {
    let prefix = archive
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("归档目录无效")?;
    let current = names
        .iter()
        .map(|n| {
            if moved
                .iter()
                .any(|e| n.split('/').next() == Some(e.as_str()))
            {
                format!("{prefix}/{n}")
            } else {
                n.clone()
            }
        })
        .collect();
    history::check_entries(runtime, &current, moved.is_empty().then_some(archive))?;
    for name in names {
        let entry = name.split('/').next().ok_or("事故文件无效")?;
        let root = if moved.iter().any(|e| e == entry) {
            archive
        } else {
            runtime
        };
        if name == "api-control.guard" {
            continue;
        }
        let path = root.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        if digest::linked(&metadata) || !metadata.is_file() {
            return Err("事故文件类型变化".into());
        }
        let file = digest::file(&path)?;
        if files[name.as_str()] != json!({"bytes":file.bytes,"sha256":file.sha256}) {
            return Err("事故归档期间原件变化，保留现场".into());
        }
    }
    Ok(())
}

fn move_new(from: &Path, to: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        winsafe::MoveFile(&common::windows_path(from)?, &common::windows_path(to)?)?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (from, to);
        Err("事故收口仅支持 Windows".into())
    }
}

#[test]
fn closure_rejects_fresh_proof_and_different_incident_or_inventory() {
    let original = json!({"status":"interrupted_api_preimage_verified","restart_authorized":false,"remote_writes":0,
        "restore_qualified":false,"incident":{"kind":"windows-api-interrupted-start-incident","normal_job_exit_proof":null,
        "reused_git_pids":[],"operation_id":"original"},"reused_git_pids_after":[],"inventory":{"observations":{"control":1}}});
    let mut current = original.clone();
    current["incident"]["reused_git_pids"] = json!([{"later_started":"20"}]);
    matching(&original, &current).unwrap();
    for pointer in [
        "/incident/operation_id",
        "/inventory/observations/control",
        "/status",
        "/restart_authorized",
        "/incident/normal_job_exit_proof",
    ] {
        let mut other = current.clone();
        *other.pointer_mut(pointer).unwrap() = json!("changed");
        assert!(matching(&original, &other).is_err());
    }
}

#[cfg(windows)]
#[test]
fn closure_moves_lock_last_preserves_all_bytes_and_never_replaces() -> Result<()> {
    use std::cell::Cell;
    let prev = "b".repeat(32);
    let history = [prev, "c".repeat(32)];
    for prior in [&history[..0], &history[..1], &history[..]] {
        let first = if prior.len() == 1 {
            format!("api-members-{}-ready.json", "a".repeat(32))
        } else {
            "api.json".to_owned()
        };
        for stop in [None, Some(3)] {
            let tmp = tempfile::tempdir()?;
            let runtime = tmp.path().canonicalize()?;
            let id = "a".repeat(32);
            let archive = runtime.join(format!("interrupted-start-{id}"));
            let mut files = json!({});
            fs::create_dir(runtime.join("api-control.lock"))?;
            fs::create_dir(runtime.join("artifacts"))?;
            for name in history::layout(&id, prior)? {
                let path = runtime.join(&name);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(&path, name.as_bytes())?;
                let file = digest::file(&path)?;
                files[name.as_str()] = json!({"bytes":file.bytes,"sha256":file.sha256});
            }
            let calls = Cell::new(0);
            let result = relocate(&runtime, &archive, &id, prior, &files, || {
                calls.set(calls.get() + 1);
                if Some(calls.get()) == stop {
                    return Err("模拟归档中断".into());
                }
                Ok(())
            });
            if stop.is_some() {
                assert!(result.is_err());
                assert!(runtime.join("api-control.lock").is_dir());
                assert!(archive.join(&first).is_file());
            } else {
                result?;
                assert!(archive.join("api-control.lock").is_dir());
                assert!(!runtime.join("api-control.lock").try_exists()?);
            }
            assert!(relocate(&runtime, &archive, &id, prior, &files, || Ok(())).is_err());
            assert!(move_new(&runtime.join("api-control.guard"), &archive.join(&first)).is_err());
            for name in history::layout(&id, prior)? {
                let a = runtime.join(&name);
                let b = archive.join(&name);
                assert_ne!(a.try_exists()?, b.try_exists()?);
                assert_eq!(
                    fs::read(if a.try_exists()? { a } else { b })?,
                    name.as_bytes()
                );
            }
        }
    }
    Ok(())
}
