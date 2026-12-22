//! 原导出事故的独立 RustFS 后继，不修改服务和导出两份旧账本。
use super::*;
use crate::recovery::fixture_control::services::history;
use sha2::{Digest, Sha256};

pub(in super::super) const KIND: &str = "candidate-export-rustfs-successor";

fn roots(run: &Path) -> Result<(&Path, &Path)> {
    let export = run.parent().ok_or("后继缺少原导出目录")?;
    let seed = export.parent().ok_or("后继缺少原服务目录")?;
    check(
        run == seed.join("candidate-source-export/rustfs-successor")
            && seed.file_name().is_some_and(|name| name == "service-run"),
        "导出后继不在原服务的唯一指定目录",
    )?;
    Ok((seed, export))
}

fn contract(service: &Value, original: &Value, attempt: &Value) -> Result<()> {
    document::exact(
        service,
        &[
            "format_version",
            "kind",
            "service_manifest",
            "incident",
            "scope_id",
            "review",
            "bootstrap",
        ],
        "导出后继清单",
    )?;
    let sources = &attempt["sources"];
    check(
        service["format_version"] == 1
            && service["kind"] == KIND
            && ["review", "bootstrap", "scope_id"]
                .iter()
                .all(|key| service[*key] == original[*key])
            && attempt["number"] == 1
            && attempt["stage"] == "storage-target"
            && attempt["mode"] == "export-successor"
            && ["review", "bootstrap", "incident", "service_manifest"]
                .iter()
                .all(|key| sources[*key] == service[*key]),
        "后继清单、审阅、环境或授权阶段不同于原登记",
    )
}

pub(in super::super) fn originals(
    backend: &Path,
    run: &Path,
    service: &Value,
    attempt: &Value,
    request: &Value,
) -> Result<Vec<PathBuf>> {
    let (seed, export) = roots(run)?;
    let current = state::load(run, true)?;
    let service_path = seed.join("manifest.json");
    let incident_path = run.join("incident.json");
    let request_path = run.join("rustfs/request.json");
    check(
        state::attempts(&current)? == std::slice::from_ref(attempt)
            && current["manifest"] == state::manifest_binding(run)?
            && common::bound_file(backend, &service["service_manifest"], "原服务清单")?
                == service_path
            && common::bound_file(backend, &service["incident"], "封口事故")? == incident_path
            && common::bound_file(backend, &attempt["sources"]["request"], "后继请求")?
                == request_path,
        "后继必须唯一且绑定原服务清单、事故和本次请求",
    )?;
    let original = document::read(&service_path)?;
    history::validate_manifest(&original)?;
    contract(service, &original, attempt)?;
    let review = common::read_bound(backend, &original["review"], "原服务审阅")?;
    check(
        Path::new(document::text(&review["future_root"], "原审阅服务根")?).join("service-run")
            == seed,
        "导出后继离开原审阅服务目录",
    )?;
    let incident = document::read(&incident_path)?;
    document::exact(&incident, &["record", "observation"], "后继封口事故")?;
    let record = &incident["record"];
    let intent_path = seed.join("candidate-source-export.intent.json");
    let failure_path = export.join("failure-0001.json");
    let state_path = export.join("state.json");
    check(
        incident["observation"].is_object()
            && common::bound_file(backend, &record["intent"], "原导出意图")? == intent_path
            && common::bound_file(backend, &record["failure"], "原导出失败")? == failure_path
            && common::bound_file(backend, &record["state"], "原导出状态")? == state_path,
        "事故未绑定原导出意图、失败和状态",
    )?;
    let intent = document::read(&intent_path)?;
    let seed_state = seed.join("state.json");
    let original_request = seed.join("rustfs/request.json");
    let initial = state::load(seed, true)?;
    let entries = state::attempts(&initial)?;
    check(
        intent["kind"] == "restore-candidate-direct-export-intent"
            && intent["attempt"] == 1
            && intent["snapshot"]["seed_manifest"] == service["service_manifest"]
            && intent["snapshot"]["storage_state"] == common::binding(&seed_state)?
            && entries.len() == history::INITIAL.len()
            && entries
                .iter()
                .zip(history::INITIAL)
                .all(|(entry, (stage, mode))| {
                    entry["stage"] == stage && entry["mode"] == mode && entry["status"] == "passed"
                })
            && entries[0]["sources"]["request"] == common::binding(&original_request)?
            && document::read(&original_request)? == *request,
        "原服务状态或 RustFS 首代请求与冻结导出不符",
    )?;
    let export_manifest = export.join("manifest.json");
    let controller = state::controller_path(export, 1);
    check(
        document::read(&export_manifest)?
            == json!({"format_version":1,
            "kind":"restore-candidate-direct-export-ledger","intent":record["intent"],
            "seed_manifest":service["service_manifest"],"remote_writes":0}),
        "导出账本没有绑定原意图和服务清单",
    )?;
    failure(
        &state::load(export, true)?,
        &document::read(&failure_path)?,
        &common::binding(&controller)?,
    )?;
    Ok(vec![
        service_path,
        incident_path,
        intent_path,
        failure_path,
        state_path,
        seed_state,
        original_request,
        export_manifest,
        controller,
    ])
}

