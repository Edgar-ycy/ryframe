//! 正式候选来源会话先持有真实夹具，再为同一次业务验证采集完整前像。
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{Session, diagnostic};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            bridge::scope::Scope,
            export::{input::Context, transport::Transport},
            input::BUCKETS,
            json as document,
            lifecycle::lock::{ProcessGuard, RunLock},
            resources::common,
            s3::app_configuration,
            source,
        },
        full_stack::worker::role::Role,
    },
};

use super::super::{
    candidate_direct::Admission,
    environment,
    generation_request::configuration,
    images, lineage,
    ready::policy::receipts::{CANDIDATE_FINAL, candidate_pending, seal_candidate},
    resources::{Generation, Resources},
    staging,
};

pub(in crate::recovery::source::evidence) const OBJECT_BYTES: u64 = 4 * 1024 * 1024;
const ROLE_GUARDS: [&str; 2] = ["api-control.guard", "worker-control.guard"];

pub(in crate::recovery::source::evidence) struct CandidateSession<'a, T> {
    pub(in crate::recovery::source::evidence) admission: Admission,
    pub(in crate::recovery::source::evidence) directory: PathBuf,
    pub(in crate::recovery::source::evidence) configuration: Value,
    worker_configuration: Value,
    pub(in crate::recovery::source::evidence) coordinator: Value,
    pub(in crate::recovery::source::evidence) selected: Value,
    scope: Scope,
    pub(in crate::recovery::source::evidence) environment: BTreeMap<String, String>,
    transport: &'a T,
    locks: Locks,
}

pub(in crate::recovery::source::evidence) struct CandidatePending {
    pub descriptor: Value,
    pub value: Value,
}

pub(in crate::recovery::source::evidence) struct CandidateBefore {
    pub descriptor: Value,
    pub image: Value,
    pub authority: Value,
    pub login_before: Vec<u8>,
    pub login_upper: u64,
    pub started_at: String,
}

impl<'a, T: Transport + Sync> Session<'a, T> {
    /// 本入口只把同一控制区间内的新前像交给正式验证调用方。
    pub(in crate::recovery::source::evidence) fn with_candidate(
        admission: Admission,
        generation: &Path,
        transport: &'a T,
        verify: impl FnOnce(&CandidateSession<'_, T>, CandidateBefore) -> Result<CandidatePending>,
    ) -> Result<Value> {
        validate_local_test_path(
            generation,
            &admission.backend,
            LocalTestPathKind::NewDirectory,
        )?;
        let (configuration, selected) = candidate_binding(&admission)?;
        let worker_configuration = role_configuration(&admission, "worker_config_dir")?;
        let private = common::read_bound(
            &admission.backend,
            &admission.initialized.environment,
            "候选私有运行环境",
        )?;
        document::exact(&private, &["environment"], "候选私有运行环境")?;
        let environment =
            environment::configured(&serde_json::from_value(private["environment"].clone())?)?;
        let coordinator = source::current(&admission.backend)?;
        staging::validate_source(&coordinator)?;
        let scope = Scope::load(&admission.backend, &[], &[])?;
        let locks = Locks::acquire(&admission)?;
        let session = CandidateSession {
            admission,
            directory: generation.join("verification"),
            configuration,
            worker_configuration,
            coordinator,
            selected,
            scope,
            environment,
            transport,
            locks,
        };
        let result = session
            .capture_before(generation)
            .and_then(|before| verify(&session, before));
        let mut result = session.finish(result);
        if result.is_err() && session.directory.is_dir() {
            let failed = session.directory.join("failed.json");
            if let Err(publication) = document::write_new(
                &failed,
                &json!({
                    "status":"failed","error":"CandidateDirectRuntimeError"
                }),
            ) {
                result = Err(format!(
                    "候选来源验证失败：{}；保留原现场，失败收据发布未确认：{publication}",
                    diagnostic(result.err())
                )
                .into());
            }
        }
        result
    }
}

impl<T: Transport + Sync> CandidateSession<'_, T> {
    fn capture_before(&self, generation: &Path) -> Result<CandidateBefore> {
        self.boundary()?;
        std::fs::create_dir(generation)?;
        let path = generation.join("candidate-admission.json");
        let controller = common::process_identity(std::process::id())?
            .ok_or("候选验证控制器缺少真实创建身份")?;
        document::write_new(
            &path,
            &json!({
                "format_version":1,"kind":"restore-candidate-direct-session-intent",
                "admission":self.admission.summary()?,"coordinator_source":self.coordinator,
                "controller":controller,"api_configuration":self.configuration,
                "worker_configuration":self.worker_configuration,"private_environment":self.admission.initialized.environment
            }),
        )?;
        let authority = common::binding(&path)?;
        std::fs::create_dir(&self.directory)?;
        let audit = self.directory.join("audit");
        std::fs::create_dir(&audit)?;
        let started_at = crate::utc_timestamp::now_rfc3339();
        let output = self.directory.join("before");
        let checkpoint = || {
            self.checkpoint()?;
            common::bound_file(&self.admission.backend, &authority, "候选首次完整像准入")?;
            Ok(())
        };
        let resources = self.resources(&audit, &checkpoint);
        let store = self.admission.observe_storage()?;
        let settlement =
            resources.settle_candidate_redis(&store["redis"], &self.admission.dataset)?;
        document::write_new(&audit.join("dataset-redis-expiry.json"), &settlement)?;
        let (login_before, login_upper) = resources.login_before(None)?;
        let resources = self.resources(&output, &checkpoint);
        let context = self.image_context(&output, &path)?;
        let origin = images::Authority::Candidate {
            admission: &authority,
            max_object_bytes: OBJECT_BYTES,
        };
        let (descriptor, image) =
            images::capture::candidate(&resources, &context, origin, &self.scope, &|| {
                self.admission.observe_storage()
            })?;
        let tenants = lineage::candidate_tenants(
            &self.admission.dataset.plan.value,
            &self.admission.dataset.dataset.value,
            &image,
        )?;
        require_initial_image(&self.admission, &image["image"], &tenants)?;
        self.boundary()?;
        Ok(CandidateBefore {
            descriptor,
            image,
            authority,
            login_before,
            login_upper,
            started_at,
        })
    }

