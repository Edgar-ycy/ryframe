//! 只用于 r4next 原恢复锁内的双服务接续。历史终态与已签收的在线代次分别核对。
use super::{
    Path, PathBuf, ProcessGuard, Result, Value, check, export_storage, export_window::Boundary,
    json_io, read, state, text,
};
use crate::recovery::clone::native::{
    cache::{SuccessorWindow, host_control},
    lifecycle::{identity, lock},
    resources::common,
    target_verify::{fresh::dual_history, guard::Inputs},
};
use std::collections::BTreeSet;

const MANIFEST: &str = "8e68e935639bc8c2d11135cbdbf98db6f43ae08d4db44f92a2a9f479fdba0104";
const VERIFIED: &str = "2e7af194335d25ffcce0243db87c5eb5050a2a93a3cc23807d3574a6cc9ce77c";
const RECONCILED: &str = "4fec6b0d643e782d0a45f8f836d1c3bbe75d0e15d245e17e20ab07759bbb268d";

pub(in crate::recovery) struct DualWindow {
    backend: PathBuf,
    seed: PathBuf,
    child: PathBuf,
    owner: lock::LockSnapshot,
    manifest: Value,
    result: Value,
    request: Value,
    tree: Value,
    redis: Value,
    cache: SuccessorWindow,
    files: Inputs,
    data: Inputs,
    directories: Vec<Boundary>,
}

impl DualWindow {
    pub(in crate::recovery) fn open(
        backend: &Path,
        seed: &Path,
        history: &dual_history::History,
    ) -> Result<Self> {
        let export = seed.join("candidate-source-export");
        let child = export.join("dual-successor");
        check(history.child == child, "双服务签收跨越原恢复服务目录")?;
        history.check()?;
        let owner = lock::lock_snapshot(seed)?;
        let service = state::manifest_binding(seed)?;
        check_locks(seed, &owner, &service)?;
        let descriptor = state::manifest_binding(&child)?;
        let manifest = common::read_bound(backend, &descriptor, "双服务子清单")?;
        require_seals(
            &child,
            &manifest,
            &service,
            &history.verified,
            &history.receipt,
            &history.result,
        )?;
        let child_root = common::local_directory(backend, &child, "已签双服务子账本")?;
        let result = &history.result;
        let request = read(&child_root.join("rustfs/request.json"))?;
        let tree = common::read_bound(
            backend,
            &result["rustfs"]["storage"]["tree"],
            "双后继在线树",
        )?;
        let redis = common::read_bound(backend, &result["redis"]["request"], "双后继缓存请求")?;
        let data = Inputs::directory(&common::directory_identity(
            backend,
            &request["data_directory"],
        )?)?;
        let cache_dir = common::directory_identity(backend, &redis["directory"])?;
        let bootstrap = common::read_bound(backend, &manifest["bootstrap"], "原服务配置")?;
        let config = PathBuf::from(text(&bootstrap, "config_dir")?);
        let issued = Path::new(text(&manifest["successor_request"], "path")?)
            .parent()
            .ok_or("子清单请求缺少签收目录")?
            .to_owned();

        let mut paths = static_files(backend, seed, &child, &manifest)?;
        let mut directories = Vec::new();
        for directory in [
            seed.to_owned(),
            seed.join("run.lock"),
            seed.join("results"),
            seed.join("rustfs"),
            seed.join("redis"),
            seed.join("buckets"),
            export.clone(),
            export.join("results"),
            export.join("resumed"),
            export.join("resumed/results"),
            export.join("rustfs-successor"),
            export.join("rustfs-successor/results"),
            export.join("rustfs-successor/rustfs"),
            export.join("redis-successor"),
            export.join("redis-successor/redis"),
            child.clone(),
            child.join("results"),
            child.join("rustfs"),
            child.join("redis"),
            config,
            cache_dir,
            issued,
        ] {
            common::local_directory(backend, &directory, "双服务窗口原件目录")?;
            directories.push(Boundary::open(directory, &mut paths)?);
        }
        let files = Inputs::open(paths)?;
        let cache = SuccessorWindow::open(backend, &result["redis"])?;
        let window = Self {
            backend: backend.to_owned(),
            seed: seed.to_owned(),
            child,
            owner,
            manifest,
            result: result.clone(),
            request,
            tree,
            redis,
            cache,
            files,
            data,
            directories,
        };
        let initial = (|| {
            history.check()?;
            window.verify()?;
            window.check()
        })();
        if let Err(error) = initial {
            return combine(Err(error), window.finish());
        }
        Ok(window)
    }

