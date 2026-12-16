//! 正式候选沿用首代请求，区分初始化时的导出存储和当前受管后继。
use super::super::{
    cache::binding::source::relationship,
    export::candidate_direct,
    lifecycle::{lock::owner_observation, state},
    resources::common,
};
use super::{fresh::selection::Selected, resume_runtime::storage_projection};
use crate::Result;
use serde_json::{Value, json};
use std::path::Path;

fn dual_request(request: &Value) -> bool {
    request["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
}

pub(in crate::recovery) fn select(
    backend: &Path,
    run: &Path,
    request: &Value,
    live: bool,
) -> Result<Option<Selected>> {
    if live || dual_request(request) {
        return Ok(select_current(backend, run, request, live)?.map(|(selected, _)| selected));
    }
    export_storage(backend, run, request, false, None)
}

/// 即使不观察现场，当前期望代次也必须从原账本重建，不能借用调用方传入的值。
pub(in crate::recovery) fn select_current(
    backend: &Path,
    run: &Path,
    request: &Value,
    live: bool,
) -> Result<Option<(Selected, Option<Value>)>> {
    if dual_request(request) {
        #[cfg(windows)]
        {
            let (selected, cache) =
                super::fresh::dual_projection::registered(backend, run, request, live, None)?;
            return Ok(Some((selected, Some(cache))));
        }
        #[cfg(not(windows))]
        return Err("r4next 双服务签收仅支持原 Windows 运行环境".into());
    }
    let Some(selected) = export_storage(backend, run, request, live, None)? else {
        return Ok(None);
    };
    #[cfg(windows)]
    let cache = super::super::cache::candidate::successor::select(backend, run, request, live)?;
    #[cfg(not(windows))]
    let cache = None;
    project_current(selected, cache).map(Some)
}

fn project_current(
    mut selected: Selected,
    cache: Option<Value>,
) -> Result<(Selected, Option<Value>)> {
    if let Some(evidence) = &cache {
        super::json_io::exact(
            evidence,
            &["redis", "request", "runtime", "restart_result"],
            "候选 Redis 后继证据",
        )?;
        let original = &selected.value["redis"];
        let redis = &evidence["redis"];
        let mut expected = original.clone();
        if original["platform"] != "windows" || redis["run_id"] == original["run_id"] {
            return Err("候选 Redis 后继必须来自新的 Windows 运行代次".into());
        }
        for key in ["pid", "started", "run_id"] {
            expected[key] = redis[key].clone();
        }
        if *redis != expected {
            return Err("候选 Redis 后继改变了原配置、端口或工具".into());
        }
        selected.value["redis"] = expected;
    }
    Ok((selected, cache))
}

#[cfg(windows)]
pub(in crate::recovery) fn terminal(
    backend: &Path,
    run: &Path,
    request: &Value,
    retired: &crate::recovery::fixture_control::services::lifecycle::readonly::RetiredMembers,
) -> Result<Option<Selected>> {
    export_storage(backend, run, request, false, Some(retired))
}

fn export_storage(
    backend: &Path,
    run: &Path,
    request: &Value,
    live: bool,
    retired: Option<
        &crate::recovery::fixture_control::services::lifecycle::readonly::RetiredMembers,
    >,
) -> Result<Option<Selected>> {
    let Some(descriptor) = request.get("candidate_relationship") else {
        return Ok(None);
    };
    let relation = common::read_bound(backend, descriptor, "候选目标关系")?;
    if !relationship::is_direct(&relation) {
        return Ok(None);
    }
    let source = &relation["source_export"];
    let binding = &source["result"];
    let file = common::bound_file(backend, binding, "候选目标原导出")?;
    let root = run.join("candidate-source-export");
    let resumed = root.join("resumed");
    let published = common::read_bound(backend, binding, "候选已发布导出")?;
    if file == state::result_path(&root, 1) && published.get("continuation").is_none() {
        return Ok(None);
    }
    if file != state::result_path(&resumed, 1) || owner_observation(&resumed)?.is_some() {
        return Err("候选后继必须绑定原服务账本中已释放锁的接续结果".into());
    }
    // 签发和登记时已重建完整关系，此处复核同一结果、唯一完成阶段及其原始停止证明。
    let state_binding = common::binding(&resumed.join("state.json"))?;
    let ledger = state::load(&resumed, true)?;
    let [entry] = state::attempts(&ledger)? else {
        return Err("候选接续只能有一次导出".into());
    };
    let intent = common::read_bound(backend, &published["intent"], "候选接续导出意图")?;
    if common::bound_file(backend, &published["intent"], "候选导出意图")?
        != root.join("resume.intent.json")
    {
        return Err("候选接续意图不属于原服务账本".into());
    }
    let snapshot = &intent["snapshot"];
    let lineage = &published["continuation"];
    let original = &snapshot["storage"];
    if published.get("seal").is_some() {
        candidate_direct::check_seal(backend, &resumed, &published, entry, &intent)?;
    }
    require_origin(request, &relation, &published, entry, &intent)?;
    let stop = common::read_bound(backend, &snapshot["stop"], "接续原停止结果")?;
    let admission = common::read_bound(backend, &stop["candidate_admission"], "候选源准入")?;
    if admission["admission"]["review"] != request["review"] {
        return Err("候选接续与原停止结果的审阅不一致".into());
    }
    let project = |proof: &candidate_direct::Continuation, held: Option<&Value>| {
        if proof.binding() != lineage {
            return Err("候选已发布血缘与原事故、存储后继不一致".into());
        }
        if !live && let Some(runtime) = held {
            proof.require_stop(run, &snapshot["stop"], original)?;
            return Ok(runtime.clone());
        }
        proof.target_runtime(backend, run, &snapshot["stop"], original, live)
    };
    let mut runtime = if let Some(terminal) = retired {
        if live {
            return Err("事故后继不能作为在线代次".into());
        }
        let proof = candidate_direct::Continuation::open_history(
            backend,
            &root,
            &lineage["result"],
            Some(terminal),
        )?;
        project(&proof, None)?
    } else {
        candidate_direct::Continuation::historical(backend, &root, &lineage["result"], project)?
    };
    runtime["storage"] = storage_projection(&lineage["storage"]);
    let value = json!({"rustfs":runtime["storage"],"redis":original["redis"]});
    for bound in [
        descriptor,
        binding,
        &published["intent"],
        &snapshot["stop"],
        &state_binding,
    ] {
        common::bound_file(backend, bound, "候选存储选择原件")?;
    }
    if owner_observation(&resumed)?.is_some() {
        return Err("接续结果核验期间再次出现控制锁".into());
    }
    Ok(Some(Selected {
        value,
        runtime: Some(runtime),
    }))
}

fn require_origin(
    request: &Value,
    relation: &Value,
    published: &Value,
    entry: &Value,
    intent: &Value,
) -> Result<()> {
    let snapshot = &intent["snapshot"];
    let source = &relation["source_export"];
    let original = &snapshot["storage"];
    if request["side"] != "candidate"
        || request["review"] != relation["review"]
        || published["kind"] != candidate_direct::IDENTIFICATION
        || entry["stage"] != "export"
        || entry["mode"] != "candidate-direct-source"
        || !match published.get("seal") {
            Some(seal) => {
                entry["status"] == "failed"
                    && entry.get("result").is_some_and(Value::is_null)
                    && seal["kind"] == "candidate-export-utc-seal"
                    && seal["evidence"]["export"] == published["export"]
                    && seal["evidence"]["inventory"] == published["inventory"]
            }
            None => entry["status"] == "passed" && entry["result"] == source["result"],
        }
        || entry["sources"] != intent["execution_source"]
        || !published["continuation"].is_object()
        || published["continuation"] != entry["sources"]["continuation"]
        || published["source_generation"] != source["source_generation"]
        || snapshot["stop"] != published["source_generation"]
        || request["storage"]
            != json!({"rustfs":storage_projection(&original["rustfs"]),"redis":original["redis"]})
    {
        return Err("候选接续未绑定原请求、首代存储和唯一同代成功结果".into());
    }
    Ok(())
}

pub(super) fn prepared_storage(backend: &Path, target: &Path, request: &Value) -> Result<Value> {
    if dual_request(request) {
        #[cfg(windows)]
        return super::fresh::dual_projection::prepared(backend, target, request);
        #[cfg(not(windows))]
        return Err("r4next 准备历史仅支持原 Windows 运行环境".into());
    }
    if let Some(descriptor) = request.get("candidate_relationship") {
        let relation = common::read_bound(backend, descriptor, "目标准备原关系")?;
        if relationship::is_direct(&relation) {
            let root = target.parent().ok_or("准备目标缺少登记目录")?;
            let registration = super::json_io::read(&root.join("registration.json"))?;
            if registration["target_directory"] != json!(target)
                || common::read_bound(backend, &registration["request"], "原准备请求")? != *request
            {
                return Err("候选目标准备与原登记不同".into());
            }
            let run = Path::new(super::json_io::text(
                &registration["storage_run"]["path"],
                "候选存储目录",
            )?);
            if let Some(selected) = select(backend, run, request, false)? {
                return Ok(selected.value);
            }
        }
    }
    Ok(request["storage"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_request_requires_signed_history_for_every_selection_mode() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let backend = tmp.path();
        let run = backend.join(".local-tests/fixture/service-run");
        let target = backend.join(".local-tests/next/target");
        std::fs::create_dir_all(&run)?;
        std::fs::create_dir_all(&target)?;
        let mut request = json!({"target":{"scope_id":"fixture-candidate-v1p14r4next"},
            "storage":{"rustfs":"original","redis":"original"}});
        for live in [false, true] {
            assert!(select(backend, &run, &request, live).is_err());
            assert!(select_current(backend, &run, &request, live).is_err());
        }
        assert!(prepared_storage(backend, &target, &request).is_err());
        assert!(!run.join("candidate-source-export").exists());
        assert!(!target.parent().unwrap().join("registration.json").exists());
        for scope in [
            "fixture-candidate-v1p14r4",
            "fixture-candidate-v1p14r4next-other",
        ] {
            request["target"]["scope_id"] = json!(scope);
            assert!(select(backend, &run, &request, false)?.is_none());
            assert!(select_current(backend, &run, &request, true)?.is_none());
            assert_eq!(
                prepared_storage(backend, &target, &request)?,
                request["storage"]
            );
        }
        Ok(())
    }

    #[test]
    fn current_redis_projection_keeps_export_and_physical_bindings() -> Result<()> {
        let original = json!({
            "platform":"windows","port":6379,"configuration":{"sha256":"config"},
            "tool":{"sha256":"tool"},"pid":40,"started":"100","run_id":"original"
        });
        let history = Selected {
            value: json!({"rustfs":{"identity":{"pid":42}},"redis":original}),
            runtime: Some(json!({"storage":{"identity":{"pid":42}}})),
        };
        let (unchanged, cache) = project_current(history.clone(), None)?;
        assert_eq!(unchanged.value, history.value);
        assert_eq!(unchanged.runtime, history.runtime);
        assert!(cache.is_none());
        let mut next = original.clone();
        next["pid"] = json!(44);
        next["started"] = json!("200");
        next["run_id"] = json!("successor");
        let evidence = json!({
            "redis":next,"request":{"sha256":"request"},"runtime":{"sha256":"runtime"},
            "restart_result":{"sha256":"result"}
        });
        let (selected, cache) = project_current(history.clone(), Some(evidence.clone()))?;
        assert_eq!(selected.runtime, history.runtime);
        assert_eq!(selected.value["rustfs"], history.value["rustfs"]);
        assert_eq!(selected.value["redis"], next);
        assert_eq!(cache.as_ref(), Some(&evidence));
        assert_eq!(history.value["redis"], original);
        for (field, changed) in [
            ("run_id", json!("original")),
            ("port", json!(6380)),
            ("configuration", json!({"sha256":"changed"})),
            ("tool", json!({"sha256":"changed"})),
        ] {
            let mut swapped = evidence.clone();
            swapped["redis"][field] = changed;
            assert!(project_current(history.clone(), Some(swapped)).is_err());
        }
        let mut missing = evidence;
        missing.as_object_mut().unwrap().remove("restart_result");
        assert!(project_current(history, Some(missing)).is_err());
        Ok(())
    }

    #[test]
    fn candidate_storage_requires_the_same_request_stop_and_published_successor() -> Result<()> {
        let original = json!({"rustfs":{"identity":{"pid":7},"sha256":"old","process_receipt":"process","launch_receipt":"launch","tree":"old-tree"},"redis":{"run_id":"same"}});
        let request = json!({"side":"candidate","review":"review","storage":{"rustfs":storage_projection(&original["rustfs"]),"redis":original["redis"]}});
        let relation = json!({"review":"review","source_export":{"result":"published","source_generation":"stop"}});
        let published = json!({"kind":candidate_direct::IDENTIFICATION,"source_generation":"stop","continuation":{"result":"successor"}});
        let intent = json!({"snapshot":{"storage":original,"stop":"stop"},"execution_source":{"continuation":published["continuation"]}});
        let entry = json!({"stage":"export","mode":"candidate-direct-source","status":"passed","result":"published","sources":intent["execution_source"]});
        require_origin(&request, &relation, &published, &entry, &intent)?;
        let mut failed = entry.clone();
        failed["status"] = json!("failed");
        failed["result"] = Value::Null;
        assert!(require_origin(&request, &relation, &published, &failed, &intent).is_err());
        let mut closed = published.clone();
        closed["export"] = json!({"sha256":"frozen"});
        closed["inventory"] = json!({"sha256":"inventory"});
        closed["seal"] = json!({"kind":"candidate-export-utc-seal","evidence":{"export":closed["export"],"inventory":closed["inventory"]}});
        require_origin(&request, &relation, &closed, &failed, &intent)?;
        assert!(require_origin(&request, &relation, &closed, &entry, &intent).is_err());
        closed["inventory"]["sha256"] = json!("changed");
        assert!(require_origin(&request, &relation, &closed, &failed, &intent).is_err());
        let bound = json!([request, relation, published, entry, intent]);
        for path in [
            "/0/side",
            "/0/storage/redis/run_id",
            "/0/storage/rustfs/identity/pid",
            "/1/review",
            "/1/source_export/result",
            "/2/source_generation",
            "/2/continuation/result",
            "/3/status",
            "/3/stage",
            "/4/snapshot/stop",
            "/4/execution_source/continuation/result",
        ] {
            let mut drift = bound.clone();
            *drift.pointer_mut(path).unwrap() = json!("changed");
            assert!(
                require_origin(&drift[0], &drift[1], &drift[2], &drift[3], &drift[4]).is_err(),
                "{path}"
            );
        }
        Ok(())
    }
}
