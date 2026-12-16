//! 首次准备的显式准入。签发的后继请求只借用事故链已证明的物理服务代次。
use super::super::super::{digest, resources::common};
use super::{
    super::{candidate_storage, guard::Inputs},
    selection::Selected,
};
use crate::{Result, recovery::fixture_control::request::successor as issued};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(in crate::recovery::clone::native::target_verify) struct Admission {
    backend: PathBuf,
    target: PathBuf,
    descriptor: Value,
    verified: issued::Verified,
    review: Value,
    original: Value,
    selected: Selected,
    cache: Value,
    files: Inputs,
    tmp: Inputs,
}

impl Admission {
    pub(super) fn open(
        backend: &Path,
        workspace: &Path,
        descriptor: &Value,
        environment: &Value,
        run: &Path,
    ) -> Result<Self> {
        let path = common::bound_file(backend, descriptor, "签发请求")?;
        if !cfg!(windows)
            || !issued::safe_name(workspace)
            || workspace.parent() != path.parent().and_then(Path::parent)
        {
            return Err("后继仅允许 Windows 下与签发目录同级的新工作区".into());
        }
        let verified = issued::read(backend, descriptor, true)?;
        if verified.environment() != environment || verified.service_run() != run {
            return Err("后继签发环境或服务账本不匹配".into());
        }
        issued::disjoint(verified.relation(), workspace)?;
        let req = verified.request();
        let mut review_binding = req["review"].clone();
        review_binding
            .as_object_mut()
            .ok_or("后继审阅绑定缺失")?
            .remove("canonical_sha256");
        let files = Inputs::open([
            path,
            common::bound_file(backend, environment, "运行环境")?,
            common::bound_file(backend, &req["candidate_relationship"], "后继关系")?,
            common::bound_file(backend, &req["successor_runtime"], "运行环境收据")?,
            common::bound_file(backend, &review_binding, "后继审阅")?,
        ])?;
        let tmp = Inputs::directory(&common::directory_identity(backend, verified.temporary())?)?;
        let review = common::read_bound(backend, &review_binding, "后继审阅")?;
        if digest::plan_hash(&review)? != req["review"]["canonical_sha256"] {
            return Err("后继审阅规范摘要不符".into());
        }
        let original = original_request(backend, &verified, &review)?;
        let (selected, cache) = current(backend, run, &original, false)?;
        Ok(Self {
            backend: backend.to_owned(),
            target: workspace.join("target"),
            descriptor: descriptor.clone(),
            verified,
            review,
            original,
            selected,
            cache,
            files,
            tmp,
        })
    }

    pub(in crate::recovery::clone::native::target_verify) fn review(
        &self,
        backend: &Path,
        value: &Value,
    ) -> Result<&Value> {
        if backend != self.backend || value != self.verified.request() {
            return Err("后继准备不能跨控制根或签发请求使用".into());
        }
        self.files.check()?;
        self.tmp.check()?;
        Ok(&self.review)
    }

    pub(super) fn registration(
        &self,
        backend: &Path,
        target: &Path,
        registration: &Value,
        value: &Value,
        run: &Path,
    ) -> Result<()> {
        self.review(backend, value)?;
        if self.target != target
            || self.verified.service_run() != run
            || registration["request"] != self.descriptor
            || registration["environment"] != *self.verified.environment()
            || registration["storage_run"]["path"] != json!(run)
            || registration["target_directory"] != json!(target)
        {
            return Err("后继登记越过已签请求、工作区、环境或服务范围".into());
        }
        issued::private_directory(target.parent().ok_or("缺少工作区")?)
    }

    pub(super) fn storage(
        &self,
        backend: &Path,
        value: &Value,
        run: &Path,
        live: bool,
    ) -> Result<(Selected, Option<Value>)> {
        self.review(backend, value)?;
        if run != self.verified.service_run() {
            return Err("后继服务账本变化".into());
        }
        let (selected, cache) = current(backend, run, &self.original, live)?;
        require_generation(&self.selected, &self.cache, &selected, &cache)?;
        Ok((selected, Some(cache)))
    }

    pub(super) fn finish(&self) -> Result<()> {
        let verified = issued::read(&self.backend, &self.descriptor, false)?;
        self.review(&self.backend, verified.request())?;
        if verified.relation() != self.verified.relation()
            || verified.environment() != self.verified.environment()
            || verified.temporary() != self.verified.temporary()
            || verified.service_run() != self.verified.service_run()
            || original_request(&self.backend, &verified, &self.review)? != self.original
        {
            return Err("后继请求、原事故证据或运行环境在准备期间变化".into());
        }
        Ok(())
    }
}

fn require_generation(
    expected: &Selected,
    cache: &Value,
    current: &Selected,
    actual: &Value,
) -> Result<()> {
    if expected.value != current.value || expected.runtime != current.runtime || cache != actual {
        return Err("后继存储、RustFS 或 Redis 接续证据发生变化".into());
    }
    Ok(())
}