    fn boundary(&self) -> Result<()> {
        check_locks(&self.seed, &self.owner, &self.manifest["service_manifest"])?;
        self.files.check_identities()?;
        self.data.check_identities()?;
        common::directory_identity(&self.backend, &self.request["data_directory"])?;
        common::directory_identity(&self.backend, &self.redis["directory"])?;
        for directory in &self.directories {
            directory.check()?;
        }
        Ok(())
    }

    // 首尾只走原件和直接历史入口。这里不重建候选或导出，不进入运行时恢复投影。
    fn verify(&self) -> Result<()> {
        self.boundary()?;
        let backend = &self.backend;
        let descriptor = &self.manifest["successor_request"];
        let request = common::read_bound(backend, descriptor, "已签双后继请求")?;
        let terminal = common::read_bound(backend, &self.manifest["terminal"], "原服务双终态")?;
        let original = common::read_bound(backend, &terminal["original_request"], "原候选")?;
        let history = dual_history::read(backend, &self.seed, descriptor, &request, &original)?;
        require_seals(
            &self.child,
            &self.manifest,
            &state::manifest_binding(&self.seed)?,
            &history.verified,
            &history.receipt,
            &history.result,
        )?;
        let storage = &self.result["rustfs"]["storage"];
        let redis = &self.result["redis"];
        let runtime = common::read_bound(backend, &redis["runtime"], "后继缓存运行签收")?;
        check(
            history.child == self.child
                && history.result == self.result
                && self.manifest
                    == common::read_bound(backend, &history.result["manifest"], "已签双服务清单")?
                && self.request == read(&self.child.join("rustfs/request.json"))?
                && self.request
                    == read(
                        &self
                            .seed
                            .join("candidate-source-export/rustfs-successor/rustfs/request.json"),
                    )?
                && self.tree == common::read_bound(backend, &storage["tree"], "当前进程树")?
                && self.redis == common::read_bound(backend, &redis["request"], "当前缓存请求")?
                && runtime["redis"] == redis["redis"],
            "双服务历史、当前请求或实时代次发生变化",
        )?;
        require_generation(&original["storage"], storage, &redis["redis"])?;
        export_storage::check_dual_storage(backend, &self.child, &self.result["rustfs"])?;
        // 启动时的空像只在历史签收中核对，恢复写入后按相同身份和认证事实验证活动连接。
        check(
            host_control::observe(backend, &self.redis, &runtime)? == runtime,
            "双后继 Redis 认证事实改变",
        )?;
        history.check()?;
        self.boundary()
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.boundary()?;
        let live = (|| {
            self.cache.check()?;
            export_storage::verify_running(
                &self.backend,
                &self.request,
                &self.result["rustfs"]["storage"],
                &self.tree,
            )
        })();
        combine(live, self.boundary())
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        combine(
            combine(self.cache.finish(), self.verify()),
            combine(self.files.check(), self.boundary()),
        )
    }
}

fn require_seals(
    child: &Path,
    manifest: &Value,
    service: &Value,
    verified: &Value,
    receipt: &Value,
    result: &Value,
) -> Result<()> {
    check(
        manifest["kind"] == "candidate-dual-service-successor"
            && manifest["scope_id"] == "services-fixture-seed-v1p14r4"
            && manifest["service_manifest"] == *service
            && result["manifest"]["sha256"] == MANIFEST
            && Path::new(text(&result["manifest"], "path")?) == child.join("manifest.json")
            && verified["sha256"] == VERIFIED
            && Path::new(text(verified, "path")?) == child.join("verified.json")
            && receipt["sha256"] == RECONCILED
            && Path::new(text(receipt, "path")?) == child.join("reconciled.json")
            && Path::new(text(&result["reconciliation"], "path")?)
                == child.join("reconcile-intent.json"),
        "独立恢复仅接受 r4 原清单、原和解和终检签收",
    )
}

fn require_generation(original: &Value, storage: &Value, redis: &Value) -> Result<()> {
    let old = &original["redis"];
    let rustfs = &original["rustfs"];
    check(
        old.is_object()
            && redis.is_object()
            && storage["identity"].is_object()
            && rustfs["identity"].is_object()
            && old["run_id"].is_string()
            && redis["run_id"].is_string()
            && rustfs["sha256"].is_string()
            && rustfs["identity"]["executable"].is_string(),
        "双后继缺少原身份或新身份",
    )?;
    let mut current = old.clone();
    for key in ["pid", "started", "run_id"] {
        current[key] = redis[key].clone();
    }
    check(
        old["platform"] == "windows"
            && *redis == current
            && old["run_id"] != redis["run_id"]
            && rustfs["identity"] != storage["identity"]
            && rustfs["sha256"] == storage["sha256"]
            && rustfs["identity"]["executable"] == storage["identity"]["executable"],
        "双服务窗口禁止回到原代或改用其他配置、端口、程序",
    )
}

