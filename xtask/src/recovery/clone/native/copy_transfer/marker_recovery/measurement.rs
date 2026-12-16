//! P16 中断副本的标记核对。仅消费外层在同一锁内核实并持有的文档，不发出命令。
//! 外层仍须验证完整夹具历史、运行登记、目录和控制器，并独立核实登录前的动态现场。
use super::{common, empty_image};
use crate::{
    Result,
    recovery::{
        clone::native::lifecycle::state,
        fixture_control::services::history,
        inputs::document::{self, Document, binding, binding_shape, hash, text},
    },
};
use serde_json::{Value, json};
use std::path::Path;

pub(in crate::recovery) mod input;
pub(in crate::recovery) mod live;
pub(in crate::recovery) mod rebind;
pub(in crate::recovery) mod session;

pub(in crate::recovery) struct Evidence<'a> {
    pub(in crate::recovery) plan: &'a Document,
    pub(in crate::recovery) registration: &'a Document,
    pub(in crate::recovery) request: &'a Document,
    pub(in crate::recovery) initialized: &'a Document,
    pub(in crate::recovery) report: &'a Document,
    pub(in crate::recovery) report_sha256: &'a str,
    pub(in crate::recovery) before: &'a Document,
    pub(in crate::recovery) first: &'a Document,
    pub(in crate::recovery) last: &'a Document,
    pub(in crate::recovery) manifest: &'a Document,
    pub(in crate::recovery) state: &'a Document,
    pub(in crate::recovery) storage: &'a Document,
    pub(in crate::recovery) cache: &'a Document,
    pub(in crate::recovery) redis_request: &'a Document,
    pub(in crate::recovery) recover: &'a Document,
    pub(in crate::recovery) incident: &'a Document,
    pub(in crate::recovery) restart: &'a Document,
    pub(in crate::recovery) generation: &'a Document,
    pub(in crate::recovery) successor_request: &'a Document,
}

pub(in crate::recovery) struct Verified<'a> {
    binding: Value,
    after: &'a Value,
}

impl Verified<'_> {
    pub(in crate::recovery) fn binding(&self) -> &Value {
        &self.binding
    }

    pub(in crate::recovery) fn after(&self) -> &Value {
        self.after
    }

    /// 两次受管读取的现场像已完全一致。空像只记作观察结果，绝不推断此前没有发送过命令。
    fn classify(&self, image: &Value, run: &Path, work: &Path) -> Result<&'static str> {
        check_marker_intents(run, work)?;
        if image == self.after {
            Ok("registered_markers")
        } else if *image == empty_image() {
            Ok("empty")
        } else {
            Err("测量副本 Redis 不是完整空像或原初始化两标记像".into())
        }
    }
}

// 原复制工作目录另有逐条 SQL 和对象意图，由完整盘点逐项核对。这里只拒绝标记操作及其残留。
fn check_marker_intents(run: &Path, work: &Path) -> Result<()> {
    check_marker_layout(run, work, None)
}

fn check_marker_layout(run: &Path, work: &Path, owned: Option<&Path>) -> Result<()> {
    let fixed = run.join("target-cache-markers");
    if owned.is_some_and(|path| path != fixed) {
        return Err("标记操作不属于固定服务运行目录".into());
    }
    let mut found = false;
    for directory in [run, work, &run.join("lifecycle-0005")] {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            if owned.is_some() && directory == run && name == "target-cache-markers" {
                if found || !entry.file_type()?.is_dir() || entry.path() != fixed {
                    return Err("唯一标记操作目录发生变化".into());
                }
                found = true;
                continue;
            }
            let name = name
                .to_str()
                .ok_or("标记意图目录成员不是 UTF-8")?
                .trim_start_matches('.')
                .to_ascii_lowercase();
            if [
                "target-cache-markers",
                "marker-intent.json",
                "markers-after.json",
                "intent.json",
                "resume-redis-markers-",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
                || (directory == run
                    && name.starts_with("lifecycle-")
                    && !matches!(name.as_str(), "lifecycle-0004" | "lifecycle-0005"))
            {
                return Err("原服务或复制目录出现标记操作或未登记代次，保留现场，禁止重放".into());
            }
        }
    }
    if found != owned.is_some() {
        return Err("唯一标记操作目录缺失".into());
    }
    Ok(())
}

