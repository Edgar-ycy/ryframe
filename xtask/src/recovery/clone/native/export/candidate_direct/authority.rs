//! 由已封口 STOP 导出真实配置、原四个进程和同一存储代次。
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{ATTEMPT, MODE, Paths};
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::input::{self, Context},
            json as document,
            resources::common,
            s3::app_configuration,
            target_verify::guard::Inputs,
        },
        fixture_control::services::lifecycle::query,
        source::evidence::control::candidate_direct::StoppedCandidate,
    },
};

const OBJECT_BYTES: u64 = 4 * 1024 * 1024;

pub(super) struct Lease<'a, 'scope> {
    pub(super) backend: &'a Path,
    pub(super) seed: PathBuf,
    pub(super) snapshot: Value,
    held: &'a StoppedCandidate<'scope>,
    selected: Value,
    tools: Value,
    private_environment: BTreeMap<String, String>,
    guards: Inputs,
    #[cfg(windows)]
    storage_tools: std::sync::Arc<Inputs>,
}

impl<'a, 'scope> Lease<'a, 'scope> {
    pub(super) fn read(
        backend: &'a Path,
        stop: &Value,
        held: &'a StoppedCandidate<'scope>,
    ) -> Result<Self> {
        let verified = held.runtime();
        let seed = verified.admission.initialized.storage.clone();
        let admission = common::read_bound(backend, &verified.authority, "候选原准入")?;
        let record = held.stop();
        if common::read_bound(backend, stop, "候选原 STOP")? != *record
            || record["candidate_admission"] != verified.authority
            || record["dataset_lineage"] != verified.receipt["dataset_lineage"]
            || held.before()["image"] != held.after()["image"]
            || held.after()["image"] != verified.after["image"]
        {
            return Err("导出只接受同一原业务封口及其一致的停机双像".into());
        }
        let storage = held.observe_storage()?;
        if storage != held.after()["image"]["storage"] {
            return Err("导出时的服务进程代次与 STOP 后像不同".into());
        }
        let review = &verified.admission.initialized.request["review"];
        let raw = review_value(backend, review)?;
        let tools = tools(&raw, &verified.admission.dataset.plan.value)?;
        let private =
            common::read_bound(backend, &admission["private_environment"], "原束缚文件环境")?;
        document::exact(&private, &["environment"], "候选固定配置环境")?;
        let private_environment = serde_json::from_value(private["environment"].clone())?;
        let selected = selected(&verified.selected, &verified.configuration)?;
        let snapshot = snapshot(backend, stop, record, &admission, &storage)?;
        let guards = Inputs::open(guarded_files(backend, &snapshot, &selected, &tools)?)?;
        #[cfg(windows)]
        let storage_tools = std::sync::Arc::new(held_storage_tools(backend, &admission, &storage)?);
        let lease = Self {
            #[cfg(windows)]
            storage_tools,
            backend,
            seed,
            snapshot,
            held,
            selected,
            tools,
            private_environment,
            guards,
        };
        lease.boundary()?;
        Ok(lease)
    }

    pub(super) fn checkpoint(&self) -> Result<()> {
        self.guards.checkpoint()?;
        // observe_storage 自带原 STOP 的前后检查，此处不重复前置检查。
        #[cfg(windows)]
        let observed = crate::recovery::clone::native::digest::held::observe(
            self.storage_tools.clone(),
            || self.held.observe_storage(),
        )?;
        #[cfg(not(windows))]
        let observed = self.held.observe_storage()?;
        if observed != self.snapshot["storage"] {
            return Err("候选导出读取期间原 RustFS 或 Redis 实际代次变化".into());
        }
        self.guards.checkpoint()
    }

    pub(super) fn boundary(&self) -> Result<()> {
        self.checkpoint()?;
        self.guards.check()?;
        #[cfg(windows)]
        self.storage_tools.check()?;
        self.held.boundary()?;
        let historic = storage_history(
            self.backend,
            &self.seed,
            &self.snapshot["storage"],
            &self.snapshot["admission"],
        )?;
        if historic != self.snapshot["storage_history"] {
            return Err("首次来源导出的原服务登记证明变化".into());
        }
        self.checkpoint()
    }

