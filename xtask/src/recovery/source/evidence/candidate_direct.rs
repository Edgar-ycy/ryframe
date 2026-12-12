//! 只读核对正式候选首次来源的原始登记，现场就绪由持锁控制器另行观察。
use std::path::{Path, PathBuf};

pub(super) const REQUEST_KIND: &str = "restore-candidate-direct-verification-request";
const INTENT_KIND: &str = "restore-candidate-direct-session-intent";

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::{
            input::BUCKETS,
            resources::common,
            target_verify::{fresh::registration::InitializedSource, input::request_review},
        },
        fixture_control::{portable_path, services::lifecycle::query},
        fixture_runtime::{Runtime, verify_saved_dataset_plan},
        full_stack::worker::{controller, role::Role},
        inputs::document::{self, Document},
    },
};

use super::{binding, lineage, reference_workflow::DatasetProof};

#[path = "candidate_direct/roles.rs"]
mod roles;

pub(in crate::recovery) struct Inputs<'a> {
    pub(in crate::recovery) backend: &'a Path,
    pub(in crate::recovery) registration: &'a Value,
    pub(in crate::recovery) initialized: &'a Value,
    pub(in crate::recovery) initialized_files: &'a Value,
    pub(in crate::recovery) dataset_producer: &'a Value,
}

pub(in crate::recovery) struct Admission {
    pub(in crate::recovery) backend: PathBuf,
    pub(in crate::recovery) runtime: Runtime,
    pub(in crate::recovery) initialized: InitializedSource,
    pub(in crate::recovery) dataset: DatasetProof,
    storage: Storage,
    roles: [roles::Registered; 2],
    scale: Value,
}

impl Admission {
    pub(in crate::recovery) fn read(inputs: Inputs<'_>) -> Result<Self> {
        let backend = portable_path(&inputs.backend.canonicalize()?);
        if backend != inputs.backend {
            return Err("CandidateDirectRegistration: 协调工作树须使用已登记绝对路径".into());
        }
        let initialized = InitializedSource::read(
            &backend,
            inputs.registration,
            inputs.initialized,
            inputs.initialized_files,
        )
        .map_err(|_| "CandidateDirectRegistration: 原 seed 初始化登记未获验证")?;
        let request = &initialized.request;
        let review = request_review::read(&backend, &request["review"])
            .map_err(|_| "CandidateDirectReview: 原正式候选审阅未获验证")?;
        if request_review::Kind::read(&review)? != request_review::Kind::CandidateRecovery
            || review["workspace"] != json!(backend)
            || request["side"] != "seed"
            || request.get("candidate_relationship").is_some()
            || request["target"]["scope_id"] != review["scopes"]["seed"]["scope_id"]
        {
            return Err("CandidateDirectReview: 直接来源必须使用同一正式候选审阅的 seed".into());
        }
        let scope = &request["target"]["scope_id"];
        let execution = binding::path(&review["scopes"]["seed"]["backend_dir"])?;
        let dataset = DatasetProof::read(&execution, inputs.dataset_producer)
            .map_err(|_| "CandidateDirectDataset: 原数据计划或监督生产者证据未获验证")?;
        dataset
            .started_after(&initialized.original["completed_at"])
            .map_err(|_| "CandidateDirectDataset: 原数据生产早于登记的 seed 初始化")?;
        let plan = &dataset.plan.value;
        let bootstrap = bound_bootstrap(&backend, request, plan, &initialized)?;
        let output = binding::path(&plan["source"]["runtime_dir"])?;
        let runtime = Runtime::load(&backend, &bootstrap.path, &output)
            .map_err(|_| "CandidateDirectRuntime: 原私有运行配置或两仓构建绑定未获验证")?;
        verify_saved_dataset_plan(&backend, &bootstrap.path, &runtime, &dataset.plan)
            .map_err(|_| "CandidateDirectDataset: 原数据计划与已登记夹具不符")?;
        if runtime.execution != execution
            || runtime.receipt["scope_id"] != *scope
            || runtime.build["source"]["source_pair"]["execution_source"]
                != review["execution_source"]
        {
            return Err("CandidateDirectRuntime: 运行或前端来源属于其他审阅".into());
        }
        let scale = lineage::candidate_scale(&execution, &dataset.plan, &dataset.dataset)
            .map_err(|_| "CandidateDirectScale: 原业务数据或对象规模未获验证")?;
        document::exact(
            &initialized.original["objects"],
            BUCKETS,
            "原初始化五桶归属",
        )
        .map_err(|_| "CandidateDirectScale: 原初始化五桶归属未获验证")?;
        let storage = Storage::read(&backend, &bootstrap, &review, &initialized)
            .map_err(|_| "CandidateDirectStorage: 原 seed 存储代次未获验证")?;
        let roles = roles::load(
            &runtime,
            &dataset.terminal.value["producer"]["identity"],
            &review["scopes"]["seed"],
        )
        .map_err(|_| "CandidateDirectRoles: 已登记 API 或 Worker 进程树未获验证")?;
        let admission = Self {
            backend,
            runtime,
            initialized,
            dataset,
            storage,
            roles,
            scale,
        };
        bootstrap.assert_unchanged()?;
        admission.check()?;
        Ok(admission)
    }

