//! 已持有原控制锁、服务运行锁和参考目录锁时，只读复验已批准的第五代现场。
#[cfg(windows)]
use super::{Approved, Held, Path, binding, state};
use super::{Result, Value, document, json};
#[cfg(windows)]
use crate::recovery::{
    clone::native::copy_transfer::observe_running_services,
    fixture_control::services::lifecycle::query,
};
use std::path::PathBuf;

pub(super) struct Service {
    backend: PathBuf,
    endpoint: String,
    rustfs_request: String,
    redis_request: String,
}

impl Service {
    #[cfg(windows)]
    pub(super) fn open(held: &mut Held<'_>, reference: &Value, generation: &Value) -> Result<Self> {
        let reference = held.read(reference, "原测量参考计划")?;
        let plan = &reference.value["reference_plan"];
        if plan["target_side"] != "candidate" {
            return Err("测量服务只接受原独立候选目标".into());
        }
        let rustfs = held.read(&generation["rustfs"]["request"], "第五代 RustFS 请求")?;
        let redis = held.read(&generation["redis"]["request"], "第五代 Redis 请求")?;
        Ok(Self {
            backend: held.backend.to_path_buf(),
            endpoint: document::text(&plan["target"]["s3"]["endpoint"], "原目标对象端点")?
                .to_owned(),
            rustfs_request: document::hash(&rustfs.value)?,
            redis_request: document::hash(&redis.value)?,
        })
    }

    fn sources(&self, context: &Value, sources: &Value, state: &Value) -> Result<()> {
        let current = &context["sources"];
        // 第五次尝试的 state_before 指向事故封口后的前缀，现场须核对已批准的第五次签收后像。
        if context["backend"] != json!(self.backend)
            || current["state_before"] != *state
            || ["review", "bootstrap", "manifest", "environment"]
                .iter()
                .any(|&key| !sources[key].is_object() || current[key] != sources[key])
        {
            return Err("第五代审阅、环境、清单或已签账本绑定变化".into());
        }
        Ok(())
    }

    fn requests(&self, services: &Value) -> Result<()> {
        let requests = &services["requests"];
        if requests["rustfs"]["api_url"].as_str() != Some(self.endpoint.as_str())
            || document::hash(&requests["rustfs"])? != self.rustfs_request
            || document::hash(&requests["redis"])? != self.redis_request
        {
            return Err("第五代服务请求、实际对象端点或缓存配置变化".into());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Approved {
    /// 调用方在原三锁内使用。此处不取得锁、推进账本或发布写入证明。
    pub(in crate::recovery) fn live(&self, backend: &Path) -> Result<()> {
        self.checkpoint()?;
        let observed = self.observe_fifth(backend);
        finish(observed, self.checkpoint())
    }

    fn observe_fifth(&self, backend: &Path) -> Result<()> {
        if backend != self.service.backend.as_path() {
            return Err("第五代服务核验必须使用原批准目录".into());
        }
        let sources = &state::attempts(&self.state.value)?
            .last()
            .ok_or("缺少第五代重启记录")?["sources"];
        let context = query::dispatch(
            backend,
            "service-context",
            &json!({
                "review":sources["review"]["path"],"environment":sources["bootstrap"]["path"]
            }),
        )?;
        self.service
            .sources(&context, sources, &binding(&self.state))?;
        let services = query::dispatch(
            backend,
            "service-registered",
            &json!({"value":context,"settled":true}),
        )?;
        self.fifth().check_current(&context, &services)?;
        self.service.requests(&services)?;
        let observed = observe_running_services(backend, &services);
        let guard = query::dispatch(
            backend,
            "service-guard",
            &json!({"value":context,"running":null}),
        )
        .map(|_| ());
        finish(observed, guard)
    }
}

fn finish(observed: Result<()>, guard: Result<()>) -> Result<()> {
    match (observed, guard) {
        (Err(cause), Err(failure)) => {
            Err(format!("{cause}；第五代现场终检也失败：{failure}").into())
        }
        (primary, secondary) => primary.and(secondary),
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/inputs/measurement/resumed/fifth/live.rs"]
mod tests;