    pub(super) fn write_context(&self, paths: &Paths) -> Result<Context> {
        let backend = self.backend;
        let admission = &self.held.runtime().admission;
        let papers = &self.snapshot["admission_files"];
        let runtime = common::bound_file(backend, &papers["runtime"], "原候选运行收据")?;
        let build = common::read_bound(backend, &papers["build"], "原候选 API/Worker 构建")?;
        let registry = registry(backend, &self.snapshot, &admission.dataset.terminal.value)?;
        document::publish_new(&paths.producers(), &registry, "候选原生产者清单")?;
        let request = json!({
            "format_version":1,"kind":input::CANDIDATE_REQUEST,
            "id":self.selected["scope_id"],"source":self.selected,"tools":self.tools,
            "backend_build":papers["build"],"maintenance_build":admission.initialized.request["maintenance_build"],
            "worktree_fingerprint":build["sources"]["full"]["source"]["worktree_fingerprint"],
            "runtime":papers["runtime"],"processes":papers["processes"],
            "producers_registry":common::binding(&paths.producers())?,"max_object_bytes":OBJECT_BYTES,
        });
        input::validate_candidate_request(backend, &request)?;
        let execution_backend = input::execution_backend(backend, &request)?;
        if execution_backend != admission.runtime.execution
            || runtime != admission.runtime.output.join("runtime.json")
        {
            return Err("候选导出请求未绑定原实际运行目录和执行工作树".into());
        }
        document::publish_new(&paths.request(), &request, "直建候选源导出请求")?;
        let object_identity = app_configuration::public_configuration(
            backend,
            &self.selected["s3"]["configuration"],
        )?;
        Ok(Context {
            backend: backend.to_owned(),
            run_dir: paths.root.clone(),
            output_dir: paths.output(),
            mode: MODE.into(),
            attempt: ATTEMPT,
            manifest: document::read(&paths.root.join("manifest.json"))?,
            request,
            object_identity,
            request_path: paths.request(),
            environment: self.private_environment.clone(),
            execution_backend,
        })
    }
}

fn snapshot(
    backend: &Path,
    stop: &Value,
    record: &Value,
    intent: &Value,
    storage: &Value,
) -> Result<Value> {
    let admission = &intent["admission"];
    let files = admission_files(backend, record, intent)?;
    let path = common::bound_file(backend, &admission["service_manifest"], "原 seed 存储清单")?;
    let seed = path.parent().ok_or("候选原 seed 清单缺少所在目录")?;
    let state = common::bound_file(backend, &admission["service_state"], "原 seed 服务状态")?;
    if path != seed.join("manifest.json") || state != seed.join("state.json") {
        return Err("候选原服务状态不属于同一 seed 账本".into());
    }
    Ok(
        json!({"stop":stop,"source_runtime":record["source_runtime"],
            "admission":record["candidate_admission"],"admission_files":files,"stop_before":record["stop_before"],
            "stop_after":record["after"],"quiescence":record["runtime_evidence"],"runtime_roles":record["runtime_roles"],
            "seed_manifest":admission["service_manifest"],"storage_state":admission["service_state"],"storage":storage,
            "storage_history":storage_history(backend, seed, storage, &record["candidate_admission"])?
        }),
    )
}

fn review_value(backend: &Path, binding: &Value) -> Result<Value> {
    let mut binding = document::object(binding, "原候选审阅绑定")?.clone();
    let canonical = binding
        .remove("canonical_sha256")
        .ok_or("原候选缺少审阅规范摘要")?;
    let review = common::read_bound(backend, &Value::Object(binding), "原候选审阅")?;
    if canonical != crate::recovery::clone::native::digest::plan_hash(&review)? {
        return Err("候选审阅规范摘要变化".into());
    }
    Ok(review)
}

fn tools(review: &Value, plan: &Value) -> Result<Value> {
    let mut tools = json!({});
    for name in ["mysql", "mysqldump"] {
        let original = &review["tools"][name];
        let expected = json!({"path":original["path"],"sha256":original["sha256"]});
        if plan["tools"][name] != expected {
            return Err("原候选审阅与真实数据计划使用不同的 MySQL 工具".into());
        }
        tools[name] = expected;
    }
    Ok(tools)
}

fn selected(value: &Value, configuration: &Value) -> Result<Value> {
    if value["s3"]["configuration"] != *configuration
        || document::array(&value["databases"], "STOP 原登记四库")?.len() != 4
    {
        return Err("候选导出必须保持 STOP 原应用配置和登记四库".into());
    }
    Ok(
        json!({"scope_id":value["scope_id"],"runtime_dir":value["runtime_dir"],"api_url":value["api_url"],
        "s3":{"configuration":configuration},"databases":value["databases"]}),
    )
}

