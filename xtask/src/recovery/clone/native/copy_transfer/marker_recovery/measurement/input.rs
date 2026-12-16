//! 只读加载外层已登记并锁定的测量副本。目标计划、观察报告和当前账本均由外侧独立锚定。
use super::super::{combine, common, protected_file};
use super::{
    Document, Evidence, Path, Result, Value, Verified, binding, binding_shape, document, hash,
    history, json, state, text,
};
use crate::recovery::{
    clone::native::target_verify::guard::Inputs,
    inputs::{measurement::intents, reference},
};
use std::path::PathBuf;

/// 这三个文件绑定必须来自受管登记，不能从待验证文档内自取期望摘要。
pub(in crate::recovery) struct Source<'a> {
    pub(in crate::recovery) backend: &'a Path,
    pub(in crate::recovery) run: &'a Path,
    pub(in crate::recovery) plan: &'a Value,
    pub(in crate::recovery) report: &'a Value,
    pub(in crate::recovery) state: &'a Value,
}

struct Held<'a> {
    backend: &'a Path,
    guard: &'a (dyn Fn() -> Result<()> + Sync),
    inputs: Vec<Inputs>,
}

impl Held<'_> {
    fn directory(&mut self, path: &Path) -> Result<()> {
        let path = common::local_directory(self.backend, path, "测量副本原件目录")?;
        self.inputs.push(Inputs::directory(&path)?);
        Ok(())
    }

    fn bound(&mut self, descriptor: &Value, label: &str) -> Result<Document> {
        let expected = binding_shape(descriptor, label)?;
        let file = self.read(&expected.path, label)?;
        if binding(&file) != *descriptor {
            return Err(format!("{label}路径、字节数或摘要变化").into());
        }
        Ok(file)
    }

    fn read(&mut self, path: &Path, label: &str) -> Result<Document> {
        let path = protected_file(self.backend, path)?;
        self.inputs.push(Inputs::open([path.clone()])?);
        document::read(&path, self.backend, label)
    }

    fn check(&self) -> Result<()> {
        (self.guard)()?;
        for held in &self.inputs {
            held.check()?;
        }
        (self.guard)()
    }
}

pub(in crate::recovery) struct Loaded<'a> {
    held: Held<'a>,
    run: &'a Path,
    report_sha256: String,
    original: Original,
    service: Service,
}

impl Source<'_> {
    /// guard 在本次加载和使用期间必须始终验证原锁、控制器及资源归属。此处不获取也不释放锁。
    pub(in crate::recovery) fn load<'a>(
        &'a self,
        guard: &'a (dyn Fn() -> Result<()> + Sync),
    ) -> Result<Loaded<'a>> {
        guard()?;
        let mut held = Held {
            backend: self.backend,
            guard,
            inputs: Vec::new(),
        };
        let result = (|| {
            let report_sha256 = binding_shape(self.report, "登记的 R2 观察")?.sha256;
            held.directory(self.run)?;
            let original = Original::load(&mut held, self)?;
            guard()?;
            let service = Service::load(&mut held, self, &original.registration.value)?;
            Ok((original, service, report_sha256))
        })();
        let (original, service, report_sha256) = combine(result, held.check())?;
        let loaded = Loaded {
            held,
            run: self.run,
            report_sha256,
            original,
            service,
        };
        loaded.evidence().verify()?;
        Ok(loaded)
    }
}

impl Loaded<'_> {
    fn evidence(&self) -> Evidence<'_> {
        let source = &self.original;
        let service = &self.service;
        Evidence {
            plan: &source.plan,
            registration: &source.registration,
            request: &source.request,
            initialized: &source.initialized,
            report: &source.report,
            report_sha256: &self.report_sha256,
            before: &source.before,
            first: &source.first,
            last: &source.last,
            manifest: &service.manifest,
            state: &service.state,
            storage: &service.storage,
            cache: &service.cache,
            redis_request: &service.redis_request,
            recover: &service.recover,
            incident: &service.incident,
            restart: &service.restart,
            generation: &service.generation,
            successor_request: &service.successor_request,
        }
    }

    /// 外层在每个真实命令前后调用，另行核实存活进程、端口、认证连接、实时完整像和意图目录。
    pub(in crate::recovery) fn checkpoint(&self) -> Result<()> {
        (self.held.guard)()?;
        for held in &self.held.inputs {
            #[cfg(windows)]
            held.check_identities()?;
            #[cfg(not(windows))]
            held.check()?;
        }
        (self.held.guard)()
    }

    fn boundary(&self) -> Result<()> {
        self.checkpoint()?;
        let result = (|| {
            self.service.history(self.run)?;
            self.original.check_writes(self.held.backend)?;
            Ok(())
        })();
        combine(result, self.held.check())
    }

    /// 仅供同一控制器在同一锁期内调用。失败也核对全部原件，并保留首个错误。
    pub(in crate::recovery) fn with_verified<T>(
        &self,
        body: impl FnOnce(&Evidence<'_>, &Verified<'_>) -> Result<T>,
    ) -> Result<T> {
        self.boundary()?;
        let result = (|| {
            let evidence = self.evidence();
            let model = evidence.verify()?;
            body(&evidence, &model)
        })();
        combine(result, self.boundary())
    }
}

