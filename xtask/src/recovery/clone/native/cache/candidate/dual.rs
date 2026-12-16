//! 仅供 r4 双服务后继。上层持有原件和服务锁，核对签收请求及新 RustFS。
//! 此处只允许一次新 Redis 启动。任何结果不明都保留原目录，不写归属标记。
use super::super::{host_control, host_start, markers, model, observe_retained_markers, windows};
use crate::{
    Result,
    recovery::clone::native::{digest, json as document, resources::common},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in crate::recovery) fn preflight(
    backend: &Path,
    seed: &Path,
    child: &Path,
    terminal: &Value,
    successor: &Value,
) -> Result<()> {
    if child.try_exists()? {
        return Err("缓存后继预检时子账本已存在，禁止重复启动".into());
    }
    preflight_existing(backend, seed, child, terminal, successor)
}

pub(in crate::recovery) fn preflight_existing(
    backend: &Path,
    seed: &Path,
    child: &Path,
    terminal: &Value,
    successor: &Value,
) -> Result<()> {
    let plan = Plan::load(backend, seed, child, terminal, successor, true)?;
    if plan.output.try_exists()? {
        return Err("缓存启动目录不为空".into());
    }
    Ok(())
}

pub(in crate::recovery) fn start(
    backend: &Path,
    seed: &Path,
    child: &Path,
    terminal: &Value,
    successor_request: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    guarded(guard, || {
        let plan = Plan::load(backend, seed, child, terminal, successor_request, true)?;
        guard()?;
        common::local_directory(backend, child, "双事故子账本")?;
        common::ensure_new_directory(backend, &plan.output, "双事故 Redis 后继")?;
        crate::windows_acl::secure_directory(&plan.output)?;
        let runtime = guarded(guard, || {
            host_start::start(
                backend,
                &plan.request,
                &plan.environment,
                &plan.output,
                guard,
            )
        })?;
        plan.observe(backend, &runtime, guard)
    })
}