fn registry(backend: &Path, snapshot: &Value, data: &Value) -> Result<Value> {
    let files = &snapshot["admission_files"];
    let runtime = common::read_bound(backend, &files["runtime"], "候选原运行")?;
    let business = common::read_bound(backend, &files["business"]["process"], "候选原业务生产者")?;
    let api = common::read_bound(backend, &files["processes"]["api"], "候选原 API")?;
    let worker = common::read_bound(backend, &files["processes"]["worker"], "候选原 Worker")?;
    let entries = [
        ("api", &api["identity"]),
        ("worker", &worker["identity"]),
        ("dataset", &data["producer"]["identity"]),
        ("business", &business["process"]),
    ];
    let processes = entries
        .into_iter()
        .map(|(name, id)| {
            Ok(json!({"name":name,"identity":common::validate_process_identity(id)?}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"format_version":1,"scope_id":runtime["scope_id"],
        "runtime_sha256":files["runtime"]["sha256"],"processes":processes}))
}

/// 只解析实际历史，不查询当年 PID 活体。
fn storage_history(
    backend: &Path,
    seed: &Path,
    storage: &Value,
    admission: &Value,
) -> Result<Value> {
    let original = common::read_bound(backend, admission, "候选导出原准入")?;
    let tree = &original["admission"]["storage_evidence"]["rustfs_tree"];
    common::bound_file(backend, tree, "原候选 RustFS 进程树")?;
    select_storage(&query::storage_history(backend, seed)?, storage, tree)
}

// 历史只投影四项物理身份；现场还必须单独绑定同代准入的原树收据。
fn select_storage(history: &Value, storage: &Value, tree: &Value) -> Result<Value> {
    document::exact(storage, &["rustfs", "redis"], "候选完整存储")?;
    let mut rustfs = document::exact(
        &storage["rustfs"],
        &[
            "identity",
            "sha256",
            "process_receipt",
            "launch_receipt",
            "tree",
        ],
        "候选 RustFS 身份",
    )?
    .clone();
    if !tree.is_object() || rustfs.remove("tree").as_ref() != Some(tree) {
        return Err("候选导出 RustFS 进程树与原准入不一致".into());
    }
    let physical = json!({"rustfs":rustfs,"redis":storage["redis"]});
    let selected = document::array(history, "原 seed 完整历史")?
        .iter()
        .filter(|entry| entry["value"] == physical)
        .collect::<Vec<_>>();
    let [record] = &selected[..] else {
        return Err("候选导出的物理存储身份未唯一出现在原 seed 代次历史中".into());
    };
    Ok((*record).clone())
}

#[cfg(windows)]
fn held_storage_tools(backend: &Path, admission: &Value, storage: &Value) -> Result<Inputs> {
    let runtime = common::read_bound(
        backend,
        &admission["admission"]["storage_evidence"]["redis_runtime"],
        "候选原 Redis 运行收据",
    )?;
    let launch = common::read_bound(backend, &runtime["launch"], "候选原 Redis 启动请求")?;
    let tool = &storage["redis"]["tool"];
    if launch["request"]["tool"] != *tool {
        return Err("候选持有的 Redis 工具不同于原启动登记".into());
    }
    let redis = PathBuf::from(document::text(&tool["path"], "Redis 映像")?);
    let parent = redis.parent().ok_or("Redis 映像缺少父目录")?;
    let mut files = vec![
        PathBuf::from(document::text(
            &launch["coordinator"]["path"],
            "Redis 监督器",
        )?),
        PathBuf::from(document::text(
            &storage["rustfs"]["identity"]["executable"],
            "RustFS 映像",
        )?),
        redis.clone(),
    ];
    for name in document::object(&tool["dlls"], "Redis 依赖库")?.keys() {
        if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name)) {
            return Err("Redis 依赖库必须使用单个文件名".into());
        }
        files.push(parent.join(name));
    }
    Inputs::open(files)
}

