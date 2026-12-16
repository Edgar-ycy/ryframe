//! 受管准备、首次初始化与独立复验的显式准入。签发的后继请求只借用事故链已证明的物理服务代次。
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
    issued_directory: PathBuf,
    issued_guard: Inputs,
}

fn requires_successor(request: &Value, restricted: bool) -> Result<bool> {
    match (request["format_version"].as_u64(), request["kind"].as_str()) {
        (Some(1), Some("devex-clone-fresh-target"))
            if request.get("successor_runtime").is_none() =>
        {
            Ok(false)
        }
        (Some(2), Some("devex-clone-fresh-target-successor"))
            if !restricted
                && request["side"] == "candidate"
                && request["successor_runtime"].is_object()
                && request["candidate_relationship"].is_object() =>
        {
            Ok(true)
        }
        _ => Err("fresh 请求的版本、类型或阶段不匹配，后继仅支持首次初始化及普通独立复验".into()),
    }
}

impl Admission {
    pub(super) fn registered(
        reg: &super::registration::Registration,
        restricted: bool,
    ) -> Result<Option<Self>> {
        reg.check(true)?;
        let descriptor = &reg.value["request"];
        let request = common::read_bound(&reg.backend, descriptor, "已登记 fresh 请求")?;
        if !requires_successor(&request, restricted)? {
            return Ok(None);
        }
        let admission = Self::load(
            &reg.backend,
            &reg.workspace,
            descriptor,
            &reg.value["environment"],
            &reg.storage,
            false,
        )?;
        admission.registration(
            &reg.backend,
            &reg.target,
            &reg.value,
            &request,
            &reg.storage,
        )?;
        issued::private_directory(&reg.target)?;
        reg.check(true)?;
        Ok(Some(admission))
    }

    pub(super) fn observation(&self, output: &Path) -> Result<()> {
        issued::disjoint(self.verified.relation(), output)?;
        super::verify::disjoint(output, &self.issued_directory)?;
        let environment =
            common::bound_file(&self.backend, self.verified.environment(), "后继运行环境")?;
        super::verify::disjoint(
            output,
            environment.parent().ok_or("后继运行环境缺少父目录")?,
        )
    }

    pub(super) fn open(
        backend: &Path,
        workspace: &Path,
        descriptor: &Value,
        environment: &Value,
        run: &Path,
    ) -> Result<Self> {
        Self::load(backend, workspace, descriptor, environment, run, true)
    }