fn failure(state: &Value, failure: &Value, controller: &Value) -> Result<()> {
    let [entry] = state::attempts(state)? else {
        return Err("原导出必须只有一次失败执行".into());
    };
    check(
        entry["number"] == 1
            && entry["stage"] == "export"
            && entry["mode"] == "candidate-direct-source"
            && entry["status"] == "failed"
            && entry["error_type"] == "StageError"
            && entry["result"].is_null()
            && entry["finished_at"].is_string()
            && *failure
                == json!({"format_version":2,"kind":"devex-stage-failure","attempt":1,
                "stage":"export","mode":"candidate-direct-source","error_type":"StageError",
                "operation_id":"clone.export.candidate-direct-source","controller":controller}),
        "导出后继只接受原未发布失败与对应控制器收据",
    )
}

// 历史读取按 RunLock 的原始编码重建导出锁描述符，不要求锁文件仍在。
pub(in super::super) fn owner_binding(run: &Path, owner: &Value) -> Result<Value> {
    let (_, export) = roots(run)?;
    parent_binding(run, export, owner)
}

pub(in crate::recovery::fixture_control::services::storage) fn parent_binding(
    run: &Path,
    export: &Path,
    owner: &Value,
) -> Result<Value> {
    check(
        owner["manifest_sha256"] == state::manifest_binding(run)?["sha256"],
        "后继锁未绑定本次清单",
    )?;
    let original = json!({"format_version":1,"identity":owner["identity"],
        "directory":manifest::path_text(export, "原导出目录")?,
        "manifest_sha256":state::manifest_binding(export)?["sha256"]});
    let mut bytes = serde_json::to_vec_pretty(&original)?;
    bytes.push(b'\n');
    manifest::binding(
        &export.join("run.lock/owner.json"),
        &digest::FileDigest {
            bytes: u64::try_from(bytes.len())?,
            sha256: hex::encode(Sha256::digest(bytes)),
        },
    )
}

pub(super) fn locked(run: &Path, owner: &Value) -> Result<PathBuf> {
    let (_, export) = roots(run)?;
    let (binding, original) = lock::owner_observation(export)?.ok_or("原导出运行锁缺失")?;
    check(
        original["identity"] == owner["identity"] && binding == owner_binding(run, owner)?,
        "原导出和后继必须由同一控制器持锁",
    )?;
    Ok(export.join("run.lock/owner.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successor_is_confined_to_the_original_scope_and_incident() -> Result<()> {
        let run = Path::new("service-run/candidate-source-export/rustfs-successor");
        roots(run)?;
        for other in [
            "service-run/rustfs-successor",
            "service-run/candidate-source-export/other",
            "other/candidate-source-export/rustfs-successor",
        ] {
            assert!(roots(Path::new(other)).is_err());
        }
        let original = json!({"review":"r","bootstrap":"b","scope_id":"s"});
        let service = json!({"format_version":1,"kind":KIND,"scope_id":"s","review":"r",
            "bootstrap":"b","incident":"i","service_manifest":"m"});
        let attempt = json!({"number":1,"stage":"storage-target","mode":"export-successor",
            "sources":{"review":"r","bootstrap":"b","incident":"i","service_manifest":"m"}});
        contract(&service, &original, &attempt)?;
        for key in [
            "scope_id",
            "bootstrap",
            "review",
            "data_directory_was_empty",
        ] {
            let mut wrong = service.clone();
            wrong[key] = json!("other");
            assert!(contract(&wrong, &original, &attempt).is_err());
        }
        for key in ["review", "bootstrap", "incident", "service_manifest"] {
            let mut wrong = attempt.clone();
            wrong["sources"][key] = json!("other");
            assert!(contract(&service, &original, &wrong).is_err());
        }
        for (key, value) in [
            ("number", json!(2)),
            ("mode", json!("initial")),
            ("stage", json!("fixture-services")),
        ] {
            let mut wrong = attempt.clone();
            wrong[key] = value;
            assert!(contract(&service, &original, &wrong).is_err());
        }
        Ok(())
    }

    #[test]
    fn successor_rejects_published_or_foreign_failure() -> Result<()> {
        let mut state = json!({"attempts":[{"number":1,"stage":"export","mode":"candidate-direct-source",
            "status":"failed","result":null,"finished_at":"end","error_type":"StageError"}]});
        let receipt = json!({"format_version":2,"kind":"devex-stage-failure","attempt":1,
            "stage":"export","mode":"candidate-direct-source","error_type":"StageError",
            "operation_id":"clone.export.candidate-direct-source","controller":"original"});
        failure(&state, &receipt, &json!("original"))?;
        assert!(failure(&state, &receipt, &json!("foreign")).is_err());
        state["attempts"][0]["result"] = json!("published");
        assert!(failure(&state, &receipt, &json!("original")).is_err());
        Ok(())
    }
}