fn guarded_files(
    backend: &Path,
    snapshot: &Value,
    selected: &Value,
    tools: &Value,
) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    paths.insert(common::bound_file(
        backend,
        &snapshot["storage"]["rustfs"]["tree"],
        "候选 RustFS 树原件",
    )?);
    for field in [
        "stop",
        "source_runtime",
        "admission",
        "stop_before",
        "stop_after",
        "quiescence",
        "seed_manifest",
        "storage_state",
    ] {
        paths.insert(common::bound_file(
            backend,
            &snapshot[field],
            "候选导出原件",
        )?);
    }
    let files = &snapshot["admission_files"];
    for field in ["runtime", "build", "private_environment"] {
        paths.insert(common::bound_file(backend, &files[field], "候选导出原件")?);
    }
    for database in document::array(&selected["databases"], "候选导出四库")? {
        paths.insert(common::common_file(
            backend,
            Path::new(document::text(&database["defaults_file"], "原 MySQL 文件")?),
            "原 MySQL 文件",
        )?);
    }
    for name in ["mysql", "mysqldump"] {
        paths.insert(PathBuf::from(document::text(
            &tools[name]["path"],
            "原 Windows 导出工具",
        )?));
    }
    Ok(paths)
}

fn admission_files(backend: &Path, record: &Value, intent: &Value) -> Result<Value> {
    let admission = &intent["admission"];
    Ok(json!({
        "runtime":admission["runtime"],"build":admission["backend_build"],
        "producer":admission["dataset_producer"],"processes":{
            "api":admission["roles"]["api"]["process"],"worker":admission["roles"]["worker"]["process"]
        },
        "business":common::read_bound(backend, &record["source_runtime"], "原业务核验封口")?["producer"],
        "review":admission["review"],"private_environment":intent["private_environment"],
    }))
}

pub(super) fn check_frozen_stop(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    held: Option<&crate::recovery::fixture_control::artifact::runtime::HeldRuntime>,
) -> Result<()> {
    let stop = crate::recovery::source::evidence::control::candidate_direct::verify_frozen_stop(
        backend,
        &snapshot["stop"],
        held,
    )?;
    check_stop_record(backend, paths, snapshot, &stop)
}

pub(super) fn check_stopped(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    stopped: &StoppedCandidate<'_>,
) -> Result<()> {
    stopped.boundary()?;
    if common::read_bound(backend, &snapshot["stop"], "原候选导出 STOP")? != *stopped.stop() {
        return Err("恢复使用的来源停止结果不属于同一锁和代次".into());
    }
    check_stop_record(backend, paths, snapshot, stopped.stop())
}

fn check_stop_record(backend: &Path, paths: &Paths, snapshot: &Value, stop: &Value) -> Result<()> {
    document::exact(
        snapshot,
        &[
            "stop",
            "source_runtime",
            "admission",
            "admission_files",
            "stop_before",
            "stop_after",
            "quiescence",
            "runtime_roles",
            "seed_manifest",
            "storage_state",
            "storage",
            "storage_history",
        ],
        "候选导出原 STOP 快照",
    )?;
    if [
        ("source_runtime", "source_runtime"),
        ("candidate_admission", "admission"),
        ("stop_before", "stop_before"),
        ("after", "stop_after"),
        ("runtime_evidence", "quiescence"),
        ("runtime_roles", "runtime_roles"),
    ]
    .into_iter()
    .any(|(field, saved)| stop[field] != snapshot[saved])
    {
        return Err("候选冻结导出未绑定同一正式 STOP 的原证据".into());
    }
    let original = common::read_bound(backend, &snapshot["admission"], "候选冻结原准入意图")?;
    let input = &original["admission"];
    if input["service_manifest"] != snapshot["seed_manifest"]
        || input["service_state"] != snapshot["storage_state"]
        || Path::new(document::text(
            &input["service_state"]["path"],
            "候选历史原状态路径",
        )?) != paths.seed.join("state.json")
        || storage_history(
            backend,
            &paths.seed,
            &snapshot["storage"],
            &snapshot["admission"],
        )? != snapshot["storage_history"]
    {
        return Err(" 候选冻结导出没有保留原 seed 的完整登记存储代次".into());
    }
    let raw = common::common_file(backend, &paths.seed_state(), "原 seed 状态原件副本")?;
    let digest = crate::recovery::clone::native::digest::file(&raw)?;
    if snapshot["storage_state"]["bytes"].as_u64() != Some(digest.bytes)
        || snapshot["storage_state"]["sha256"] != digest.sha256
    {
        return Err("原 seed 历史登记状态字节与原 STOP 准入不同".into());
    }
    Ok(())
}