impl<'a> Evidence<'a> {
    pub(in crate::recovery) fn verify(&self) -> Result<Verified<'a>> {
        let request = &self.request.value;
        let initialized = &self.initialized.value;
        let registration = &self.registration.value;
        let plan = &self.plan.value;
        let fresh = &plan["fresh_target"];
        let scope = text(&request["target"]["scope_id"], "测量目标范围")?;
        binding_shape(&registration["environment"], "独立环境")?;
        if plan["kind"] != "restore-reference-target-plan"
            || plan["format_version"] != 2
            || plan["target_side"] != "candidate"
            || plan["product_plan"]["scope_id"] != scope
            || fresh["registration"] != binding(self.registration)
            || fresh["initialized"] != binding(self.initialized)
            || registration["kind"] != "devex-clone-fresh-target-registration"
            || registration["format_version"] != 1
            || registration["request"] != binding(self.request)
            || registration["environment"] != fresh["environment"]
            || self.initialized.path
                != Path::new(text(&registration["target_directory"], "原初始化目录")?)
                    .join("initialized.json")
        {
            return Err("测量副本目标计划、请求、初始化登记不一致".into());
        }
        check_initial(request, initialized, &binding(self.request))?;
        self.check_report(&initialized["redis"])?;
        let run = Path::new(text(&registration["storage_run"]["path"], "原夹具目录")?);
        self.check_history(run, scope)?;
        Ok(Verified {
            binding: json!({
                "target_plan":binding(self.plan),"registration":binding(self.registration),
                "request":binding(self.request),"initialized":binding(self.initialized),
                "report":binding(self.report),"state":binding(self.state),
                "incident":binding(self.incident),"restart":binding(self.restart),
                "generation":binding(self.generation),
            }),
            after: &self.initialized.value["redis"],
        })
    }

    fn check_report(&self, expected: &Value) -> Result<()> {
        let report = &self.report.value;
        let observation = &report["observation"];
        let seen = &observation["observed"];
        let state = &seen["state"];
        let writes = &observation["writes"];
        let plan = binding(self.plan);
        if self.report.sha256() != self.report_sha256
            || report["kind"] != "interrupted-copy-observation"
            || report["format_version"] != 1
            || report["remote_writes"] != 0
            || report["original_pid_absent"] != true
            || [
                "authoritative_exit",
                "automatic_retry_permitted",
                "copy_complete",
                "measurement_qualified",
                "restore_qualified",
                "structured_exit_receipt",
                "successor_authorized",
            ]
            .iter()
            .any(|field| report[*field] != false)
            || observation["bindings"]["target_plan"] != plan
            || observation["bindings"]["target_side"] != "candidate"
            || writes["databases"] != 4
            || writes["objects"] != 39
            || writes["created_unverified"] != 38
            || writes["needs_reconciliation"] != 1
            || writes["without_intent"] != 217
            || state["present"] != 39
            || state["missing"] != 217
            || state["original_unresolved"] != 1
            || state["object_39"] != "present_verified"
            || self.first.path == self.last.path
            || self.first.value["image"] != self.last.value["image"]
            || state["image_sha256"] != hash(&self.first.value["image"])?
        {
            return Err("测量副本原中断盘点、目标计划或首末像不一致".into());
        }
        for (receipt, file, phase) in [
            (&observation["before"], self.before, "before"),
            (
                &seen["first"]["resource_image"],
                self.first,
                "failure-after",
            ),
            (&seen["last"]["resource_image"], self.last, "failure-after"),
        ] {
            let image = &file.value;
            if *receipt != binding(file)
                || image["kind"] != "restore-reference-resource-image"
                || image["format_version"] != 1
                || image["phase"] != phase
                || image["target_plan"] != plan
                || image["image"]["redis"] != *expected
            {
                return Err("测量副本原前像或两次中断观察不属于原初始化 Redis 后像".into());
            }
        }
        Ok(())
    }

    fn check_history(&self, run: &Path, scope: &str) -> Result<()> {
        let manifest = &self.manifest.value;
        history::validate_manifest(manifest)?;
        let original = &self.registration.value["storage_run"];
        let service = format!("services-{scope}");
        let request = &self.request.value;
        let ledger = &self.state.value;
        let rows = state::attempts(ledger)?;
        let [storage, cache, buckets, recover, restart] = rows else {
            return Err("测量夹具必须为首代三项、事故封口及唯一后继".into());
        };
        for (index, (row, (stage, mode))) in rows
            .iter()
            .zip([
                ("storage-target", "initial"),
                ("cache-target", "initial"),
                ("fixture-buckets", "prepare"),
                ("fixture-services", "recover"),
                ("fixture-services", "restart"),
            ])
            .enumerate()
        {
            if row["stage"] != stage
                || row["mode"] != mode
                || row["status"] != "passed"
                || row["number"] != index + 1
            {
                return Err("测量夹具首代或接续阶段顺序、状态不符".into());
            }
        }
        let review = &manifest["review"];
        binding_shape(review, "原夹具审阅")?;
        binding_shape(&self.storage.value["tree"], "原 RustFS 进程树")?;
        document::digest(&self.storage.value["sha256"], "原 RustFS 摘要")?;
        common::validate_process_identity(&self.storage.value["identity"])?;
        binding_shape(&storage["sources"]["request"], "原 RustFS 请求")?;
        if !run.is_absolute()
            || self.state.path != run.join("state.json")
            || self.manifest.path != run.join("manifest.json")
            || original["manifest"] != binding(self.manifest)
            || ledger["manifest"] != original["manifest"]
            || manifest["scope_id"] != service
            || manifest["execution_backend"] != request["execution_backend"]["path"]
            || ["path", "bytes", "sha256"]
                .iter()
                .any(|k| review[*k] != request["review"][*k])
            || cache["sources"]["environment"] != self.registration.value["environment"]
            || buckets["sources"]["environment"] != self.registration.value["environment"]
            || cache["sources"]["request"] != binding(self.redis_request)
            || self.redis_request.path != run.join("redis/request.json")
            || storage["result"] != binding(self.storage)
            || cache["result"] != binding(self.cache)
            || recover["result"] != binding(self.recover)
            || restart["result"] != binding(self.restart)
            || recover["sources"]["state_before"] != original["state"]
            || restart["sources"]["restart_predecessor"] != recover["result"]
        {
            return Err("原夹具目录、首代登记或唯一重启来源不一致".into());
        }
        for (count, row) in [(3, recover), (4, restart)] {
            let prefix = binding_shape(&row["sources"]["state_before"], "服务账本前缀")?;
            if prefix.path != self.state.path
                || state::prefix::count(&self.state.raw, prefix.bytes, &prefix.sha256)? != count
            {
                return Err("原夹具账本不是事故封口或后继登记的精确追加前缀".into());
            }
        }
        let storage_result = &self.storage.value;
        let cache_result = &self.cache.value;
        let old = &cache_result["runtime"];
        let original_redis = &self.redis_request.value;
        if cache_result["service"] != "redis"
            || cache_result["remote_writes"] != 0
            || cache_result["request_sha256"] != old["request_sha256"]
            || old["redis"] != request["storage"]["redis"]
            || original_redis["scope_id"] != service
            || ["previous_identity", "previous_run_id"]
                .iter()
                .any(|k| original_redis.get(*k) != Some(&Value::Null))
            || ["identity", "launch_receipt", "process_receipt", "sha256"]
                .iter()
                .any(|k| storage_result[*k] != request["storage"]["rustfs"][*k])
        {
            return Err("原初始化与首代 Redis、RustFS 签收不同".into());
        }
        check_runtime(original_redis, old, &run.join("redis"))?;
        self.check_incident(run, storage, old)?;
        self.check_successor(run, old, restart)
    }

    fn check_incident(&self, run: &Path, storage: &Value, old: &Value) -> Result<()> {
        let result = &self.recover.value;
        let proof = &self.incident.value;
        let observation = &proof["observation"];
        let evidence = &observation["evidence"];
        let incident = &evidence["redis_incident"];
        let closed = &incident["windows_closed"];
        let owner = &self.registration.value["storage_run"]["state"];
        if result["run"] != json!(run)
            || result["remote_writes"] != 0
            || result["resources_deleted"] != false
            || result["operation"] != "recover"
            || result["status"] != "external_termination_reconciled"
            || result["owner"] != *owner
            || result["evidence"] != binding(self.incident)
            || self.incident.path != run.join("lifecycle-0004/external-termination.json")
            || proof["kind"] != "reference-fixture-external-termination"
            || proof["format_version"] != 4
            || proof["run"] != json!(run)
            || proof["owner"] != *owner
            || proof["remote_writes"] != 0
            || proof["resources_deleted"] != false
            || proof.get("normal_shutdown_proof") != Some(&Value::Null)
            || observation["status"] != "external-termination-unreconciled"
            || evidence["kind"] != "windows-mixed-service-termination"
            || evidence["variant"] != "windows-monitor-exited-redis-job-closed"
            || evidence.get("normal_job_exit_proof") != Some(&Value::Null)
            || evidence["rustfs_request"] != storage["sources"]["request"]
            || evidence["rustfs_tree"] != self.storage.value["tree"]
            || evidence["redis_request"] != binding(self.redis_request)
            || incident["kind"] != "windows-redis-accepted-failure"
            || closed["state"] != "stopped"
            || closed["process"] != old["process"]
            || closed["supervisor"] != old["supervisor"]
            || closed["failure"] != incident["bindings"]["redis_failed.json"]
            || closed["exit"] != incident["bindings"]["redis_exited.json"]
            || binding_shape(&closed["failure"], "Redis 失败收据")?.path
                != run.join("redis/failed.json")
            || binding_shape(&closed["exit"], "Redis 退出收据")?.path
                != run.join("redis/exited.json")
        {
            return Err("测量夹具事故未绑定首代服务及原 Redis 双收据".into());
        }
        Ok(())
    }

    fn check_successor(&self, run: &Path, old: &Value, restart: &Value) -> Result<()> {
        let result = &self.restart.value;
        let generation = &self.generation.value;
        let redis = &generation["redis"];
        let new = &redis["runtime"];
        let storage = &generation["rustfs"]["storage"];
        let first = &self.storage.value;
        let output = run.join("lifecycle-0005");
        let previous =
            json!({"kind":"initial","rustfs":binding(self.storage),"redis":binding(self.cache)});
        let mut expected = self.redis_request.value.clone();
        expected["previous_identity"] = old["process"].clone();
        expected["previous_run_id"] = old["redis"]["run_id"].clone();
        if result["run"] != json!(run)
            || result["remote_writes"] != 0
            || result["resources_deleted"] != false
            || result["operation"] != "restart"
            || result["status"] != "services_restarted"
            || result["generation"] != binding(self.generation)
            || self.generation.path != output.join("restart.json")
            || generation["kind"] != "reference-fixture-service-generation"
            || generation["format_version"] != 1
            || generation["run"] != json!(run)
            || generation["attempt"] != 5
            || generation["owner"] != restart["sources"]["state_before"]
            || generation["predecessor"] != binding(self.recover)
            || generation["previous_generation"] != previous
            || result["previous_generation"] != previous
            || generation["controller"] != result["controller"]
            || binding_shape(&generation["controller"], "重启控制器")?.path
                != run.join("controller-0005.json")
            || generation["services"] != json!({"redis":"running","rustfs":"running"})
            || generation["remote_writes"] != 0
            || generation["resources_deleted"] != false
            || storage["sha256"] != first["sha256"]
            || storage["identity"] == first["identity"]
            || redis["request"] != binding(self.successor_request)
            || self.successor_request.path != output.join("redis/request.json")
            || self.successor_request.value != expected
            || new["process"] == old["process"]
            || new["supervisor"] == old["supervisor"]
            || new["redis"]["run_id"] == old["redis"]["run_id"]
        {
            return Err("测量副本服务重启未绑定原请求、首代进程或唯一后继".into());
        }
        common::validate_process_identity(&storage["identity"])?;
        check_runtime(&expected, new, &output.join("redis"))
    }
}

