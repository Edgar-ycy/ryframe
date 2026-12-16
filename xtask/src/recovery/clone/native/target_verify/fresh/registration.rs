//! 工作区与 storage run 的固定输入窗口；锁释放失败与主错误同时保留。
use super::super::super::{
    json as document,
    lifecycle::lock::{ProcessGuard, RunLock},
    resources::common,
};
use super::{
    super::{binding, cli},
    storage,
};
use crate::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) struct Registration {
    pub(super) backend: PathBuf,
    pub(super) workspace: PathBuf,
    pub(super) target: PathBuf,
    pub(super) value: Value,
    pub(super) binding: Value,
    pub(super) environment: Value,
    pub(super) storage: PathBuf,
    storage_state: Value,
}

impl Registration {
    pub(crate) fn load(backend: &Path, workspace: &Path) -> Result<Self> {
        let observed = cli::execute(
            backend,
            workspace,
            "cli-registration",
            &serde_json::json!({}),
        )?;
        let value = &observed["value"];
        let environment =
            binding::private_environment(backend, &value["environment"])?["environment"].clone();
        let storage = storage::load(backend, &value["storage_run"])?;
        let result = Self {
            backend: backend.to_owned(),
            workspace: workspace.to_owned(),
            target: PathBuf::from(document::text(
                &value["target_directory"],
                "fresh 目标目录",
            )?),
            value: value.clone(),
            binding: observed["binding"].clone(),
            environment,
            storage_state: common::binding(&storage.join("state.json"))?,
            storage,
        };
        result.check(true)?;
        Ok(result)
    }

    pub(super) fn check(&self, state: bool) -> Result<()> {
        let filename = self.workspace.join("registration.json");
        if common::binding(&filename)? != self.binding
            || document::read(&filename)? != self.value
            || binding::private_environment(&self.backend, &self.value["environment"])?["environment"]
                != self.environment
        {
            return Err("fresh 登记或私有环境在阶段期间变化".into());
        }
        common::bound_file(&self.backend, &self.value["request"], "fresh 固定请求")?;
        if storage::load(&self.backend, &self.value["storage_run"])? != self.storage
            || state && common::binding(&self.storage.join("state.json"))? != self.storage_state
        {
            return Err("fresh 存储运行在阶段期间变化".into());
        }
        Ok(())
    }

    pub(crate) fn execute<T>(
        &self,
        operation: impl FnOnce(Option<&Path>) -> Result<T>,
    ) -> Result<T> {
        self.execute_with(None, operation)
    }

    pub(super) fn execute_with<T>(
        &self,
        successor: Option<&super::successor::Admission>,
        operation: impl FnOnce(Option<&Path>) -> Result<T>,
    ) -> Result<T> {
        let availability =
            storage::availability(&self.backend, &self.storage, &self.value["storage_run"])?;
        if !availability.is_null() && availability["available"] != true {
            return Err(document::text(&availability["reason"], "服务不可用原因")?
                .to_owned()
                .into());
        }
        let request = common::read_bound(&self.backend, &self.value["request"], "fresh 请求")?;
        let active = if availability["active_generation"]["kind"] == "initial"
            && request.get("candidate_relationship").is_none()
        {
            None
        } else {
            Some(self.storage.as_path())
        };
        if let Some(proof) = successor {
            proof.registration(
                &self.backend,
                &self.target,
                &self.value,
                &request,
                &self.storage,
            )?;
        } else {
            crate::recovery::fixture_control::request::admit_candidate_target(
                &self.backend,
                &request,
                &self.value["environment"],
            )?;
        }
        super::super::storage::redis_layout::require_windows(&request["storage"]["redis"])?;
        crate::recovery::fixture_control::review::reconciled::validate_request(
            &self.backend,
            &request,
            &self.storage,
        )?;
        let binaries = match successor {
            Some(proof) => {
                super::super::binding_request::successor_binaries(&self.backend, &request, proof)?
            }
            None => super::super::binding_request::binaries(&self.backend, &request)?,
        };
        let paths = document::array(&binaries["bindings"], "fresh 二进制")?
            .iter()
            .map(super::super::input::request::external_file)
            .collect::<Result<Vec<_>>>()?;
        let binary_guard = super::super::guard::Inputs::open(paths)?;
        let guard = ProcessGuard::acquire(&self.storage)?;
        let lock = RunLock::claim(&self.storage)?;
        let result = (|| {
            self.check(true)?;
            let result = operation(active);
            combine(combine(result, self.check(true)), binary_guard.check())
        })();
        combine(combine(result, lock.release()), guard.check())
    }
}