struct Original {
    plan: Document,
    registration: Document,
    request: Document,
    initialized: Document,
    report: Document,
    before: Document,
    first: Document,
    last: Document,
    observation_request: Document,
    reference: Document,
    backup: Document,
    manifest: Document,
}

impl Original {
    fn load(held: &mut Held<'_>, source: &Source<'_>) -> Result<Self> {
        let plan = held.bound(source.plan, "原目标计划")?;
        let report = held.bound(source.report, "原中断观察")?;
        let observation_request = held.bound(&report.value["request"], "原中断观察请求")?;
        let request_data = &observation_request.value;
        let observation = &report.value["observation"];
        let bindings = &observation["bindings"];
        let reference = held.bound(&request_data["reference_plan"], "独立测量参考计划")?;
        let envelope = &reference.value;
        let original = &envelope["reference_plan"];
        let work = Path::new(text(&original["work_dir"], "原 R2 目录")?);
        let failed = held.bound(&request_data["failed"], "R2 失败收据")?;
        let failure = &failed.value;
        let runtime = held.bound(&request_data["runtime_registration"], "原 R2 运行登记")?;
        if request_data["kind"] != "observe-interrupted-copy"
            || request_data["format_version"] != 1
            || request_data["target_plan"] != *source.plan
            || request_data["failed"] != observation["failed"]
            || request_data["runtime_registration"] != bindings["runtime_registration"]
            || !reference::is_independent_b1(envelope)
            || envelope["format_version"] != 1
            || original["target_side"] != "candidate"
            || original["target"]["scope_id"] != plan.value["product_plan"]["scope_id"]
            || plan.value["reference_plan_sha256"] != hash(envelope)?
            || runtime.value["kind"] != "restore-runtime-registration"
            || runtime.value["format_version"] != 2
            || runtime.value["reference_plan"] != request_data["reference_plan"]
            || runtime.value["target_plan"] != *source.plan
            || failed.path != work.join("restore-candidate.json")
            || work.parent() != report.path.parent()
            || failure["plan_sha256"] != hash(original)?
            || failure["resource_images"]["before"] != observation["before"]
            || failure["backup_receipt"] != plan.value["backup_receipt"]
            || [
                "target_plan",
                "target_side",
                "runtime_registration",
                "backup_receipt",
                "begin_receipt",
                "record",
            ]
            .iter()
            .any(|k| failure[*k] != bindings[*k])
        {
            return Err("原观察与 R2 失败、运行登记、独立参考计划或目标计划不同".into());
        }
        held.directory(work)?;
        held.bound(&bindings["begin_receipt"], "原开始收据")?;
        held.bound(&bindings["record"], "原开始记录")?;
        let backup = held.bound(&bindings["backup_receipt"], "原备份收据")?;
        let manifest = held.bound(&observation["manifest"], "原备份清单")?;
        if backup.value["result"]["manifest"] != binding(&manifest) {
            return Err("原观察与备份收据不是同一清单".into());
        }
        let fresh = &plan.value["fresh_target"];
        let registration = held.bound(&fresh["registration"], "原初始化登记")?;
        let registered = &registration.value;
        let request = held.bound(&registered["request"], "原初始化请求")?;
        let initialized = held.bound(&fresh["initialized"], "原初始化后像")?;
        let target = Path::new(text(&registered["target_directory"], "原初始化目录")?);
        if registered["storage_run"]["path"] != json!(source.run)
            || request_data["execution_root"] != request.value["execution_backend"]["path"]
            || registration.path.parent() != target.parent()
            || target.file_name() != Some("target".as_ref())
        {
            return Err("测量副本原执行根、目标初始化或夹具登记目录不同".into());
        }
        held.directory(target)?;
        let before = held.bound(&observation["before"], "R2 写入前像")?;
        let seen = &observation["observed"];
        let first = held.bound(&seen["first"]["resource_image"], "原观察首像")?;
        let last = held.bound(&seen["last"]["resource_image"], "原观察末像")?;
        check_image_paths(work, &report.path, &before.path, &first.path, &last.path)?;
        Ok(Self {
            plan,
            registration,
            request,
            initialized,
            report,
            before,
            first,
            last,
            observation_request,
            reference,
            backup,
            manifest,
        })
    }