    pub(in crate::recovery::source::evidence) fn resources<'s>(
        &'s self,
        output: &'s Path,
        checkpoint: &'s dyn Fn() -> Result<()>,
    ) -> Resources<'s, T> {
        Resources {
            backend: &self.admission.backend,
            execution: &self.admission.runtime.execution,
            request: &self.admission.initialized.request,
            generation: Generation::Candidate(&self.configuration),
            environment: &self.environment,
            output,
            transport: self.transport,
            checkpoint,
            resume: None,
        }
    }

    fn image_context(&self, output: &Path, authority: &Path) -> Result<Context> {
        let request = &self.admission.initialized.request;
        let plan = &self.admission.dataset.plan.value;
        let runtime = &self.admission.runtime;
        let coordinator = &self.admission.backend;
        let id = document::text(&request["id"], "候选首次来源 ID")?;
        let api = common::binding(&runtime.output.join("backend-build.json"))?;
        let manifest = document::read(&self.admission.initialized.storage.join("manifest.json"))?;
        Ok(Context {
            backend: coordinator.clone(),
            run_dir: self.admission.initialized.storage.clone(),
            output_dir: output.to_owned(),
            mode: "candidate-direct-source".into(),
            attempt: 1,
            manifest,
            request: json!({"id":id, "source":self.selected, "tools":plan["tools"],
                "backend_build":api, "maintenance_build":request["maintenance_build"],
                "max_object_bytes":OBJECT_BYTES}),
            object_identity: app_configuration::public_configuration(
                coordinator,
                &self.configuration,
            )?,
            request_path: authority.to_owned(),
            environment: self.environment.clone(),
            execution_backend: runtime.execution.clone(),
        })
    }

    pub(in crate::recovery::source::evidence) fn checkpoint(&self) -> Result<()> {
        self.locks.check(&self.admission)?;
        self.admission.check_current_inputs()?;
        if role_configuration(&self.admission, "api_config_dir")? != self.configuration
            || role_configuration(&self.admission, "worker_config_dir")?
                != self.worker_configuration
        {
            return Err("候选现场已绑定 API 或 Worker 配置发生变化".into());
        }
        Ok(())
    }

    pub(in crate::recovery::source::evidence) fn boundary(&self) -> Result<()> {
        self.checkpoint()?;
        self.admission.check()?;
        self.scope.assert_unchanged()?;
        if source::current(&self.admission.backend)? != self.coordinator {
            return Err("候选验证期间协调源码与工具来源变化".into());
        }
        for role in [Role::Api, Role::Worker] {
            self.admission.observe_role(role)?;
        }
        self.admission.observe_storage()?;
        self.checkpoint()
    }

    pub(in crate::recovery::source::evidence) fn capture_after(
        &self,
        authority: &Value,
    ) -> Result<(Value, Value)> {
        self.boundary()?;
        let output = self.directory.join("after");
        let path = common::bound_file(&self.admission.backend, authority, "候选前后像原准入")?;
        let checkpoint = || {
            self.checkpoint()?;
            common::bound_file(&self.admission.backend, authority, "候选后像原准入")?;
            Ok(())
        };
        let resources = self.resources(&output, &checkpoint);
        let context = self.image_context(&output, &path)?;
        images::capture::candidate(
            &resources,
            &context,
            images::Authority::Candidate {
                admission: authority,
                max_object_bytes: OBJECT_BYTES,
            },
            &self.scope,
            &|| self.admission.observe_storage(),
        )
    }

    fn finish(&self, result: Result<CandidatePending>) -> Result<Value> {
        let verified = self.boundary();
        let released = self.locks.owner.release();
        let pending = match (result, verified, released) {
            (Ok(value), Ok(()), Ok(())) => value,
            (result, verified, released) => {
                return Err(format!(
                    "候选验证窗口未确认封口，保留原证据；结果：{}；退出核验：{}；释放锁：{}",
                    diagnostic(result.err()),
                    diagnostic(verified.err()),
                    diagnostic(released.err())
                )
                .into());
            }
        };
        self.publish(&pending)
    }

    fn publish(&self, pending: &CandidatePending) -> Result<Value> {
        let backend = &self.admission.backend;
        self.locks.check_exclusive(&self.admission)?;
        if common::bound_file(backend, &pending.descriptor, "候选封存前验证收据")?
            != candidate_pending(&self.directory)?
            || common::read_bound(backend, &pending.descriptor, "候选封存前验证收据")?
                != pending.value
        {
            return Err("候选封存前原件在最终发布前发生变化".into());
        }
        let start = super::super::candidate_direct::read_intent(
            backend,
            &pending.value["source_generation"],
        )?;
        let current = common::process_identity(std::process::id())?
            .ok_or("候选正向封口缺少控制器创建身份")?;
        if start["controller"] != current {
            return Err("候选正向封口必须来自原验证控制器".into());
        }
        let output = self.directory.join(CANDIDATE_FINAL);
        let receipt = seal_candidate(&pending.value, &pending.descriptor, &current);
        document::publish_new(&output, &receipt, "候选正式运行收据")?;
        Ok(json!({"output":output,"status":receipt["status"],"restore_success":false}))
    }
}

