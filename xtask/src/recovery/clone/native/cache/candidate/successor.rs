//! 候选缓存接续只创建一个新进程代次，源端命名空间保持为空。
use super::super::{host_start, markers, observe_retained_markers, restore_retained_markers};
use super::{document, history, rejected};
use crate::{
    Result,
    recovery::clone::native::{
        cache::handoff::locks::Storage,
        resources::common,
        target_verify::{
            fresh::registration::{InitializedSource, Workspace},
            guard::Generation,
        },
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in super::super) fn execute(backend: &Path, args: &Value) -> Result<Value> {
    document::exact(
        args,
        &["observation", "write", "source_policy", "operation"],
        "受管候选缓存",
    )?;
    if args["write"] != true
        || args["source_policy"] != "seal-lost-never-resume"
        || !matches!(
            args["operation"].as_str(),
            Some("start" | "restore-markers" | "reconcile")
        )
    {
        return Err(rejected("候选缓存接续需要明确写授权和封存来源策略"));
    }
    let observation = common::read_bound(backend, &args["observation"], "事故观察")?;
    let incident = &observation["incident"];
    let descriptor = &incident["registration"];
    let reg = common::read_bound(backend, descriptor, "原运行登记")?;
    let target = common::bound_file(backend, &reg["target_plan"], "原计划")?;
    let current = target.parent().ok_or("原计划无目录")?;
    let plan = document::read(&target)?;
    let fresh = &plan["fresh_target"];
    let workspace = common::bound_file(backend, &fresh["registration"], "原初始化")?;
    let tr = document::read(&workspace)?;
    let control = Workspace::claim(backend, workspace.parent().ok_or("初始化无目录")?)?;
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
        )?;
        if source.storage != storage.directory || source.environment != fresh["environment"] {
            return Err(rejected("本次缓存接续必须绑定原存储与私有环境"));
        }
        let proof = Proof::read(backend, &storage.directory, &args["observation"])?;
        if proof.target != source.request
            || proof.initialized != source.original
            || proof.observation != observation
        {
            return Err(rejected("候选缓存接续目标与事故原件不一致"));
        }
        let lineage = super::inventory::Lineage::read(
            backend,
            &source.request,
            &storage.directory,
            &tr["storage_run"],
        )?;
        let check = || {
            storage.check()?;
            lineage.check(backend)
        };
        source.check()?;
        check()?;
        let path = common::bound_file(backend, &source.initialized, "原初始化结果")?;
        let owner = Generation::acquire(backend, path.parent().ok_or("初始化目录缺失")?)?;
        let operation = document::text(&args["operation"], "受管接续动作")?;
        let result = (|| {
            let held = proof.hold(&storage.directory, operation)?;
            let guard = || {
                owner.check_initialization_lock()?;
                held.check_identities()?;
                check()
            };
            let receipt = proof.run(operation, &guard)?;
            held.check()?;
            Ok(receipt)
        })();
        let receipt = owner.finish(result)?;
        source.check()?;
        check()?;
        Ok(receipt)
    })();
    control.finish(storage.finish(result))
}

#[path = "successor_guard.rs"]
mod protection;

#[derive(PartialEq)]
struct Proof<'a> {
    backend: &'a Path,
    root: PathBuf,
    binding: Value,
    observation: Value,
    target: Value,
    initialized: Value,
    predecessor: Value,
    request: Value,
    environment: Value,
    seed: Value,
    markers: Value,
}

fn marker(scope: &str, sentinel: &str) -> Result<Value> {
    common::scope_id(scope)?;
    Ok(
        json!({"ownership_key":format!("ryframe:{{{scope}}}:.ryframe-owner"),
      "ownership_value":format!("ryframe-owner:v1:{scope}:redis"),
      "sentinel_key":format!("ryframe:devex-fresh:{scope}:sentinel"),"sentinel_value":sentinel}),
    )
}

fn directory(run: &Path) -> PathBuf {
    run.join("candidate-source-export").join("redis-successor")
}