fn check_initial(request: &Value, initialized: &Value, descriptor: &Value) -> Result<()> {
    let scope = text(&request["target"]["scope_id"], "原初始化范围")?;
    common::scope_id(scope)?;
    let id = text(&request["id"], "原初始化编号")?;
    let generation = &initialized["generation"];
    let selected = &generation["selected"];
    let namespace = format!("ryframe:{{{scope}}}:");
    let key = format!("{namespace}.ryframe-owner");
    let owner = format!("ryframe-owner:v1:{scope}:redis");
    let sentinel = format!("devex-fresh:{id}");
    let history = &initialized["history"]["request.json"];
    document::digest(&request["configuration_sha256"], "原配置摘要")?;
    if request["kind"] != "devex-clone-fresh-target"
        || request["format_version"] != 1
        || request["side"] != "candidate"
        || id.is_empty()
        || initialized["format_version"] != 1
        || initialized["status"] != "fresh_target_initialized"
        || initialized["id"] != id
        || initialized["scope_id"] != scope
        || initialized["controlled_generation_never_started"] != true
        || initialized["external_writers_discovered"] != false
        || history["sha256"] != descriptor["sha256"]
        || history["bytes"] != descriptor["bytes"]
        || generation["request_sha256"] != hash(request)?
        || generation["configuration_sha256"] != request["configuration_sha256"]
        || generation["storage"] != request["storage"]
        || selected["scope_id"] != scope
        || selected["redis"]["namespace"] != namespace
        || selected["redis"]["ownership_key"] != key
        || selected["redis"]["ownership_value"] != owner
        || request["reset"]["sentinel_key"] != format!("ryframe:devex-fresh:{scope}:sentinel")
        || request["reset"]["sentinel_value"] != sentinel
        || initialized["redis"] != json!({"keys":[key],"owner":owner,"sentinel":sentinel})
    {
        return Err("测量副本原请求、初始化、Redis 命名空间或两项归属标记不一致".into());
    }
    Ok(())
}