    fn check_writes(&self, backend: &Path) -> Result<()> {
        let input = &self.observation_request.value;
        let writes = intents::interrupted(
            backend,
            &self.reference.value["reference_plan"],
            &self.manifest.value,
            Path::new(text(
                &self.backup.value["result"]["backup_root"],
                "原备份根",
            )?),
            Path::new(text(&input["execution_root"], "原执行根")?),
            intents::InterruptedBindings {
                failed: &input["failed"],
                reconciliation_intent: &input["reconciliation_intent"],
                reconciliation_diagnostic: &input["reconciliation_diagnostic"],
            },
        )?;
        if writes != self.report.value["observation"]["writes"] {
            return Err("R2 原意图、诊断或第 39 个对象的未决登记变化".into());
        }
        Ok(())
    }
}

fn check_image_paths(
    work: &Path,
    report: &Path,
    before: &Path,
    first: &Path,
    last: &Path,
) -> Result<()> {
    let mut name = report.as_os_str().to_owned();
    name.push(".observations");
    let images = PathBuf::from(name);
    if before != work.join("restore-candidate-before/image.json")
        || first != images.join("first/image.json")
        || last != images.join("last/image.json")
    {
        return Err("R2 观察像不属于登记的前像目录或首末目录".into());
    }
    Ok(())
}

struct Service {
    manifest: Document,
    state: Document,
    storage: Document,
    cache: Document,
    redis_request: Document,
    recover: Document,
    incident: Document,
    restart: Document,
    generation: Document,
    successor_request: Document,
}

impl Service {
    fn load(held: &mut Held<'_>, source: &Source<'_>, registration: &Value) -> Result<Self> {
        let run = source.run;
        let manifest = held.bound(&registration["storage_run"]["manifest"], "服务清单")?;
        let state = held.bound(source.state, "接续后服务账本")?;
        if manifest.path != run.join("manifest.json")
            || state.path != run.join("state.json")
            || state::load(run, true)? != state.value
        {
            return Err("测量副本原服务目录与接续登记不一致".into());
        }
        let rows = state::attempts(&state.value)?;
        let [storage_row, cache_row, buckets, recover_row, restart_row] = rows else {
            return Err("测量副本只有首代和已封口的单次接续可用".into());
        };
        let storage = held.bound(&storage_row["result"], "首代存储签收")?;
        let cache = held.bound(&cache_row["result"], "首代缓存签收")?;
        held.bound(&buckets["result"], "首代桶签收")?;
        let recover = held.bound(&recover_row["result"], "事故封口")?;
        let incident = held.bound(&recover.value["evidence"], "事故原证据")?;
        let restart = held.bound(&restart_row["result"], "重启签收")?;
        let generation = held.bound(&restart.value["generation"], "接续代次")?;
        let redis_request = held.bound(&cache_row["sources"]["request"], "首代 Redis 请求")?;
        let successor_request =
            held.bound(&generation.value["redis"]["request"], "后继 Redis 请求")?;
        for (index, row) in rows.iter().enumerate() {
            let number = u64::try_from(index + 1)?;
            let result = match number {
                2 => Some(&cache.value),
                4 => Some(&recover.value),
                5 => Some(&restart.value),
                _ => None,
            };
            let path = state::controller_path(run, number);
            held.read(&path, "原阶段控制器")?;
            let (controller, _) = state::controller_record(run, number, &running_attempt(row)?)?;
            if result.is_some_and(|value| value["controller"] != controller) {
                return Err("测量副本阶段签收与原控制器不同".into());
            }
        }
        let restored = run.join("lifecycle-0005");
        held.directory(&restored)?;
        let scope = &manifest.value["scope_id"];
        let base_request = held.bound(&storage_row["sources"]["request"], "首代 RustFS 请求")?;
        let latest = held.bound(&generation.value["rustfs"]["request"], "后继 RustFS 请求")?;
        if base_request.path != run.join("rustfs/request.json")
            || latest.path != restored.join("rustfs/request.json")
            || base_request.value != latest.value
            || base_request.value["scope_id"] != *scope
        {
            return Err("测量副本 RustFS 首代与后继请求不同".into());
        }
        check_storage(held, run, &storage.value, scope)?;
        check_storage(
            held,
            &restored,
            &generation.value["rustfs"]["storage"],
            scope,
        )?;
        check_cache(held, run, &cache.value["runtime"], &redis_request.value)?;
        check_cache(
            held,
            &restored,
            &generation.value["redis"]["runtime"],
            &successor_request.value,
        )?;
        let failure = &incident.value["observation"]["evidence"]["redis_incident"];
        for field in ["failure", "exit"] {
            held.bound(&failure["windows_closed"][field], "首代 Redis 双收据")?;
        }
        Ok(Self {
            manifest,
            state,
            storage,
            cache,
            redis_request,
            recover,
            incident,
            restart,
            generation,
            successor_request,
        })
    }

