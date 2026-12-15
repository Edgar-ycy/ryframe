//! 仅核对事故后的非缓存资源，原初始化快照和 Redis 前像不得由本次采集替代。
use super::super::{document, rejected};
use crate::{
    Result,
    recovery::{
        clone::native::{
            cache::handoff::locks::Storage,
            export::transport::SystemTransport,
            resources::common,
            target_verify::{
                database,
                fresh::{
                    initialized_objects,
                    registration::{InitializedSource, Workspace},
                    verify::inputs,
                },
                guard::Generation,
                published,
                storage::StorageInputs,
                tree,
            },
        },
        fixture_control::services::lifecycle::query,
    },
};
use serde_json::{Value, json};
use std::path::Path;

pub(in super::super) fn inspect(backend: &Path, args: &Value) -> Result<Value> {
    document::exact(
        args,
        &["incident", "observation", "write_local"],
        "候选事故资源复核",
    )?;
    if args["write_local"] != true {
        return Err(rejected("事故复核须明确允许创建本地观察目录"));
    }
    let incident = &args["incident"];
    let descriptor = &incident["registration"];
    let input = json!({"registration":descriptor});
    if super::interruption(backend, &input)? != *incident {
        return Err(rejected("候选缓存事故与本次观察不一致"));
    }
    let reg = common::read_bound(backend, descriptor, "原运行登记")?;
    let target = common::bound_file(backend, &reg["target_plan"], "原目标计划")?;
    let current = target.parent().ok_or("目标计划无父目录")?;
    let observation = Path::new(document::text(&args["observation"], "事故复核目录")?);
    if observation.parent() != Some(current)
        || !observation
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.starts_with("cache-observation-"))
    {
        return Err(rejected("事故复核输出必须是目标计划旁的独立观察目录"));
    }
    let plan = document::read(&target)?;
    let fresh = &plan["fresh_target"];
    let tr = common::read_bound(backend, &fresh["registration"], "原初始化")?;
    let workspace = common::bound_file(backend, &fresh["registration"], "初始化登记")?;
    let control = Workspace::claim(backend, workspace.parent().ok_or("原初始化登记目录缺失")?)?;
    let storage = Storage::acquire_independent_target(
        backend,
        current,
        &fresh["registration"],
        &tr["storage_run"],
    )?;
    let result = (|| {
        let source = InitializedSource::read(
            backend,
            &fresh["registration"],
            &fresh["initialized"],
            &fresh["initialized_files"],
        )
        .map_err(|_| rejected("候选初始化登记与完整发布快照不一致"))?;
        if source.storage != storage.directory
            || source.environment != fresh["environment"]
            || source.initialized != incident["initialized"]
        {
            return Err(rejected("候选存储、环境或初始化原件漂移"));
        }
        let lineage = Lineage::read(
            backend,
            &source.request,
            &storage.directory,
            &tr["storage_run"],
        )?;
        let check = || {
            storage.check()?;
            lineage.check(backend)
        };
        check()?;
        let path = common::bound_file(backend, &source.initialized, "原目标初始化")?;
        let directory = path.parent().ok_or("原目标目录缺失")?;
        let owner = Generation::acquire(backend, directory)?;
        let result = observe(backend, observation, &source, &owner, directory, &check);
        let observed = owner.finish(result)?;
        source.check()?;
        check()?;
        if super::interruption(backend, &input)? != *incident {
            return Err(rejected("采集期间原缓存退出证明漂移"));
        }
        let receipt = json!({"kind":"candidate-cache-resource-observation","format_version":1,"incident":incident,
            "inventory":observed,"rustfs":lineage.proof,"remote_writes":0,"restore_qualified":false});
        let file = observation.join("observation.json");
        document::publish_new(&file, &receipt, "候选事故观察")?;
        common::binding(&file)
    })();
    control.finish(storage.finish(result))
}