fn check_runtime(request: &Value, runtime: &Value, output: &Path) -> Result<()> {
    let process = common::validate_process_identity(&runtime["process"])?;
    common::validate_process_identity(&runtime["supervisor"])?;
    let tool = &request["tool"];
    let run_id = text(&runtime["facts"]["run_id"], "Redis 运行编号")?;
    document::digest(&tool["sha256"], "Redis 工具摘要")?;
    binding_shape(&request["configuration"], "Redis 配置")?;
    if request["format_version"] != 3
        || runtime["format_version"] != 3
        || runtime["request_sha256"] != hash(request)?
        || runtime["output"] != json!(output)
        || !request["port"]
            .as_u64()
            .is_some_and(|p| (1..=65535).contains(&p))
        || tool["platform"] != "windows"
        || Path::new(text(&process["executable"], "原进程映像")?)
            != Path::new(text(&tool["path"], "Redis 工具")?)
        || run_id.len() != 40
        || !run_id.bytes().all(|b| b.is_ascii_hexdigit())
        || runtime["redis"]
            != json!({"platform":"windows","port":request["port"],
                "pid":process["pid"],"started":process["started"],"executable":tool["path"],
                "sha256":tool["sha256"],"tool":tool,"configuration":request["configuration"],
                "run_id":run_id})
    {
        return Err("测量副本 Redis 请求、配置或运行身份不符".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/copy_transfer/marker_recovery/measurement.rs"]
mod tests;