impl<'a> Proof<'a> {
    fn read(backend: &'a Path, run: &Path, binding: &Value) -> Result<Self> {
        let read = |d: &Value| common::read_bound(backend, d, "候选接续原件");
        let observation = read(binding)?;
        let incident = &observation["incident"];
        let descriptor = &incident["registration"];
        let original = history(backend, descriptor)?;
        let reg = read(descriptor)?;
        let plan = read(&reg["target_plan"])?;
        let tr = read(&plan["fresh_target"]["registration"])?;
        let target = read(&tr["request"])?;
        let initialized = read(&original.initialized)?;
        let export = read(&read(&target["candidate_relationship"])?["source_export"]["result"])?;
        let source = read(&export["source_request"])?;
        let after = read(&original.loss["after"])?;
        let state = read(&tr["storage_run"]["state"])?;
        let env = read(&state["attempts"][1]["sources"]["environment"])?;
        let previous = &original.runtime;
        let expected = json!({"kind":"candidate-cache-interruption","format_version":1,
            "registration":descriptor,"source_loss":original.loss,"initialized":original.initialized,
            "remote_writes":0,"termination":{"kind":"windows-redis-external-termination",
            "runtime":common::binding(&run.join("redis/runtime.json"))?,
            "supervisor":previous["supervisor"],"process":previous["process"],
            "port":original.request["port"],"normal_job_exit_proof":null}});
        let inventory = &observation["inventory"];
        let captured = read(&inventory["receipt"])?;
        protection::verify(backend, &reg, binding, &target, inventory, &captured)?;
        if incident != &expected
            || tr["storage_run"]["path"] != json!(run)
            || observation["kind"] != "candidate-cache-resource-observation"
            || observation["format_version"] != 1
            || observation["remote_writes"] != 0
            || observation["restore_qualified"] != false
            || observation["rustfs"] != export["continuation"]
            || captured["remote_writes"] != 0
            || captured["side"] != "target"
            || captured["scope_id"] != target["target"]["scope_id"]
            || captured["status"] != "side_inventory_captured"
            || inventory["observations"] != initialized["inventory"]["observations"]
            || inventory["objects"] != initialized["objects"]
        {
            return Err(rejected("缓存接续所需事故、原代或四库五桶收据不一致"));
        }
        let seed = marker(
            document::text(&source["source"]["scope_id"], "原来源范围")?,
            document::text(&after["image"]["redis"]["sentinel"], "来源哨兵")?,
        )?;
        let markers = marker(
            document::text(&target["target"]["scope_id"], "候选范围")?,
            document::text(&target["reset"]["sentinel_value"], "候选哨兵")?,
        )?;
        let mut request = original.request;
        request["previous_identity"] = previous["process"].clone();
        request["previous_run_id"] = previous["redis"]["run_id"].clone();
        Ok(Self {
            backend,
            root: directory(run),
            binding: binding.clone(),
            observation,
            target,
            initialized,
            predecessor: original.runtime,
            request,
            environment: env["environment"].clone(),
            seed,
            markers,
        })
    }

    fn bind(&self, name: &str) -> Result<Value> {
        common::binding(&common::common_file(
            self.backend,
            &self.root.join(name),
            "缓存后继原件",
        )?)
    }

    fn load(&self, name: &str) -> Result<Value> {
        common::read_bound(self.backend, &self.bind(name)?, "缓存后继收据")
    }

    fn publish(&self, name: &str, value: &Value) -> Result<Value> {
        let file = self.root.join(name);
        document::publish_new(&file, value, "缓存后继独占发布")?;
        let binding = self.bind(name)?;
        if common::read_bound(self.backend, &binding, "缓存后继发布")? != *value {
            return Err(rejected("缓存后继发布后收据内容不一致"));
        }
        Ok(binding)
    }

    fn start_intent(&self) -> Result<Value> {
        let (device, inode) =
            common::device_inode_for(&self.root, &std::fs::symlink_metadata(&self.root)?)?;
        Ok(
            json!({"format_version":1,"kind":"candidate-cache-start","observation":self.binding,
            "directory":{"path":self.root,"device":device,"inode":inode},
            "previous_run_id":self.predecessor["redis"]["run_id"],"automatic_retry":false,
            "source_resume_allowed":false}),
        )
    }

    fn current(&self) -> Result<Value> {
        common::local_directory(self.backend, &self.root, "缓存后继")?;
        if self.load("start.json")? != self.start_intent()?
            || self.load("redis/request.json")? != self.request
        {
            return Err(rejected("缓存后继意图、原请求或目录身份漂移"));
        }
        let runtime = self.load("redis/runtime.json")?;
        if runtime["output"] != json!(self.root.join("redis"))
            || runtime["redis"]["run_id"] == self.predecessor["redis"]["run_id"]
            || runtime["process"] == self.predecessor["process"]
            || runtime["supervisor"] == self.predecessor["supervisor"]
        {
            return Err(rejected("缓存后继必须是独立且可核验的新代次"));
        }
        Ok(runtime)
    }

