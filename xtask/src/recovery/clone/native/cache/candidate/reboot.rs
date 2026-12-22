//! 只从本次已签的 Windows v3 前驱产生同一配置的后继，不写归属标记。
use super::super::{host_control, host_start, model, windows, windows_tool};
use crate::{
    Result,
    recovery::clone::native::{
        digest, json as document, resources::common, target_verify::authority,
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in crate::recovery) struct Cache {
    pub(in crate::recovery) request: Value,
    previous: Value,
    output: PathBuf,
}

impl Cache {
    pub(in crate::recovery) fn read(
        backend: &Path,
        original: &Path,
        child: &Path,
        scope: &str,
        review: &Value,
    ) -> Result<Self> {
        let old = original.join("redis");
        let binding = common::common_file(backend, &old.join("runtime.json"), "缓存前驱运行签收")?;
        let previous = document::read(&binding)?;
        let mut request = windows::predecessor_reboot(backend, &binding, &previous)?;
        if !matches!(
            scope,
            "services-fixture-seed-v1p14r4" | "services-fixture-candidate-v1p16r4"
        ) || request["scope_id"] != scope
            || request["format_version"] != 3
            || request != document::read(&old.join("request.json"))?
            || request["tool"] != review["tools"]["redis_server"]
            || previous["request_sha256"] != digest::plan_hash(&request)?
        {
            return Err("缓存前驱的原始请求、版本或登记工具不同".into());
        }
        let directory = common::directory_identity(backend, &request["directory"])?;
        let base = child
            .parent()
            .and_then(Path::parent)
            .ok_or("缺少原服务根")?;
        if directory != base.join("redis")
            || common::bound_file(backend, &request["configuration"], "冻结缓存配置")?
                != directory.join("redis.conf")
        {
            return Err("缓存接续不属于原数据目录和配置".into());
        }
        request["previous_identity"] = previous["process"].clone();
        request["previous_run_id"] = previous["redis"]["run_id"].clone();
        model::validate(backend, &request, true)?;
        windows_tool::verify_registered(backend, &request["tool"])?;
        Ok(Self {
            request,
            previous,
            output: child.join("redis"),
        })
    }

    pub(in crate::recovery) fn preflight(&self, backend: &Path) -> Result<()> {
        let path = common::directory_identity(backend, &self.request["directory"])?;
        let names = std::fs::read_dir(path)?
            .map(|item| item.map(|f| f.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        if names.len() != 1 || names[0] != "redis.conf" {
            return Err("缓存原目录不再只有冻结配置，必须先核对可能遗留的数据".into());
        }
        let previous = &self.request["previous_identity"];
        common::validate_process_identity(previous)?;
        let pid = u32::try_from(previous["pid"].as_u64().ok_or("原缓存 PID 缺失")?)?;
        if common::process_identity(pid)?.is_some() {
            return Err("原 Redis PID 仍存在或已复用，现有 Windows 启动合同不能接续".into());
        }
        let port = self.request["port"].as_u64().ok_or("原 Redis 端口缺失")?;
        authority::require_closed(&format!("http://127.0.0.1:{port}"))
    }

    pub(in crate::recovery) fn start(
        &self,
        backend: &Path,
        private: &Value,
        guard: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        guard()?;
        self.preflight(backend)?;
        guard()?;
        host_start::start(backend, &self.request, private, &self.output, guard)
    }

    pub(in crate::recovery) fn receipt(
        &self,
        backend: &Path,
        runtime: &Value,
        tool: &Value,
        owner: &Value,
    ) -> Result<Value> {
        let path = self.output.join("runtime.json");
        let frozen = common::binding(&self.output.join("request.json"))?;
        let launch = common::read_bound(backend, &runtime["launch"], "新缓存监督启动请求")?;
        if launch["owner"] != *owner
            || launch["coordinator"] != *tool
            || runtime["supervisor"]["executable"] != tool["path"]
            || common::read_bound(backend, &frozen, "新缓存冻结请求")? != self.request
            || windows::predecessor_request(backend, &path, runtime)? != self.request
        {
            return Err("缓存监督器、冻结启动文件或运行签收不属于本次新代次".into());
        }
        generation(&self.previous, runtime)?;
        Ok(json!({
            "request":frozen,"runtime":common::binding(&path)?,"redis":runtime["redis"]
        }))
    }

    pub(in crate::recovery) fn observe(&self, backend: &Path, runtime: &Value) -> Result<()> {
        if host_control::observe(backend, &self.request, runtime)? != *runtime {
            return Err("新缓存现场与原接受签收不同".into());
        }
        Ok(())
    }
}

fn generation(previous: &Value, runtime: &Value) -> Result<()> {
    let started = |identity: &Value| -> Result<u64> {
        Ok(document::text(&identity["started"], "缓存进程创建时刻")?.parse()?)
    };
    let redis = &runtime["redis"];
    let mut expected = previous["redis"].clone();
    for field in ["pid", "started", "run_id"] {
        expected[field] = redis[field].clone();
    }
    if expected != *redis
        || !model::matches(&redis["run_id"], r"^[a-f0-9]{40}$")?
        || redis["run_id"] == previous["redis"]["run_id"]
        || redis["run_id"] != runtime["facts"]["run_id"]
        || started(&runtime["supervisor"])? <= started(&previous["process"])?
        || started(&runtime["process"])? <= started(&runtime["supervisor"])?
    {
        return Err("新缓存不是同一配置、程序、数据目录及端口上的独立认证代次".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/cache/candidate/reboot.rs"]
mod tests;