pub(in crate::recovery::source::evidence) fn candidate_binding(
    admission: &Admission,
) -> Result<(Value, Value)> {
    let selected = &admission.dataset.plan.value["source"];
    let request = &admission.initialized.request["target"];
    let databases = document::array(&request["databases"], "初始化已登记四库")?;
    let planned = document::array(&selected["databases"], "原计划四库")?;
    if selected["scope_id"] != request["scope_id"]
        || planned.len() != 4
        || databases.len() != planned.len()
        || !databases.iter().all(|entry| planned.contains(entry))
    {
        return Err("候选初始化与数据计划的资源或四库配置不同".into());
    }
    let configuration = role_configuration(admission, "api_config_dir")?;
    if configuration != selected["s3"]["configuration"]
        || selected["runtime_dir"] != json!(admission.runtime.output)
    {
        return Err("候选 API 配置或运行目录与真实数据计划不一致".into());
    }
    let mut selected = selected.clone();
    selected["databases"] = request["databases"].clone();
    Ok((configuration, selected))
}

pub(in crate::recovery::source::evidence) fn role_configuration(
    admission: &Admission,
    field: &str,
) -> Result<Value> {
    let dir = Path::new(document::text(
        &admission.runtime.receipt[field],
        "候选原角色配置目录",
    )?);
    configuration::capture(&admission.backend, dir)
}

struct Locks {
    fixture: ProcessGuard,
    owner: RunLock,
    roles: [ProcessGuard; 2],
}

impl Locks {
    fn acquire(admission: &Admission) -> Result<Self> {
        let fixture = ProcessGuard::acquire_existing(&admission.initialized.storage)?;
        let [api, worker] = ROLE_GUARDS
            .map(|name| ProcessGuard::acquire_existing_named(&admission.runtime.output, name));
        let roles = [api?, worker?];
        let owner = RunLock::claim(&admission.initialized.storage)?;
        Ok(Self {
            fixture,
            owner,
            roles,
        })
    }

    fn check(&self, admission: &Admission) -> Result<()> {
        self.owner.verify()?;
        self.check_exclusive(admission)
    }

    fn check_exclusive(&self, admission: &Admission) -> Result<()> {
        self.fixture
            .check_named(&admission.initialized.storage, "run-control.guard")?;
        for (guard, name) in self.roles.iter().zip(ROLE_GUARDS) {
            guard.check_named(&admission.runtime.output, name)?;
        }
        Ok(())
    }
}