    fn require_source_empty(&self, runtime: &Value) -> Result<Value> {
        let source = observe_retained_markers(self.backend, &self.request, runtime, &self.seed)?;
        if markers::classify(&self.seed, &source["image"]) != "before" {
            return Err(rejected("来源命名空间或哨兵非空，禁止接管或写入"));
        }
        Ok(source)
    }

    fn intent(&self, runtime: &Value, before: &Value, seed: &Value) -> Result<Value> {
        let image = |markers: &Value| -> Result<Value> {
            Ok(
                json!({"process":runtime["process"],"run_id":runtime["redis"]["run_id"],
            "markers_sha256":crate::recovery::clone::native::digest::plan_hash(markers)?,
            "classification":"empty","image":super::markers::images(markers).0}),
            )
        };
        if *before != image(&self.markers)? || *seed != image(&self.seed)? {
            return Err(rejected("缓存后继两侧前像必须属于同一新代次且为空"));
        }
        Ok(
            json!({"kind":"candidate-cache-markers","format_version":1,"start":self.bind("start.json")?,
            "runtime":self.bind("redis/runtime.json")?,"request":self.bind("redis/request.json")?,
            "source_empty":seed,"before":before,"after":self.initialized["redis"],"automatic_retry":false}),
        )
    }

    fn run(&self, operation: &str, guard: &impl Fn() -> Result<()>) -> Result<Value> {
        guard()?;
        common::bound_file(self.backend, &self.binding, "原事故盘点")?;
        let incident = &self.observation["incident"];
        if operation == "start" {
            let input = json!({"registration":incident["registration"]});
            if super::interruption(self.backend, &input)? != *incident {
                return Err(rejected("启动前原代外部终止证明变化"));
            }
            common::ensure_new_directory(self.backend, &self.root, "缓存后继账本")?;
            self.publish("start.json", &self.start_intent()?)?;
            let dir = self.root.join("redis");
            common::ensure_new_directory(self.backend, &dir, "缓存后继运行")?;
            let runtime =
                host_start::start(self.backend, &self.request, &self.environment, &dir, guard)?;
            if self.current()? != runtime {
                return Err(rejected("缓存后继启动收据漂移"));
            }
            let seed = self.require_source_empty(&runtime)?;
            let before =
                observe_retained_markers(self.backend, &self.request, &runtime, &self.markers)?;
            let ready = self.intent(&runtime, &before, &seed)?;
            guard()?;
            return self.publish("ready.json", &ready);
        }
        let runtime = self.current()?;
        let ready = self.load("ready.json")?;
        if self.intent(&runtime, &ready["before"], &ready["source_empty"])? != ready
            || self.root.join("result.json").try_exists()?
        {
            return Err(rejected("后继就绪收据不一致或缓存恢复已经发布"));
        }
        let intent = json!({"ready":self.bind("ready.json")?,"operation":"restore-candidate-only","automatic_retry":false});
        self.require_source_empty(&runtime)?;
        let before = &ready["before"];
        if operation == "restore-markers" {
            if observe_retained_markers(self.backend, &self.request, &runtime, &self.markers)?
                != *before
            {
                return Err(rejected("候选缓存不再是原空前像"));
            }
            guard()?;
            self.publish("intent.json", &intent)?;
        } else if operation != "reconcile" {
            return Err(rejected("已登记缓存代次不允许重复启动"));
        }
        let held_intent = crate::recovery::clone::native::target_verify::guard::Inputs::hold_file(
            &self.root.join("intent.json"),
        )?;
        if self.load("intent.json")? != intent {
            return Err(rejected("缓存和解必须精确绑定原写入意图"));
        }
        guard()?;
        if operation == "restore-markers" {
            self.require_source_empty(&runtime)?;
            restore_retained_markers(self.backend, &self.request, &runtime, &self.markers, before)
                .map_err(|_| rejected("原子标记结果未确认，只允许只读和解"))?;
        }
        held_intent.check()?;
        let after = observe_retained_markers(self.backend, &self.request, &runtime, &self.markers)?;
        if after["image"] != self.initialized["redis"]
            || self.load("intent.json")? != intent
            || self.current()? != runtime
            || self.require_source_empty(&runtime)? != ready["source_empty"]
        {
            return Err(rejected("候选两标记后像或来源封存状态不一致，禁止重放"));
        }
        guard()?;
        held_intent.check()?;
        self.publish("result.json",&json!({"format_version":1,"kind":"candidate-cache-restored",
            "intent":self.bind("intent.json")?,"after":after,"operation":operation,"source_resume_allowed":false}))
    }
}
#[path = "successor_evidence.rs"]
mod evidence;
pub(in crate::recovery) use evidence::{for_restore, select, terminal_history};