    pub(super) fn check(&self) -> Result<()> {
        self.initialized
            .check()
            .map_err(|_| "CandidateDirectRegistration: 原初始化绑定发生变化")?;
        self.dataset
            .check()
            .map_err(|_| "CandidateDirectDataset: 原数据证明发生变化")?;
        self.runtime
            .verify()
            .map_err(|_| "CandidateDirectRuntime: 原运行或构建绑定发生变化")?;
        self.storage
            .check(&self.backend)
            .map_err(|_| "CandidateDirectStorage: 服务代次登记发生变化")?;
        for role in &self.roles {
            role.check(&self.runtime.execution)
                .map_err(|_| "CandidateDirectRoles: 原角色绑定发生变化")?;
        }
        Ok(())
    }

    pub(super) fn check_current_inputs(&self) -> Result<()> {
        self.storage.check(&self.backend)?;
        common::bound_file(
            &self.backend,
            &self.initialized.environment,
            "候选原私有运行环境",
        )?;
        for role in &self.roles {
            role.check_current()?;
        }
        Ok(())
    }

    pub(super) fn observe_role(&self, role: Role) -> Result<()> {
        let expected = match role {
            Role::Api => &self.roles[0],
            Role::Worker => &self.roles[1],
            Role::Frontend => return Err("候选现场只允许已归档的 API 和 Worker".into()),
        };
        let actual = controller::observe_bound(
            role,
            &self.runtime.execution,
            &self.runtime.output,
            &self.initialized.environment,
        )?;
        if actual["state"] != "running" || actual["identity"] != *expected.identity() {
            return Err("候选运行角色的存活、监听或创建身份与原归档不符".into());
        }
        Ok(())
    }

    pub(super) fn observe_storage(&self) -> Result<Value> {
        self.storage.check(&self.backend)?;
        query::observe_arm_generation(
            &self.backend,
            &self.initialized.storage,
            &self.storage.generation,
        )?;
        self.storage.check(&self.backend)?;
        Ok(self.storage.current.clone())
    }

    pub(super) fn summary(&self) -> Result<Value> {
        Ok(json!({
            "format_version":1,
            "kind":"restore-candidate-direct-admission",
            "scope_id":self.runtime.receipt["scope_id"],
            "review":self.initialized.request["review"],
            "registration":self.initialized.registration,
            "initialized":self.initialized.initialized,
            "initialized_files":self.initialized.files,
            "bootstrap":self.dataset.plan.value["fixture_bindings"]["bootstrap"],
            "runtime":self.dataset.plan.value["fixture_bindings"]["runtime"],
            "source_pair":self.dataset.plan.value["fixture_bindings"]["source_pair"],
            "backend_build":common::binding(&self.runtime.output.join("backend-build.json"))?,
            "service_manifest":self.storage.manifest,
            "service_state":self.storage.state,
            "storage_evidence":self.storage.evidence,
            "roles":{"api":self.roles[0].summary(),"worker":self.roles[1].summary()},
            "dataset_producer":document::binding(&self.dataset.terminal),
            "dataset_plan":document::binding(&self.dataset.plan),
            "dataset":document::binding(&self.dataset.dataset),
            "scale":self.scale,
            "live_readiness_observed":false,
            "restore_qualified":false
        }))
    }
}