pub(in crate::recovery::source::evidence) fn require_initial_image(
    admission: &Admission,
    image: &Value,
    tenants: &[Value],
) -> Result<()> {
    let dataset = &admission.dataset.dataset.value;
    let roots = document::exact(&image["objects"], BUCKETS, "候选初始完整五桶")?;
    let scope = document::text(&dataset["source_scope_id"], "候选数据源 scope")?;
    let mut expected = std::collections::BTreeMap::new();
    for tenant in document::array(&dataset["tenants"], "候选数据租户")? {
        for object in document::array(&tenant["files"], "候选数据对象")? {
            let relative = document::text(&object["file_path"], "候选数据对象路径")?;
            let key = format!("{scope}/{relative}");
            if expected
                .insert(
                    key,
                    json!({"bytes":object["bytes"],"sha256":object["sha256"]}),
                )
                .is_some()
            {
                return Err("候选原数据对象范围重复".into());
            }
        }
    }
    let uploads = document::object(&roots["uploads"], "候选 uploads 完整像")?;
    if expected.len() != 256
        || uploads.len() != expected.len()
        || expected.iter().any(|(key, digest)| {
            !uploads.get(key).is_some_and(|row| {
                row["bytes"] == digest["bytes"] && row["sha256"] == digest["sha256"]
            })
        })
        || roots
            .iter()
            .any(|(bucket, rows)| bucket != "uploads" && rows != &json!({}))
    {
        return Err("候选初始像的对象范围或正文不同于原数据集".into());
    }
    require_initialized_markers(admission, image)?;
    let initialized = &admission.initialized.original["inventory"]["observations"];
    require_inserted_posts(initialized, &image["databases"], tenants)
}

fn require_inserted_posts(initialized: &Value, observed: &Value, tenants: &[Value]) -> Result<()> {
    for (key, image) in document::object(observed, "候选实际四库")? {
        let database = &image["target"]["database"];
        let name = document::text(&database["database"], "候选物理库名称")?;
        let existing = initialized[name]["tables"]["sys_post"]["rows"]
            .as_u64()
            .ok_or("原初始化记录缺少岗位基线")?;
        let expected = tenants
            .iter()
            .filter(|tenant| tenant["database"] == key.as_str())
            .try_fold(existing, |total, tenant| {
                let count = tenant["records"].as_u64().ok_or("候选租户岗位数无效")?;
                total.checked_add(count).ok_or("候选岗位记录数溢出")
            })?;
        let tables = document::array(&database["tables"], "候选四库原始表")?;
        let actual = tables
            .iter()
            .find(|table| table["table"] == "sys_post")
            .and_then(|table| table["rows"].as_u64());
        if actual != Some(expected) {
            return Err("候选初始像的分库岗位记录数与初始化和数据集不同".into());
        }
    }
    Ok(())
}

fn require_initialized_markers(admission: &Admission, image: &Value) -> Result<()> {
    let original = &admission.initialized.original;
    if !image["redis"]["existing"].is_object()
        || ["owner", "sentinel"]
            .into_iter()
            .any(|field| image["redis"][field] != original["redis"][field])
    {
        return Err("候选初始像缺少原 Redis 归属或完整状态".into());
    }
    let owners = document::array(&image["owners"], "候选初始化原五桶归属")?;
    for bucket in BUCKETS {
        let old = &original["objects"][bucket];
        if !owners.iter().any(|owner| {
            owner["bucket"] == *bucket
                && owner["bytes"] == old["owner"]["bytes"]
                && owner["sha256"] == old["owner"]["sha256"]
                && json!([owner["key"]]) == old["keys"]
        }) {
            return Err("候选初始完整像未保留原五桶归属".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_before_checks_post_delta_per_original_database() -> Result<()> {
        let initialized = json!({"seed_a":{"tables":{"sys_post":{"rows":2}}},
            "seed_b":{"tables":{"sys_post":{"rows":0}}}});
        let tenants = [
            json!({"database":"shared","records":30}),
            json!({"database":"dedicated-a","records":7}),
        ];
        let entry = |name, rows| {
            json!({"target":{"database":{
                "database":name,"tables":[{"table":"sys_post","rows":rows}]
            }}})
        };
        let image = json!({"shared":entry("seed_a",32),"dedicated-a":entry("seed_b",7)});
        require_inserted_posts(&initialized, &image, &tenants)?;
        let drift = json!({"shared":entry("seed_a",31),"dedicated-a":entry("seed_b",8)});
        assert!(require_inserted_posts(&initialized, &drift, &tenants).is_err());
        Ok(())
    }
}