fn observe(
    backend: &Path,
    output: &Path,
    source: &InitializedSource,
    owner: &Generation,
    target: &Path,
    check: &impl Fn() -> Result<()>,
) -> Result<Value> {
    let request = &source.request;
    let environment = source.registered_environment()?;
    let inputs = StorageInputs {
        backend,
        request,
        environment: &environment,
        observation_dir: output,
    };
    published::request_binding(backend, request)?;
    let before = tree::snapshot(backend, target, true)?;
    let held = inputs::protect(&inputs, target, &before)?;
    let checkpoint = || {
        owner.checkpoint()?;
        held.checkpoint()?;
        check()
    };
    checkpoint()?;
    common::ensure_new_directory(backend, output, "候选事故资源观察")?;
    let captured = database::capture_at(
        &inputs,
        &output.join("inventory"),
        &SystemTransport,
        &checkpoint,
    )
    .map_err(|_| rejected("候选四库盘点失败，核对本次独立观察目录"))?;
    checkpoint()?;
    let objects = initialized_objects::observe(&inputs, &SystemTransport)
        .map_err(|_| rejected("候选五桶归属核验失败，保留本次观察"))?;
    checkpoint()?;
    let observations = serde_json::to_value(captured.observations)?;
    if observations != source.original["inventory"]["observations"]
        || objects != source.original["objects"]
        || document::object(&observations, "四库盘点")?.len() != 4
        || document::object(&objects, "五桶归属")?.len() != 5
        || tree::snapshot(backend, target, true)? != before
    {
        return Err(rejected("候选四库、五桶或初始化文件与原登记不同"));
    }
    held.check()?;
    owner.check()?;
    Ok(json!({"receipt":captured.receipt,"observations":observations,"objects":objects}))
}

pub(super) struct Lineage {
    proof: Value,
    run: std::path::PathBuf,
    result: Value,
    scopes: Value,
}

impl Lineage {
    pub(super) fn read(backend: &Path, req: &Value, root: &Path, storage: &Value) -> Result<Self> {
        let read = |d: &Value| common::read_bound(backend, d, "候选后继证明");
        let rel = read(&req["candidate_relationship"])?;
        let export = read(&rel["source_export"]["result"])?;
        let intent = read(&export["intent"])?;
        let snapshot = &intent["snapshot"];
        let stop = read(&snapshot["stop"])?;
        if stop["kind"] != "restore-candidate-direct-source-stop"
            || stop["status"] != "candidate_direct_source_stopped"
            || stop["source_runtime"] != export["source_runtime"]
            || snapshot["source_runtime"] != export["source_runtime"]
            || stop["after"] != snapshot["stop_after"]
            || snapshot["storage_state"] != storage["state"]
            || snapshot["seed_manifest"] != storage["manifest"]
        {
            return Err(rejected("来源停止收据或存储账本不属于原导出"));
        }
        let proof = &export["continuation"];
        let incident = read(&proof["incident"])?;
        let result = read(&proof["result"])?;
        if query::verify_lineage(backend, root, snapshot, &incident, &result, false)? != *proof {
            return Err(rejected("RustFS 后继历史与原导出不同"));
        }
        let review = &req["review"];
        let scopes = read(
            &json!({"path":review["path"],"bytes":review["bytes"],"sha256":review["sha256"]}),
        )?["scopes"]
            .clone();
        let source = read(&export["source_request"])?;
        if scopes["candidate"]["scope_id"] != req["target"]["scope_id"]
            || scopes["seed"]["scope_id"] != source["source"]["scope_id"]
        {
            return Err(rejected("候选与来源的审阅范围不一致"));
        }
        // verify_lineage 已核对固定目录。运行收据中的原始分隔符也参与逐字节比较。
        let run = Path::new(document::text(&result["ready"]["path"], "后继就绪路径")?)
            .ancestors()
            .nth(2)
            .ok_or("缺少后继运行目录")?
            .to_owned();
        Ok(Self {
            proof: proof.clone(),
            run,
            result,
            scopes,
        })
    }

    pub(super) fn check(&self, backend: &Path) -> Result<()> {
        for side in ["seed", "candidate"] {
            let scope = &self.scopes[side];
            common::require_closed_runtime_ports(
                document::text(&scope["api_url"], "API")?,
                document::text(&scope["worker_ready_url"], "Worker")?,
            )?;
            common::require_closed_port(document::text(&scope["frontend_url"], "前端")?)?;
        }
        let runtime = Path::new(document::text(
            &self.scopes["candidate"]["runtime_dir"],
            "候选目录",
        )?);
        if runtime.try_exists()? {
            return Err(rejected("候选运行目录已存在，停止事故接续"));
        }
        query::verify_export_storage(backend, &self.run, &self.result)
            .map_err(|_| rejected("原 RustFS 后继进程树或实时端口不一致"))
    }
}