pub(super) fn from_request(backend: &Path, request: &Value) -> Result<Admission> {
    document::exact(
        request,
        &[
            "format_version",
            "kind",
            "registration",
            "initialized",
            "initialized_files",
            "dataset_producer",
        ],
        "候选正式验证请求",
    )?;
    if request["format_version"] != 1 || request["kind"] != REQUEST_KIND {
        return Err("候选正式验证请求版本不同".into());
    }
    Admission::read(Inputs {
        backend,
        registration: &request["registration"],
        initialized: &request["initialized"],
        initialized_files: &request["initialized_files"],
        dataset_producer: &request["dataset_producer"],
    })
}

pub(super) fn read_intent(backend: &Path, descriptor: &Value) -> Result<Value> {
    let path = common::bound_file(backend, descriptor, "候选会话原意图")?;
    let value = common::read_bound(backend, descriptor, "候选会话原意图")?;
    document::exact(
        &value,
        &[
            "format_version",
            "kind",
            "admission",
            "coordinator_source",
            "controller",
            "api_configuration",
            "worker_configuration",
            "private_environment",
        ],
        "候选会话原意图",
    )?;
    if value["format_version"] != 1
        || value["kind"] != INTENT_KIND
        || path.file_name().and_then(|name| name.to_str()) != Some("candidate-admission.json")
        || value["admission"]["kind"] != "restore-candidate-direct-admission"
        || value["admission"]["format_version"] != 1
    {
        return Err("候选会话意图类型、版本或路径不同".into());
    }
    Ok(value)
}