fn check_locks(seed: &Path, owner: &lock::LockSnapshot, service: &Value) -> Result<()> {
    let (_, _, registered) = owner.as_ref().ok_or("双后继缺少原服务独占锁")?;
    lock::check_recovery_snapshot(seed, owner)?;
    ProcessGuard::require_existing_named_held(seed, "run-control.guard")?;
    check(
        registered["manifest_sha256"] == service["sha256"]
            && registered["identity"] == identity::current()?,
        "双后继窗口与原服务运行锁或控制器不一致",
    )?;
    let export = seed.join("candidate-source-export");
    for sub in [
        "",
        "resumed",
        "rustfs-successor",
        "redis-successor",
        "dual-successor",
    ] {
        check(
            lock::owner_observation(&export.join(sub))?.is_none(),
            "双后继或原导出重新出现控制器",
        )?;
    }
    Ok(())
}

// 已由 dual_history 验证的 actor 快照包含原授权输入、发布签收和两项旧终态。
// 历史 owner 文件已经释放；当前父锁另由 lock_snapshot 与目录边界共同保护。
fn static_files(
    backend: &Path,
    seed: &Path,
    child: &Path,
    manifest: &Value,
) -> Result<BTreeSet<PathBuf>> {
    let export = seed.join("candidate-source-export");
    let mut paths = BTreeSet::new();
    let actor = read(&child.join("rustfs/actor.json"))?;
    let tool = Path::new(text(&actor["tool"], "path")?);
    paths.insert(crate::local_test_path::validate_external_existing_file(
        tool,
    )?);
    for snapshot in json_io::array(&actor["snapshots"], "后继 actor 登记文件")? {
        let descriptor = &snapshot["binding"];
        let file = Path::new(text(descriptor, "path")?);
        if file == seed.join("run.lock/owner.json") || file == child.join("run.lock/owner.json") {
            continue;
        }
        let path = crate::local_test_path::validate_external_existing_file(file)?;
        check(
            common::binding(&path)? == *descriptor,
            "双后继 actor 绑定的原授权文件变化",
        )?;
        paths.insert(path);
    }
    // 空日志也在终态中签收，不能用只接受非空输入的原始 actor 绑定替代。
    let terminal = common::read_bound(backend, &manifest["terminal"], "原双终态")?;
    for descriptor in json_io::array(&terminal["files"], "双终态文件")? {
        let file =
            common::common_file(backend, Path::new(text(descriptor, "path")?), "双终态原件")?;
        check(
            common::binding(&file)? == *descriptor,
            "双终态文件字节或登记变化",
        )?;
        paths.insert(file);
    }
    let mut bind = |item: &Value| -> Result<Value> {
        let path = common::bound_file(backend, item, "双服务窗口静态签收")?;
        let value = read(&path)?;
        paths.insert(path);
        Ok(value)
    };
    let next = bind(&manifest["successor_request"])?;
    let prior = bind(&terminal["original_request"])?;
    bind(&prior["candidate_relationship"])?;
    let formal = bind(&terminal["source_export"])?;
    bind(&formal["source_request"])?;
    let source = bind(&formal["source_runtime"])?;
    bind(&source["after"])?;
    bind(&formal["intent"])?;
    let incident = read(&export.join("rustfs-successor/incident.json"))?;
    bind(&incident["observation"]["review"])?;
    let start = read(&export.join("redis-successor/start.json"))?;
    let observation = bind(&start["observation"])?;
    let registration = bind(&observation["incident"]["registration"])?;
    let plan = bind(&registration["target_plan"])?;
    let fresh = &plan["fresh_target"];
    let registered = bind(&fresh["registration"])?;
    bind(&fresh["initialized"])?;
    check(
        registered["request"] == terminal["original_request"]
            && registered["storage_run"]["manifest"] == manifest["service_manifest"],
        "原 Redis 初始化与双终态请求或服务清单不同",
    )?;
    let record = &incident["record"];
    let intent = bind(&record["intent"])?;
    for descriptor in [
        &next["successor_runtime"],
        &next["candidate_relationship"],
        &intent["snapshot"]["admission"],
        &record["failure"],
        &record["controller"],
        &record["state"],
        &record["request"],
    ] {
        paths.insert(common::bound_file(
            backend,
            descriptor,
            "原导出及双后继登记",
        )?);
    }
    Ok(paths)
}

fn combine<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(other)) => Err(format!("{error}；双后继窗口终检同时失败：{other}").into()),
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/services/lifecycle/dual_window.rs"]
mod tests;