/// 消费已发布初始化快照和原请求，不从当前远端反推历史收据。
pub(in crate::recovery) struct InitializedSource {
    pub(in crate::recovery) registration: Value,
    pub(in crate::recovery) initialized: Value,
    pub(in crate::recovery) files: Value,
    pub(in crate::recovery) environment: Value,
    pub(in crate::recovery) storage: PathBuf,
    pub(in crate::recovery) original: Value,
    pub(in crate::recovery) request: Value,
    registered: Registration,
}

impl InitializedSource {
    #[cfg(windows)]
    pub(in crate::recovery::clone::native) fn registered_environment(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>> {
        super::environment::registered(&self.registered, &self.request)
    }

    pub(in crate::recovery) fn read(
        backend: &Path,
        registration: &Value,
        initialized: &Value,
        files: &Value,
    ) -> Result<Self> {
        let registered_file = common::bound_file(backend, registration, "原初始化登记")?;
        let workspace = registered_file.parent().ok_or("原初始化登记缺少工作区")?;
        if registered_file != workspace.join("registration.json") {
            return Err("原初始化登记不是固定文件".into());
        }
        let registered = Registration::load(backend, workspace)?;
        let filename = registered.target.join("initialized.json");
        if registered.binding != *registration
            || common::bound_file(backend, initialized, "初始化原结果")? != filename
        {
            return Err("原初始化结果与登记工作区不一致".into());
        }
        let (original, request) = super::super::published::unlocked_history(backend, &filename)?;
        let fixed = super::snapshot::verify(
            backend,
            workspace,
            &registered.target,
            registration,
            "initialized",
        )?;
        if fixed != *files
            || common::read_bound(backend, &registered.value["request"], "原初始化请求")? != request
        {
            return Err("初始化没有绑定原发布快照和同一个请求".into());
        }
        let source = Self {
            registration: registration.clone(),
            initialized: initialized.clone(),
            files: files.clone(),
            environment: registered.value["environment"].clone(),
            storage: registered.storage.clone(),
            original,
            request,
            registered,
        };
        source.check()?;
        Ok(source)
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.registered.check(true)?;
        common::bound_file(&self.registered.backend, &self.initialized, "原初始化结果")?;
        common::bound_file(&self.registered.backend, &self.files, "原初始化文件清单")?;
        Ok(())
    }
}

pub(crate) struct Workspace {
    path: PathBuf,
    identity: (u64, u64),
    guard: ProcessGuard,
}

impl Workspace {
    pub(crate) fn claim(backend: &Path, workspace: &Path) -> Result<Self> {
        common::local_directory(backend, workspace, "fresh 工作区")?;
        let identity = common::device_inode_for(workspace, &std::fs::symlink_metadata(workspace)?)?;
        let guard = ProcessGuard::acquire_named(workspace, "fresh-target.guard")?;
        let value = Self {
            path: workspace.to_owned(),
            identity,
            guard,
        };
        value.check()?;
        Ok(value)
    }
    pub(super) fn check(&self) -> Result<()> {
        let metadata = std::fs::symlink_metadata(&self.path)?;
        if !metadata.is_dir()
            || crate::recovery::clone::native::digest::linked(&metadata)
            || common::device_inode_for(&self.path, &metadata)? != self.identity
        {
            return Err("fresh 工作区在阶段期间被替换".into());
        }
        self.guard.check()
    }
    pub(crate) fn finish<T>(self, result: Result<T>) -> Result<T> {
        combine(result, self.check())
    }
}

pub(super) fn combine<T>(result: Result<T>, check: Result<()>) -> Result<T> {
    match (result, check) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => {
            Err(format!("{error}；固定输入或锁收尾同时失败：{check}").into())
        }
    }
}