pub(super) fn require_live_intent(backend: &Path, intent: &Value) -> Result<()> {
    use crate::recovery::clone::native::lifecycle::lock::{ProcessGuard, owner_observation};
    let admission = &intent["admission"];
    let manifest = common::bound_file(backend, &admission["service_manifest"], "候选原服务清单")?;
    let run = manifest.parent().ok_or("候选原服务清单缺少账本")?;
    let (_, owner) = owner_observation(run)?.ok_or("候选源服务控制锁缺失")?;
    let expected = common::validate_process_identity(&intent["controller"])?;
    let pid = expected["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or("候选控制器 PID 无效")?;
    if owner["identity"] != expected
        || common::process_identity(pid)? != Some(expected)
        || common::bound_file(backend, &admission["service_state"], "候选原服务状态")?
            != run.join("state.json")
    {
        return Err("候选原控制器或实际运行代次变化".into());
    }
    ProcessGuard::require_existing_named_held(run, "run-control.guard")?;
    let runtime = common::bound_file(backend, &admission["runtime"], "候选角色运行文件")?;
    let directory = runtime.parent().ok_or("候选角色缺少原运行目录")?;
    for name in ["api-control.guard", "worker-control.guard"] {
        ProcessGuard::require_existing_named_held(directory, name)?;
    }
    Ok(())
}

pub(super) fn request(args: &Value) -> Result<Value> {
    document::exact(
        args,
        &[
            "backend",
            "registration",
            "initialized",
            "initialized_files",
            "dataset_producer",
        ],
        "CandidateDirectArguments: 直接来源准入参数",
    )?;
    let admission = Admission::read(Inputs {
        backend: &binding::path(&args["backend"])?,
        registration: &args["registration"],
        initialized: &args["initialized"],
        initialized_files: &args["initialized_files"],
        dataset_producer: &args["dataset_producer"],
    })?;
    let result = admission.summary()?;
    admission.check()?;
    Ok(result)
}

fn bound_bootstrap(
    backend: &Path,
    request: &Value,
    plan: &Value,
    initialized: &InitializedSource,
) -> Result<Document> {
    let bindings = &plan["fixture_bindings"];
    let (_, bootstrap) = document::bound_file(backend, &bindings["bootstrap"], "原 seed 环境")?;
    let config = binding::path(&request["config_dir"])?;
    if bootstrap.value["plan"]["review"] != request["review"]
        || bootstrap.value["plan"]["side"] != "seed"
        || bootstrap.value["plan"]["scope_id"] != request["target"]["scope_id"]
        || bootstrap.value["plan"]["execution_source"]
            != request["execution_backend"]["execution_source"]
        || bootstrap.value["execution_backend"] != request["execution_backend"]["path"]
        || bootstrap.value["config_dir"] != json!(config)
        || bootstrap
            .path
            .parent()
            .map(|parent| parent.join("environment.json"))
            .as_ref()
            != Some(&binding::path(&initialized.environment["path"])?)
        || plan["source"]["scope_id"] != request["target"]["scope_id"]
    {
        return Err("CandidateDirectReview: 原数据计划未绑定同一 seed 环境、配置和执行树".into());
    }
    Ok(bootstrap)
}

struct Storage {
    manifest: Value,
    state: Value,
    evidence: Value,
    generation: Value,
    current: Value,
}

impl Storage {
    fn read(
        backend: &Path,
        bootstrap: &Document,
        review: &Value,
        initialized: &InitializedSource,
    ) -> Result<Self> {
        let explicit_run = query::dispatch(backend, "service-run", &json!({"review":review}))?;
        let review_file = &initialized.request["review"]["path"];
        let context = query::dispatch(
            backend,
            "service-context",
            &json!({"review":review_file,"environment":bootstrap.path}),
        )?;
        let manifest = common::binding(&initialized.storage.join("manifest.json"))?;
        let state = common::binding(&initialized.storage.join("state.json"))?;
        if explicit_run != json!(initialized.storage)
            || context["run"] != explicit_run
            || context["sources"]["manifest"] != manifest
            || context["sources"]["bootstrap"] != document::binding(bootstrap)
            || context["history"]["closed"] != false
            || !context["history"]["external_recovery"].is_null()
        {
            return Err("正式候选 seed 服务登记不一致或存在未解决生命周期".into());
        }
        let services = query::dispatch(
            backend,
            "service-registered",
            &json!({"value":context,"settled":true}),
        )?;
        let original_storage = &initialized.request["storage"];
        if original_storage["rustfs"] != services["origin"]["storage"]
            || original_storage["redis"] != services["origin"]["redis"]
        {
            return Err("原初始化未绑定 seed 服务账本的同一首代".into());
        }
        query::dispatch(
            backend,
            "service-guard",
            &json!({"value":context,"running":null}),
        )?;
        let result = Self {
            manifest,
            state,
            evidence: services["evidence"].clone(),
            generation: context["history"]["active_generation"].clone(),
            current: json!({"rustfs":services["storage"],"redis":services["runtime"]["redis"]}),
        };
        result.check(backend)?;
        Ok(result)
    }

    fn check(&self, backend: &Path) -> Result<()> {
        for value in [
            &self.manifest,
            &self.state,
            &self.evidence["rustfs_tree"],
            &self.evidence["redis_runtime"],
        ] {
            common::bound_file(backend, value, "正式候选 seed 服务绑定")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_direct_admission_private_protocol_rejects_writes_and_unknown_fields() -> Result<()>
    {
        let args = json!({
            "backend":null,"registration":null,"initialized":null,
            "initialized_files":null,"dataset_producer":null
        });
        let mut message =
            json!({"operation":"candidate-direct-admission","arguments":args,"write":true});
        let error = super::super::execute(&serde_json::to_vec(&message)?)
            .unwrap_err()
            .to_string();
        assert!(error.contains("写入授权"));
        message["write"] = json!(false);
        message["arguments"]["source_rebind"] = json!({});
        let error = super::super::execute(&serde_json::to_vec(&message)?)
            .unwrap_err()
            .to_string();
        assert!(error.contains("CandidateDirectArguments"));
        Ok(())
    }
}