    fn history(&self, run: &Path) -> Result<()> {
        if state::load(run, true)? != self.state.value {
            return Err("测量副本服务账本或结果在持锁期间变化".into());
        }
        let history = history::validate(run, &self.state.value, true, true)?;
        if history["active_generation"] != binding(&self.restart)
            || history["closed"] != false
            || history["initial_complete"] != true
            || history["unsettled"] != json!([])
            || ["external_recovery", "restart_predecessor"]
                .iter()
                .any(|key| history.get(*key) != Some(&Value::Null))
        {
            return Err("测量副本事故封口与最新有效服务代次不同".into());
        }
        Ok(())
    }
}

fn running_attempt(row: &Value) -> Result<Value> {
    if row["status"] != "passed"
        || !row["result"].is_object()
        || !row["finished_at"].is_string()
        || row.get("error_type") != Some(&Value::Null)
    {
        return Err("测量副本原控制器缺少已封口的成功阶段".into());
    }
    let mut running = row.clone();
    running["status"] = json!("running");
    running["result"] = Value::Null;
    running["finished_at"] = Value::Null;
    Ok(running)
}

fn check_storage(held: &mut Held<'_>, root: &Path, storage: &Value, scope: &Value) -> Result<()> {
    let directory = root.join("rustfs");
    held.directory(&directory)?;
    let tree = held.bound(&storage["tree"], "RustFS 进程树")?;
    let launch = held.bound(&storage["launch_receipt"], "RustFS 启动")?;
    let process = held.bound(&storage["process_receipt"], "RustFS 进程")?;
    if tree.path != directory.join("rustfs-tree.json")
        || process.path != directory.join("process.json")
        || launch.path != directory.join("launch.json")
        || tree.value["kind"] != "full-stack-process-tree"
        || tree.value["role"] != "rustfs"
        || tree.value["format_version"] != 2
        || tree.value["runtime_directory"] != json!(directory)
        || tree.value["process"] != storage["identity"]
        || [&launch, &process]
            .iter()
            .any(|item| item.value["identity"] != storage["identity"])
        || [&launch, &process, &tree]
            .iter()
            .any(|item| item.value["scope_id"] != *scope)
    {
        return Err("测量副本 RustFS 进程、目录或服务范围与登记不同".into());
    }
    Ok(())
}

fn check_cache(held: &mut Held<'_>, root: &Path, runtime: &Value, request: &Value) -> Result<()> {
    let directory = root.join("redis");
    held.directory(&directory)?;
    let current = held.read(&directory.join("runtime.json"), "Redis 运行收据")?;
    let launch = held.bound(&runtime["launch"], "Redis 启动请求")?;
    let process = held.bound(&runtime["process_receipt"], "Redis 进程")?;
    if current.value != *runtime
        || launch.path != directory.join("launch-request.json")
        || process.path != directory.join("process.json")
        || launch.value["request"] != *request
        || launch.value["output"] != json!(directory)
        || process.value["launch"] != runtime["launch"]
        || process.value["supervisor"] != runtime["supervisor"]
        || process.value["process"] != runtime["process"]
    {
        return Err("测量副本 Redis 启动、进程及运行登记不一致".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/clone/native/copy_transfer/marker_recovery/measurement/input.rs"]
mod tests;
