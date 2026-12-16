//! 读取独立导出后继的唯一已通过结果。历史核对不要求运行锁或在线服务。
use super::*;
use crate::recovery::{
    clone::native::resources::common, fixture_control::services::storage,
    monitoring::execution::ProtectedInputs,
};

#[cfg(windows)]
pub(in crate::recovery) fn restore_lineage(
    backend: &Path,
    seed: &Path,
    snapshot: &Value,
    incident: &Value,
    result: &Value,
    expected: &Value,
) -> Result<Option<Value>> {
    let cache = crate::recovery::clone::native::cache::candidate::successor::for_restore(
        backend, seed, snapshot, expected,
    )?;
    if verify_lineage(backend, seed, snapshot, incident, result, cache.is_none())? != *expected {
        return Err("候选恢复期间原导出血缘漂移".into());
    }
    if cache.is_some() {
        let original = &incident["observation"];
        let review = common::read_bound(backend, &original["review"], "原卷事件审阅")?;
        let retained = projection::export_incident::sealed(
            &mut readonly::NativeRuntime::new(backend),
            backend,
            seed,
            snapshot,
            &review["events"],
            &original["services"],
        )?;
        let run = Path::new(text(&result["ready"], "path")?)
            .ancestors()
            .nth(2)
            .ok_or("原后继目录缺失")?;
        if retained["request"] != read(&run.join("rustfs/request.json"))?
            || retained["redis"] != result["redis"]
        {
            return Err("缓存中断前的卷事件或 RustFS 原请求变化".into());
        }
        super::verify_export_storage(backend, run, result)?;
    }
    Ok(cache)
}

pub(in crate::recovery) fn verify_lineage(
    backend: &Path,
    seed: &Path,
    snapshot: &Value,
    incident: &Value,
    result: &Value,
    live: bool,
) -> Result<Value> {
    verify_history(backend, seed, snapshot, incident, result, live, None)
}

pub(in crate::recovery) fn verify_history(
    backend: &Path,
    seed: &Path,
    snapshot: &Value,
    incident: &Value,
    result: &Value,
    live: bool,
    retired: Option<&readonly::RetiredMembers>,
) -> Result<Value> {
    if retired.is_some() && live {
        return Err("成员终态不能作为在线代次".into());
    }
    let ready = common::bound_file(backend, &result["ready"], "后继就绪路径")?;
    let original = Path::new(text(&result["ready"], "path")?);
    let expected = seed
        .join("candidate-source-export")
        .join("rustfs-successor");
    check(
        ready == expected.join("rustfs").join("ready.json") && original == ready,
        "后继就绪收据不属于原账本",
    )?;
    // 进程树的目录字符串保留启动时的路径分隔符。
    let run = original
        .ancestors()
        .nth(2)
        .ok_or("后继目录缺失")?
        .to_owned();
    let output = run.join("rustfs");
    common::local_directory(backend, &output, "导出后继目录")?;
    let held = ProtectedInputs::open([
        run.join("manifest.json"),
        run.join("state.json"),
        run.join("incident.json"),
        state::controller_path(&run, 1),
        state::result_path(&run, 1),
        output.join("request.json"),
        output.join("ready.json"),
        output.join("rustfs-tree.json"),
        output.join("process.json"),
        output.join("launch.json"),
        output.join("intent.json"),
        output.join("actor.json"),
        output.join("actor-binding.json"),
        output.join("rustfs.json"),
        output.join("spawned.json"),
    ])?;
    let verified = (|| {
        let current = state::load(&run, true)?;
        let [attempt] = state::attempts(&current)? else {
            return Err("导出后继必须只有一次启动".into());
        };
        let sources = &attempt["sources"];
        let receipt = common::binding(&state::result_path(&run, 1))?;
        let proof = common::binding(&run.join("incident.json"))?;
        check(
            attempt["number"] == 1
                && attempt["stage"] == "storage-target"
                && attempt["mode"] == "export-successor"
                && attempt["status"] == "passed"
                && attempt["finished_at"].is_string()
                && attempt["error_type"].is_null()
                && attempt["result"] == receipt
                && common::read_bound(backend, &receipt, "后继唯一结果")? == *result
                && sources["incident"] == proof
                && common::read_bound(backend, &proof, "后继原事故")? == *incident
                && sources["service_manifest"] == snapshot["seed_manifest"]
                && common::read_bound(backend, &incident["record"]["intent"], "原导出意图")?["snapshot"]
                    == *snapshot,
            "导出后继的唯一成功阶段、结果或事故来源不一致",
        )?;
        let request = common::read_bound(backend, &sources["request"], "后继原请求")?;
        let original = &incident["observation"];
        check(
            result["redis"] == original["services"]["redis"],
            "后继 Redis 事件与原事故不一致",
        )?;
        verify_receipts(backend, &run, &request, result)?;
        if live {
            #[cfg(windows)]
            {
                let review = common::read_bound(backend, &original["review"], "原卷事件审阅")?;
                let retained = projection::export_incident::retained(
                    &mut readonly::NativeRuntime::new(backend),
                    backend,
                    seed,
                    snapshot,
                    &review["events"],
                    &original["services"],
                )?;
                check(
                    retained["request"] == request && retained["redis"] == result["redis"],
                    "后继请求或保留的 Redis 已偏离原登记",
                )?;
                super::verify_export_storage(backend, &run, result)?;
            }
            #[cfg(not(windows))]
            return Err("后继现场观察仅支持原 Windows 主机".into());
        } else {
            storage::records::load_history(backend, &run, attempt, retired)?;
            let ready = common::read_bound(backend, &result["ready"], "后继原就绪收据")?;
            check(
                ready
                    == json!({"storage":result["storage"],"request":result["manifest"],
                    "controller":result["controller"],"attempt":1,
                    "listeners":[request["api_url"],request["console_url"]]}),
                "后继原就绪收据与启动结果不一致",
            )?;
        }
        Ok(
            json!({"result":receipt,"state":common::binding(&run.join("state.json"))?,
            "incident":proof,"storage":result["storage"],"redis":result["redis"]}),
        )
    })();
    held.finish(verified)
}

fn verify_receipts(backend: &Path, run: &Path, request: &Value, result: &Value) -> Result<()> {
    let output = run.join("rustfs");
    let tree = readonly::NativeRuntime::new(backend).call(
        "tree-read",
        json!({"output":output,"scope_id":request["scope_id"]}),
    )?;
    let redis = &result["redis"];
    let fields = ["before", "after", "before_ticks", "after_ticks"];
    json_io::exact(redis, &fields, "后继 Redis 事件")?;
    check(
        fields.iter().all(|key| redis[*key].is_u64())
            && *result
                == json!({
                    "kind":"candidate-export-rustfs-started",
                    "manifest":state::manifest_binding(run)?,
                    "controller":common::binding(&state::controller_path(run, 1))?,
                    "ready":binding(&output.join("ready.json"))?,
                    "storage":{
                        "identity":tree["process"],
                        "sha256":request["executable"]["sha256"],
                        "process_receipt":common::binding(&output.join("process.json"))?,
                        "launch_receipt":common::binding(&output.join("launch.json"))?,
                        "tree":common::binding(&output.join("rustfs-tree.json"))?,
                    },
                    "redis":redis,
                }),
        "导出后继结果未绑定原进程、启动、监督树或控制器收据",
    )
}