pub(super) fn check_frozen_request(
    backend: &Path,
    paths: &Paths,
    snapshot: &Value,
    request: &Value,
) -> Result<()> {
    let intent = common::read_bound(backend, &snapshot["admission"], "候选冻结原准入意图")?;
    let original = &intent["admission"];
    let stop = common::read_bound(backend, &snapshot["stop"], "候选冻结原 STOP")?;
    let files = admission_files(backend, &stop, &intent)?;
    if files != snapshot["admission_files"] {
        return Err("候选冻结导出使用了另一批原始构建或生产者证据".into());
    }
    let execution = input::execution_backend(backend, request)?;
    let plan = common::read_bound(&execution, &original["dataset_plan"], "候选冻结原数据计划")?;
    let registered = common::read_bound(backend, &original["registration"], "原候选初始化登记")?;
    let configuration = &intent["api_configuration"];
    let mut selected = selected(&plan["source"], configuration)?;
    let declared = request_databases(&selected["databases"])?;
    let actual = request_databases(&request["source"]["databases"])?;
    if actual != declared {
        return Err("候选冻结导出四库与原数据计划物理目标不同".into());
    }
    selected["databases"] = request["source"]["databases"].clone();
    let dataset = common::read_bound(&execution, &files["producer"], "候选冻结原数据生产者")?;
    let build = common::read_bound(backend, &files["build"], "候选冻结原产品构建")?;
    let review = review_value(backend, &files["review"])?;
    let expected = json!({
        "format_version":1,"kind":input::CANDIDATE_REQUEST,"id":selected["scope_id"],"source":selected,
        "tools":tools(&review,&plan)?,"backend_build":files["build"],
        "maintenance_build":request["maintenance_build"],
        "worktree_fingerprint":build["sources"]["full"]["source"]["worktree_fingerprint"],
        "runtime":files["runtime"],"processes":files["processes"],
        "producers_registry":common::binding(&paths.producers())?,"max_object_bytes":OBJECT_BYTES
    });
    let original_request =
        common::read_bound(backend, &registered["request"], "候选原初始化私有请求")?;
    if *request != expected
        || request["maintenance_build"] != original_request["maintenance_build"]
        || request_databases(&original_request["target"]["databases"])? != actual
        || common::read_bound(backend, &request["producers_registry"], "原真实生产者清单")?
            != registry(backend, snapshot, &dataset)?
    {
        return Err("候选冻结导出私有配置、实际构建或生产者身份被替换".into());
    }
    Ok(())
}

fn request_databases(value: &Value) -> Result<BTreeMap<&str, &Value>> {
    let mut entries = BTreeMap::new();
    for row in document::array(value, "候选导出物理数据库")? {
        if entries
            .insert(document::text(&row["key"], "物理数据库键")?, row)
            .is_some()
        {
            return Err("候选导出实际数据库标识重复".into());
        }
    }
    if entries.len() != 4 {
        return Err("候选正式备份只接受原四个分离的实际数据库".into());
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_export_matches_unique_physical_history_and_bound_tree() {
        let tree = json!({"path":"rustfs-tree.json","bytes":7,"sha256":"a".repeat(64)});
        let record = json!({"value":{"rustfs":{"identity":{"pid":42,"started":"100"},"sha256":"binary",
            "process_receipt":{"sha256":"process"},"launch_receipt":{"sha256":"launch"}},
            "redis":{"run_id":"run","port":1234}},"runtime":null});
        let mut actual = record["value"].clone();
        actual["rustfs"]["tree"] = tree.clone();
        let original = actual.clone();
        let history = json!([record]);
        assert_eq!(select_storage(&history, &actual, &tree).unwrap(), record);
        assert_eq!(actual, original);
        assert!(select_storage(&json!([record, record]), &actual, &tree).is_err());
        assert!(select_storage(&json!([]), &actual, &tree).is_err());
        assert!(select_storage(&history, &record["value"], &tree).is_err());
        for path in [
            "/rustfs/identity/started",
            "/rustfs/process_receipt/sha256",
            "/rustfs/launch_receipt/sha256",
            "/rustfs/sha256",
            "/rustfs/tree/sha256",
            "/redis/run_id",
        ] {
            let mut changed = actual.clone();
            *changed.pointer_mut(path).unwrap() = json!("other");
            assert!(select_storage(&history, &changed, &tree).is_err(), "{path}");
        }
        actual["rustfs"]["unknown"] = json!(true);
        assert!(select_storage(&history, &actual, &tree).is_err());
    }
}