    fn load(
        backend: &Path,
        workspace: &Path,
        descriptor: &Value,
        environment: &Value,
        run: &Path,
        first: bool,
    ) -> Result<Self> {
        let path = common::bound_file(backend, descriptor, "签发请求")?;
        if !cfg!(windows)
            || !issued::safe_name(workspace)
            || workspace.parent() != path.parent().and_then(Path::parent)
        {
            return Err("后继仅允许 Windows 下与签发目录同级的新工作区".into());
        }
        let issued_directory = path.parent().ok_or("后继请求缺少父目录")?.to_owned();
        require_published_members(&issued_directory)?;
        let seal = common::common_file(
            backend,
            &issued_directory.join("published.json"),
            "后继请求签收",
        )?;
        let issued_guard = Inputs::open([path, seal])?;
        let verified = issued::read(backend, descriptor, first)?;
        issued_guard.check()?;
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
        let (selected, cache) = current(backend, run, descriptor, req, &original, false)?;
        Ok(Self {
            backend: backend.to_owned(),
            target: workspace.join("target"),
            descriptor: descriptor.clone(),
            issued_directory,
            issued_guard,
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
        self.issued_guard.check()?;
        require_published_members(&self.issued_directory)?;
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
        let (selected, cache) =
            current(backend, run, &self.descriptor, value, &self.original, live)?;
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
        #[cfg(windows)]
        if super::dual_history::applies(verified.request()) {
            self.storage(
                &self.backend,
                verified.request(),
                verified.service_run(),
                false,
            )?;
        }
        Ok(())
    }
}

/// 仅在独立恢复的原存储锁内借用已签 r4next。普通复制与旧请求不使用此准入。
pub(in crate::recovery::clone::native) struct IndependentSuccessor {
    registration: super::registration::Registration,
    proof: Admission,
}

impl IndependentSuccessor {
    pub(in crate::recovery::clone::native) fn open(
        backend: &Path,
        binding: &Value,
        storage: &super::super::super::cache::handoff::locks::Storage,
    ) -> Result<Option<Box<Self>>> {
        storage.check()?;
        let path = common::bound_file(backend, binding, "独立恢复目标登记")?;
        let value = common::read_bound(backend, binding, "独立恢复目标登记")?;
        let request = common::read_bound(backend, &value["request"], "独立恢复原请求")?;
        if request["target"]["scope_id"] != "fixture-candidate-v1p14r4next" {
            return Ok(None);
        }
        let registration = super::registration::Registration::load(
            backend,
            path.parent().ok_or("目标登记缺少工作区")?,
        )?;
        if !cfg!(windows)
            || registration.binding != *binding
            || registration.value != value
            || registration.storage != storage.directory
            || !requires_successor(&request, false)?
        {
            return Err("独立恢复后继未绑定同一 Windows 服务、登记或第二版请求".into());
        }
        let proof =
            Admission::registered(&registration, false)?.ok_or("r4next 必须核对已签后继资料")?;
        proof.review(backend, &request)?;
        storage.check()?;
        Ok(Some(Box::new(Self {
            registration,
            proof,
        })))
    }

    pub(in crate::recovery::clone::native) fn read(
        &self,
        backend: &Path,
        filename: &Path,
        owner: Option<&super::super::guard::Generation>,
    ) -> Result<(Value, Value)> {
        if owner.is_some() || filename != self.registration.target.join("initialized.json") {
            return Err("独立恢复后继要求原目标及未被复制会话占用的初始化历史".into());
        }
        self.registration.check(true)?;
        let result = super::super::published::observe_successor_arm_history(
            backend,
            filename,
            &self.proof,
            |initialized, request| {
                self.proof.registration(
                    backend,
                    &self.registration.target,
                    &self.registration.value,
                    &request,
                    &self.registration.storage,
                )?;
                if initialized["generation"]["storage"] != self.proof.selected.value {
                    return Err("原初始化未绑定已签双服务代次".into());
                }
                Ok((initialized, request))
            },
        );
        super::registration::combine(result, self.registration.check(true))
    }

    pub(in crate::recovery::clone::native) fn protect(
        &self,
        inputs: &super::super::storage::StorageInputs<'_>,
        target: &Path,
        before: &Value,
    ) -> Result<Inputs> {
        if target != self.registration.target {
            return Err("独立恢复保护跨越目标目录".into());
        }
        super::verify::inputs::protect_with(inputs, target, before, Some(&self.proof))
    }

    pub(in crate::recovery::clone::native) fn checkpoint(
        &self,
        backend: &Path,
        request: &Value,
    ) -> Result<()> {
        self.proof.review(backend, request)?;
        Ok(())
    }

    pub(super) fn admission(&self) -> &Admission {
        &self.proof
    }
}

/// 静态读取复核同代历史。只有 ARM 已持有共享存储锁时才取实时观察。
pub(in crate::recovery) fn observe_arm<T>(
    backend: &Path,
    workspace: &Path,
    relation: &Value,
    observation: &Path,
    bridges: &[Value],
    live: bool,
    observe: impl FnOnce(&Value, &Value) -> Result<T>,
) -> Result<T> {
    use super::super::super::{bridge::scope::Scope, export::transport::SystemTransport};
    use super::super::{
        authority::generation::PortWindow, execution::combine, published, storage::StorageInputs,
    };
    let reg = super::registration::Registration::load(backend, workspace)?;
    let proof = Admission::registered(&reg, false)?.ok_or("后继 ARM 仅允许签收的第二版请求")?;
    if proof.verified.relation() != relation {
        return Err("后继 ARM 签收关系不同".into());
    }
    proof.observation(observation)?;
    let snapshot =
        || super::snapshot::verify(backend, workspace, &reg.target, &reg.binding, "initialized");
    let before = snapshot()?;
    let result = published::observe_successor_arm_history(
        backend,
        &reg.target.join("initialized.json"),
        &proof,
        |initialized, request| {
            let check = || -> Result<()> {
                proof.registration(backend, &reg.target, &reg.value, &request, &reg.storage)?;
                if initialized["generation"]["storage"] != proof.selected.value {
                    return Err("后继 ARM 初始化与双后继存储代次不同".into());
                }
                if live {
                    let env = super::environment::registered(&reg, &request)?;
                    let scope = Scope::load(backend, bridges, &[])?;
                    let resources = super::resources::Resources {
                        inputs: StorageInputs {
                            backend,
                            request: &request,
                            environment: &env,
                            observation_dir: &reg.target,
                        },
                        transport: &SystemTransport,
                        scope: &scope,
                        run: Some(&reg.storage),
                    };
                    let observed = resources.observe(None, false, PortWindow::Closed, Some(&proof));
                    let (generation, _, _) = combine(observed, scope.assert_unchanged())?;
                    if generation != initialized["generation"] {
                        return Err("后继 ARM 当前受管代次与初始化不一致".into());
                    }
                } else {
                    proof.storage(backend, &request, &reg.storage, false)?;
                }
                Ok(())
            };
            check()?;
            let result = observe(&initialized, &request);
            combine(result, check())
        },
    );
    let result = combine(result, proof.finish());
    combine(
        result,
        (|| {
            reg.check(true)?;
            if snapshot()? != before {
                return Err("后继 ARM 初始化释放快照变化".into());
            }
            Ok(())
        })(),
    )
}

fn require_published_members(directory: &Path) -> Result<()> {
    let mut names = std::fs::read_dir(directory)?
        .map(|entry| entry.map(|value| value.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort_unstable();
    if names
        != [
            std::ffi::OsString::from("published.json"),
            std::ffi::OsString::from("request.json"),
        ]
    {
        return Err("后继签发目录出现失败标记、缺少原件或包含额外文件".into());
    }
    Ok(())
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

fn current(
    backend: &Path,
    run: &Path,
    descriptor: &Value,
    request: &Value,
    original: &Value,
    live: bool,
) -> Result<(Selected, Value)> {
    #[cfg(windows)]
    if super::dual_history::applies(request) {
        return super::dual_projection::select(backend, run, descriptor, request, original, live);
    }
    #[cfg(not(windows))]
    let _ = (descriptor, request);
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
    require_incident(&failure, incident, &reg, fresh)?;
    if registration["storage_run"]["path"] != json!(run)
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

fn require_incident(
    failure: &Value,
    incident: &Value,
    registration: &Value,
    fresh: &Value,
) -> Result<()> {
    if !failure["runtime_registration"].is_object()
        || !registration["target_plan"].is_object()
        || !fresh["initialized"].is_object()
        || failure["runtime_registration"] != incident["registration"]
        || registration["target_plan"] != failure["target_plan"]
        || fresh["initialized"] != incident["initialized"]
    {
        return Err("原失败与 Redis 事故未绑定同一运行登记、计划及初像".into());
    }
    Ok(())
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
    fn fresh_successor_only_reopens_the_explicit_v2_candidate_for_initial_and_verify() -> Result<()>
    {
        let v1 = json!({"kind":"devex-clone-fresh-target","format_version":1});
        let v2 = json!({"kind":"devex-clone-fresh-target-successor","format_version":2,
            "side":"candidate","successor_runtime":{},"candidate_relationship":{}});
        assert!(!requires_successor(&v1, false)?);
        assert!(!requires_successor(&v1, true)?);
        assert!(requires_successor(&v2, false)?);
        assert!(requires_successor(&v2, true).is_err());
        for field in [
            "kind",
            "format_version",
            "side",
            "successor_runtime",
            "candidate_relationship",
        ] {
            let mut bad = v2.clone();
            bad.as_object_mut().unwrap().remove(field);
            assert!(requires_successor(&bad, false).is_err(), "{field}");
        }
        for (field, replacement) in [
            ("kind", v1["kind"].clone()),
            ("format_version", json!(1)),
            ("side", json!("seed")),
        ] {
            let mut bad = v2.clone();
            bad[field] = replacement;
            assert!(requires_successor(&bad, false).is_err(), "{field}");
        }
        let mut disguised = v1;
        disguised["successor_runtime"] = json!({});
        assert!(requires_successor(&disguised, false).is_err());
        Ok(())
    }

    #[test]
    fn fresh_successor_rechecks_the_same_failure_registration_and_image() -> Result<()> {
        let failure =
            json!({"runtime_registration":{"sha256":"reg"},"target_plan":{"sha256":"target"}});
        let incident = json!({"registration":failure["runtime_registration"],"initialized":{"sha256":"image"}});
        let reg = json!({"target_plan":failure["target_plan"]});
        let fresh = json!({"initialized":incident["initialized"]});
        require_incident(&failure, &incident, &reg, &fresh)?;
        for field in ["registration", "initialized"] {
            let mut changed = incident.clone();
            changed[field]["sha256"] = json!("different");
            assert!(require_incident(&failure, &changed, &reg, &fresh).is_err());
        }
        assert!(
            require_incident(
                &failure,
                &incident,
                &json!({"target_plan":{"sha256":"other"}}),
                &fresh
            )
            .is_err()
        );
        assert!(require_incident(&Value::Null, &Value::Null, &Value::Null, &Value::Null).is_err());
        Ok(())
    }

    #[test]
    fn fresh_successor_rejects_unsealed_and_late_failed_directories() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path();
        std::fs::write(directory.join("request.json"), b"{}")?;
        assert!(require_published_members(directory).is_err());
        std::fs::write(directory.join("published.json"), b"{}")?;
        require_published_members(directory)?;
        std::fs::write(directory.join("failed.json"), b"{}")?;
        assert!(require_published_members(directory).is_err());
        Ok(())
    }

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