pub(in crate::recovery) fn history(
    backend: &Path,
    seed: &Path,
    child: &Path,
    terminal: &Value,
    successor_request: &Value,
    result: &Value,
) -> Result<()> {
    let plan = Plan::load(backend, seed, child, terminal, successor_request, false)?;
    let runtime = common::read_bound(backend, &result["runtime"], "双事故 Redis 后继登记")?;
    if plan.receipt(backend, &runtime)? != *result {
        return Err("双事故缓存后继历史签收与原始登记不符".into());
    }
    Ok(())
}
pub(in crate::recovery) fn verify(
    backend: &Path,
    seed: &Path,
    child: &Path,
    terminal: &Value,
    successor_request: &Value,
    result: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<()> {
    guarded(guard, || {
        let plan = Plan::load(backend, seed, child, terminal, successor_request, false)?;
        let runtime = common::read_bound(backend, &result["runtime"], "双事故 Redis 后继登记")?;
        if plan.receipt(backend, &runtime)? != *result
            || plan.observe(backend, &runtime, guard)? != *result
        {
            return Err("双事故缓存后继代次、签收绑定或三侧空前像发生变化".into());
        }
        Ok(())
    })
}

fn guarded<T>(guard: &dyn Fn() -> Result<()>, action: impl FnOnce() -> Result<T>) -> Result<T> {
    guard()?;
    match (action(), guard()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => Err(format!("{error}；Redis 后继终检同时失败：{check}").into()),
    }
}

struct Plan {
    output: PathBuf,
    terminal_hash: String,
    successor_hash: String,
    previous: Value,
    request: Value,
    environment: Value,
    scopes: [Value; 3],
}

impl Plan {
    fn load(
        backend: &Path,
        seed: &Path,
        child: &Path,
        terminal: &Value,
        successor: &Value,
        before_start: bool,
    ) -> Result<Self> {
        let export = seed.join("candidate-source-export");
        if child != export.join("dual-successor") {
            return Err("缓存后继必须使用原服务的双事故子账本".into());
        }
        if child.try_exists()? {
            common::local_directory(backend, child, "双事故子账本")?;
        } else if !before_start {
            return Err("双事故子账本不存在".into());
        }
        let original = common::read_bound(backend, &terminal["original_request"], "原候选请求")?;
        let relation =
            common::read_bound(backend, &successor["candidate_relationship"], "后继关系")?;
        common::bound_file(backend, &successor["successor_runtime"], "后继运行环境")?;
        check_inputs(terminal, &original, successor, &relation)?;
        let files = document::array(&terminal["files"], "原事故输入")?;
        let original_file = |path: &Path| -> Result<Value> {
            let binding = common::binding(&common::common_file(backend, path, "原事故文件")?)?;
            if !files.contains(&binding) {
                return Err("原缓存文件缺少事故签收或摘要变化".into());
            }
            Ok(binding)
        };
        let state = original_file(&seed.join("state.json"))?;
        let previous_root = export.join("redis-successor");
        let directory = previous_root.join("redis");
        let receipts = &terminal["redis"]["receipts"];
        if terminal["service_manifest"] != original_file(&seed.join("manifest.json"))?
            || terminal["source_export"]
                != original_file(&export.join("resumed/results/0001.json"))?
            || receipts["request"] != original_file(&directory.join("request.json"))?
            || receipts["runtime"] != original_file(&directory.join("runtime.json"))?
            || receipts["restart_result"] != original_file(&previous_root.join("result.json"))?
        {
            return Err("双事故原服务、导出、缓存代次或登记不一致".into());
        }
        let read = |v: &Value| common::read_bound(backend, v, "原缓存后继依据");
        let start = read(&original_file(&previous_root.join("start.json"))?)?;
        let incident = read(&start["observation"])?;
        let first = super::history(backend, &incident["incident"]["registration"])?;
        let previous = read(&receipts["runtime"])?;
        let original_request = read(&receipts["request"])?;
        if next_request(first.request, &first.runtime)? != original_request
            || previous["redis"] != receipts["redis"]
            || Path::new(document::text(&previous["output"], "原缓存目录")?) != directory
            || first.loss != incident["incident"]["source_loss"]
        {
            return Err("原缓存后继不是原受管请求的唯一前驱转换".into());
        }
        let request = next_request(original_request.clone(), &previous)?;
        model::validate(backend, &request, true)?;
        let state = read(&state)?;
        let environment = read(&state["attempts"][1]["sources"]["environment"])?;
        let source = read(&read(&terminal["source_export"])?["source_request"])?;
        let after = read(&first.loss["after"])?;
        let scopes = scopes(&source, &after, &original, successor)?;
        // 新代上线后端口必须归新进程，旧代仅核对已签收的失败和退出双收据。
        let closed =
            host_control::accepted_failure(backend, &original_request, &previous, before_start)?;
        if closed != terminal["redis"]["terminal"]
            || closed["kind"] != "windows-redis-accepted-failure"
            || closed["runtime"] != receipts["runtime"]
            || closed["windows_closed"]["process"] != previous["process"]
            || closed["windows_closed"]["supervisor"] != previous["supervisor"]
            || !environment["environment"].is_object()
        {
            return Err("原 Redis 退出依据、代次或私有配置变化".into());
        }
        Ok(Self {
            output: child.join("redis"),
            terminal_hash: digest::plan_hash(terminal)?,
            successor_hash: digest::plan_hash(successor)?,
            previous,
            request,
            environment: environment["environment"].clone(),
            scopes,
        })
    }

    fn receipt(&self, backend: &Path, runtime: &Value) -> Result<Value> {
        let path = self.output.join("runtime.json");
        let request = common::binding(&self.output.join("request.json"))?;
        let binding = common::binding(&path)?;
        check_generation(&self.previous, runtime)?;
        if Path::new(document::text(&runtime["output"], "缓存后继目录")?) != self.output
            || runtime["request_sha256"] != digest::plan_hash(&self.request)?
            || runtime["redis"]["port"] != self.request["port"]
            || common::read_bound(backend, &request, "后继请求")? != self.request
            || common::read_bound(backend, &binding, "后继运行收据")? != *runtime
            || windows::predecessor_request(backend, &path, runtime)? != self.request
        {
            return Err("Redis 后继请求、进程签收或端口不一致".into());
        }
        let [seed, original, successor] = &self.scopes;
        Ok(
            json!({"format_version":1,"kind":"candidate-dual-redis-started",
            "terminal_sha256":self.terminal_hash,"successor_request_sha256":self.successor_hash,
            "request":request,"runtime":binding,"redis":runtime["redis"],
            "empty":{"seed":empty(runtime,seed)?,"previous_candidate":empty(runtime,original)?,
                "candidate":empty(runtime,successor)?},"automatic_retry":false,"remote_writes":0}),
        )
    }

    fn observe(
        &self,
        backend: &Path,
        runtime: &Value,
        guard: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let receipt = self.receipt(backend, runtime)?;
        let live = || {
            guarded(guard, || {
                if host_control::observe(backend, &self.request, runtime)? != *runtime {
                    return Err("Redis 后继进程或认证事实变化".into());
                }
                Ok(())
            })
        };
        live()?;
        for (name, scope) in ["seed", "previous_candidate", "candidate"]
            .into_iter()
            .zip(&self.scopes)
        {
            let observed = guarded(guard, || {
                observe_retained_markers(backend, &self.request, runtime, scope)
            })?;
            require_empty(name, &receipt["empty"][name], &observed)?;
        }
        live()?;
        if self.receipt(backend, runtime)? != receipt {
            return Err("Redis 后继观察期间请求或收据变化".into());
        }
        Ok(receipt)
    }
}

fn check_inputs(terminal: &Value, old: &Value, new: &Value, relation: &Value) -> Result<()> {
    if terminal["format_version"] != 1
        || terminal["kind"] != "candidate-dual-service-terminal"
        || terminal["remote_writes"] != 0
        || terminal["restart_authorized"] != false
        || terminal.get("normal_shutdown_proof") != Some(&Value::Null)
        || !terminal["rustfs"]["stopped"].is_object()
        || old["format_version"] != 1
        || old["kind"] != "devex-clone-fresh-target"
        || old["side"] != "candidate"
        || old["target"]["scope_id"] != "fixture-candidate-v1p14r4"
        || new["format_version"] != 2
        || new["kind"] != "devex-clone-fresh-target-successor"
        || new["side"] != "candidate"
        || new["storage"] != old["storage"]
        || relation["source_export"]["result"] != terminal["source_export"]
        || relation["original_relationship"] != old["candidate_relationship"]
        || relation["original_review"] != old["review"]
        || relation["review"] != new["review"]
        || relation["target"]["scope_id"] != new["target"]["scope_id"]
        || relation["target"]["sentinel_key"] != new["reset"]["sentinel_key"]
    {
        return Err("双事故缓存仅接受 r4 原终态、原存储和同源候选后继请求".into());
    }
    Ok(())
}

fn next_request(mut request: Value, runtime: &Value) -> Result<Value> {
    if request["format_version"] != 3
        || request["scope_id"] != "services-fixture-seed-v1p14r4"
        || runtime["request_sha256"] != digest::plan_hash(&request)?
        || !runtime["process"].is_object()
        || !runtime["redis"]["run_id"].is_string()
    {
        return Err("缓存前驱缺少原请求、进程或认证代次".into());
    }
    request["previous_identity"] = runtime["process"].clone();
    request["previous_run_id"] = runtime["redis"]["run_id"].clone();
    Ok(request)
}

fn check_generation(previous: &Value, runtime: &Value) -> Result<()> {
    let started = |value: &Value| -> Result<u64> {
        Ok(document::text(&value["started"], "Redis 进程创建刻度")?.parse()?)
    };
    if !model::matches(&runtime["redis"]["run_id"], r"^[a-f0-9]{40}$")?
        || runtime["redis"]["run_id"] == previous["redis"]["run_id"]
        || runtime["redis"]["run_id"] != runtime["facts"]["run_id"]
        || started(&runtime["supervisor"])? <= started(&previous["process"])?
        || started(&runtime["process"])? <= started(&runtime["supervisor"])?
    {
        return Err("Redis 双事故后继必须为独立的新监督器和认证代次".into());
    }
    Ok(())
}

fn scopes(
    source: &Value,
    after: &Value,
    original: &Value,
    successor: &Value,
) -> Result<[Value; 3]> {
    let marker = |scope: &str, sentinel: &str| -> Result<Value> {
        common::scope_id(scope)?;
        if !sentinel
            .strip_prefix("devex-fresh:")
            .is_some_and(|id| !id.is_empty())
        {
            return Err("Redis 哨兵不是已登记的原始格式".into());
        }
        Ok(
            json!({"ownership_key":format!("ryframe:{{{scope}}}:.ryframe-owner"),
            "ownership_value":format!("ryframe-owner:v1:{scope}:redis"),
            "sentinel_key":format!("ryframe:devex-fresh:{scope}:sentinel"),"sentinel_value":sentinel}),
        )
    };
    let candidate = |value: &Value| -> Result<Value> {
        let scope = document::text(&value["target"]["scope_id"], "候选范围")?;
        let id = document::text(&value["id"], "候选请求 ID")?;
        let result = marker(scope, &format!("devex-fresh:{id}"))?;
        if result["sentinel_key"] != value["reset"]["sentinel_key"]
            || result["sentinel_value"] != value["reset"]["sentinel_value"]
        {
            return Err("候选哨兵与原请求不一致".into());
        }
        Ok(result)
    };
    let seed = marker(
        document::text(&source["source"]["scope_id"], "原来源范围")?,
        document::text(&after["image"]["redis"]["sentinel"], "原来源哨兵")?,
    )?;
    let old = candidate(original)?;
    let new = candidate(successor)?;
    if seed["ownership_value"] != after["image"]["redis"]["owner"]
        || seed["sentinel_key"] == old["sentinel_key"]
        || seed["sentinel_key"] == new["sentinel_key"]
        || old["sentinel_key"] == new["sentinel_key"]
    {
        return Err("三侧 Redis 范围重叠或来源归属不符".into());
    }
    Ok([seed, old, new])
}

fn require_empty(name: &str, expected: &Value, observed: &Value) -> Result<()> {
    if expected != observed {
        return Err(format!("Redis {name} 命名空间、归属或哨兵非空或代次不符，禁止写入").into());
    }
    Ok(())
}

fn empty(runtime: &Value, scope: &Value) -> Result<Value> {
    Ok(
        json!({"process":runtime["process"],"run_id":runtime["redis"]["run_id"],
        "markers_sha256":digest::plan_hash(scope)?,"classification":"empty","image":markers::images(scope).0}),
    )
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/cache/candidate/dual.rs"]
mod tests;