fn current(backend: &Path, run: &Path, original: &Value, live: bool) -> Result<(Selected, Value)> {
    match candidate_storage::select_current(backend, run, original, live)? {
        Some((selected, Some(cache))) if selected.runtime.is_some() => Ok((selected, cache)),
        _ => Err("后继必须同时绑定原 RustFS 与 Redis 接续".into()),
    }
}

// 先比较两条链的根登记，再沿共同的每个精确描述符读取，不能拿后继请求替代事故原件。
fn original_request(backend: &Path, verified: &issued::Verified, review: &Value) -> Result<Value> {
    let read = |descriptor: &Value| common::read_bound(backend, descriptor, "后继原请求证据");
    let failure = read(&review["successor"]["failed_output"])?;
    let run = verified.service_run();
    let start = common::common_file(
        backend,
        &run.join("candidate-source-export/redis-successor/start.json"),
        "缓存后继启动意图",
    )?;
    let binding = common::binding(&start)?;
    let observation = read(&read(&binding)?["observation"])?;
    let incident = &observation["incident"];
    let reg = read(&failure["runtime_registration"])?;
    let plan = read(&reg["target_plan"])?;
    let fresh = &plan["fresh_target"];
    let registration = read(&fresh["registration"])?;
    let old = read(&registration["request"])?;
    let arm = read(&read(&plan["arm_input"])?["request"])?;
    let relation = verified.relation();
    if failure["runtime_registration"] != incident["registration"]
        || reg["target_plan"] != failure["target_plan"]
        || fresh["initialized"] != incident["initialized"]
        || registration["storage_run"]["path"] != json!(run)
        || arm["direct_relationship"] != relation["original_relationship"]
        || arm["target_registration"] != fresh["registration"]
        || arm["initialized"] != fresh["initialized"]
        || arm["target_initialized_files"] != fresh["initialized_files"]
        || arm["target_environment"] != fresh["environment"]
        || registration["environment"] != fresh["environment"]
        || common::binding(&start)? != binding
    {
        return Err("原外部失败、ARM 与缓存事故未指向同一 fresh 登记".into());
    }
    require_original(&old, verified.request(), relation)?;
    Ok(old)
}

fn require_original(old: &Value, new: &Value, relation: &Value) -> Result<()> {
    if old["kind"] != "devex-clone-fresh-target"
        || old["format_version"] != 1
        || old["side"] != "candidate"
        || old["candidate_relationship"] != relation["original_relationship"]
        || old["review"] != relation["original_review"]
        || old["storage"] != new["storage"]
        || old["target"]["scope_id"] == new["target"]["scope_id"]
        || old["reset"]["sentinel_key"] == new["reset"]["sentinel_key"]
    {
        return Err("后继准备未绑定同一原候选服务或隔离范围冲突".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_candidate_must_be_bound_to_the_same_storage_and_a_distinct_scope() -> Result<()> {
        let relation = json!({"original_relationship":{"path":"old.json"},"original_review":{"sha256":"old","canonical_sha256":"old-plan"}});
        let old = json!({"format_version":1,"kind":"devex-clone-fresh-target","side":"candidate",
            "candidate_relationship":relation["original_relationship"],"review":relation["original_review"],
            "storage":{"redis":{"pid":7},"rustfs":{"identity":12}},
            "target":{"scope_id":"old"},"reset":{"sentinel_key":"old-marker"}});
        let new = json!({"target":{"scope_id":"new"},"reset":{"sentinel_key":"new-marker"},"storage":old["storage"]});
        require_original(&old, &new, &relation)?;
        for (field, change) in [
            ("side", json!("seed")),
            ("format_version", json!(2)),
            ("candidate_relationship", json!({"path":"other.json"})),
            ("review", json!({"sha256":"old"})),
            ("target", new["target"].clone()),
            ("reset", new["reset"].clone()),
            (
                "storage",
                json!({"redis":{"pid":8},"rustfs":{"identity":12}}),
            ),
        ] {
            let mut altered = old.clone();
            altered[field] = change;
            assert!(
                require_original(&altered, &new, &relation).is_err(),
                "{field}"
            );
        }
        Ok(())
    }

    #[test]
    fn live_and_historical_generations_bind_both_successor_receipts() -> Result<()> {
        let selected = Selected {
            value: json!({"redis":{"pid":9},"rustfs":{"identity":13}}),
            runtime: Some(json!({"request":"original"})),
        };
        let cache = json!({"restart_result":"original"});
        require_generation(&selected, &cache, &selected, &cache)?;
        let mut changed = selected.clone();
        changed.runtime = None;
        assert!(require_generation(&selected, &cache, &changed, &cache).is_err());
        changed = selected.clone();
        changed.value["redis"]["pid"] = json!(10);
        assert!(require_generation(&selected, &cache, &changed, &cache).is_err());
        assert!(
            require_generation(
                &selected,
                &cache,
                &selected,
                &json!({"restart_result":"other"})
            )
            .is_err()
        );
        Ok(())
    }
}
