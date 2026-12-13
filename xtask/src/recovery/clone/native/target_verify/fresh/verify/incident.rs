//! API 交接中断后只读比对初始化像。绝不把发生过启动的现场登记为 fresh。
#[path = "archive.rs"]
mod archive;
use super::{Registration, common, disjoint, document};
use crate::{
    Result,
    recovery::{
        clone::native::{
            digest,
            target_verify::{guard::Inputs, input::request},
        },
        full_stack::worker::{RoleGuard, controller, role::Role},
    },
};
pub(super) use archive::Closure;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(in crate::recovery::clone::native) struct Incident {
    binding: request::Binding,
    evidence: Value,
    request: Value,
    inputs: Inputs,
    guard: RoleGuard,
}

impl Incident {
    pub(super) fn open(
        backend: &Path,
        path: &Path,
        registration: &Registration,
        initialized: &Value,
        observation: &Path,
    ) -> Result<Self> {
        if !cfg!(windows) {
            return Err("API 交接事故复核仅支持 Windows".into());
        }
        let path = common::common_file(backend, path, "事故请求")?;
        let original = common::binding(&path)?;
        let data = document::read(&path)?;
        document::exact(
            &data,
            &["format_version", "operation_id", "initialized", "files"],
            "事故请求",
        )?;
        let target = common::read_bound(backend, &registration.value["request"], "原种子请求")?;
        if data["format_version"] != 1
            || data["initialized"] != *initialized
            || target["side"] != "seed"
        {
            return Err("事故请求未绑定原种子初始化".into());
        }
        let binding = request::validate(backend, &target)?;
        let runtime = directory(&binding)?;
        disjoint(observation, &runtime)?;
        let guard = RoleGuard::acquire_existing(Role::Api, &runtime)?;
        let names = check_layout(backend, &binding, &data["operation_id"])?;
        let mut paths = vec![path.clone()];
        for name in names.iter().filter(|n| n.as_str() != "api-control.guard") {
            paths.push(runtime.join(name));
        }
        let inputs = Inputs::open(paths)?;
        if common::binding(&path)? != original || document::read(&path)? != data {
            return Err("事故请求读取期间变化".into());
        }
        let evidence = observe(backend, &binding, &data)?;
        let incident = Self {
            binding,
            evidence,
            request: original,
            inputs,
            guard,
        };
        incident.guard.check()?;
        Ok(incident)
    }

    pub(in crate::recovery::clone::native) fn check(
        &self,
        backend: &Path,
        binding: &request::Binding,
    ) -> Result<()> {
        if binding.execution_backend != self.binding.execution_backend
            || binding.execution != self.binding.execution
            || binding.selected != self.binding.selected
        {
            return Err("事故复核代次与原始审阅不同".into());
        }
        self.guard.check()?;
        self.inputs.checkpoint()?;
        check_layout(backend, binding, &self.evidence["operation_id"])?;
        Ok(())
    }

    pub(super) fn seal(&self, backend: &Path, mut value: Value) -> Result<Value> {
        self.check(backend, &self.binding)?;
        self.inputs.check()?;
        let request = common::read_bound(backend, &self.request, "事故请求")?;
        let mut last = observe(backend, &self.binding, &request)?;
        value["reused_git_pids_after"] = last["reused_git_pids"].take();
        last["reused_git_pids"] = self.evidence["reused_git_pids"].clone();
        if last != self.evidence {
            return Err("事故窗口内角色证据发生变化".into());
        }
        self.guard.check()?;
        if value["status"] != "fresh_target_reverified"
            || value["remote_writes"] != 0
            || value["restore_qualified"] != false
        {
            return Err("事故复核缺少只读资源比对结果".into());
        }
        value["status"] = json!("interrupted_api_preimage_verified");
        value["incident"] = self.evidence.clone();
        value["incident_request"] = self.request.clone();
        value["restart_authorized"] = json!(false);
        Ok(value)
    }
}

fn directory(binding: &request::Binding) -> Result<PathBuf> {
    let path = Path::new(document::text(
        &binding.selected["runtime_dir"],
        "事故运行目录",
    )?);
    common::local_directory(&binding.execution_backend, path, "事故运行目录")
}

fn observe(backend: &Path, binding: &request::Binding, data: &Value) -> Result<Value> {
    let runtime = directory(binding)?;
    let id = &data["operation_id"];
    let names = check_layout(backend, binding, id)?;
    let mut files = json!({});
    for name in names {
        // Windows 对已加锁字节禁止其他句柄读取，Guard::check 从同一句柄确认唯一零字节。
        files[name.as_str()] = if name == "api-control.guard" {
            json!({"bytes":1,"sha256":"6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"})
        } else {
            let file = digest::file(&runtime.join(&name))?;
            json!({"bytes":file.bytes,"sha256":file.sha256})
        };
    }
    if files != data["files"] {
        return Err("事故目录与原始封存文件清单不一致".into());
    }
    let scope = &binding.selected;
    let evidence = controller::observe_interrupted_api_start(
        &binding.execution_backend,
        &runtime,
        document::text(&scope["api_url"], "事故 API")?,
        document::text(&scope["worker_ready_url"], "事故 Worker")?,
    )?;
    if evidence["scope_id"] != scope["scope_id"]
        || evidence["operation_id"] != *id
        || evidence.get("normal_job_exit_proof") != Some(&Value::Null)
    {
        return Err("事故观察与原始角色或操作不一致".into());
    }
    Ok(evidence)
}

fn check_layout(
    backend: &Path,
    binding: &request::Binding,
    id: &Value,
) -> Result<BTreeSet<String>> {
    use crate::local_test_path::{LocalTestPathKind, validate_local_test_path};
    let history = Path::new(document::text(
        &binding.selected["identity_ledger"],
        "身份账本",
    )?);
    validate_local_test_path(history, backend, LocalTestPathKind::StateDirectory)?;
    if history.try_exists()? {
        return Err("事故发生后已有身份准备目录".into());
    }
    let root = directory(binding)?;
    let names = expected_files(document::text(id, "原操作")?)?;
    let mut actual = BTreeSet::new();
    for prefix in ["", "api-control.lock", "artifacts"] {
        for entry in fs::read_dir(root.join(prefix))? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "事故文件名无效")?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if digest::linked(&metadata) {
                return Err("事故目录拒绝链接".into());
            }
            if prefix.is_empty()
                && matches!(name.as_str(), "api-control.lock" | "artifacts")
                && metadata.is_dir()
            {
                continue;
            }
            if !metadata.is_file() {
                return Err("事故目录出现未知子目录或设备".into());
            }
            actual.insert(if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            });
        }
    }
    if actual != names {
        return Err("事故目录缺失原件或已有其他操作".into());
    }
    Ok(names)
}

fn expected_files(id: &str) -> Result<BTreeSet<String>> {
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("原 API 操作编号无效".into());
    }
    let mut names: BTreeSet<_> = [
        "api.json",
        "api-tree.json",
        "api-control.guard",
        "backend-build.json",
        "binaries.json",
        "build-evidence.json",
        "runtime-evidence.json",
        "runtime.json",
        "source-pair.json",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    names.insert(format!("api-{id}.log"));
    for phase in ["ready", "stopped"] {
        names.insert(format!("api-members-{id}-{phase}.json"));
    }
    for receipt in ["owner", "request", "candidate", "supervisor", "progress"] {
        names.insert(format!("api-control.lock/{receipt}.json"));
    }
    for bin in [
        "ryframe",
        "ryframe-migrate",
        "ryframe-reset",
        "ryframe-worker",
    ] {
        names.insert(format!("artifacts/{bin}.exe"));
    }
    Ok(names)
}

#[cfg(test)]
#[test]
fn incident_layout_excludes_other_actions_and_preserves_fresh_rejection() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let backend = tmp.path().canonicalize()?;
    let runtime = backend.join(".local-tests/runtime");
    let ledger = backend.join(".local-tests/history");
    fs::create_dir_all(runtime.join("api-control.lock"))?;
    fs::create_dir(runtime.join("artifacts"))?;
    let id = "a".repeat(32);
    let binding = request::Binding {
        selected: json!({"runtime_dir":runtime,"identity_ledger":ledger}),
        execution_backend: backend.clone(),
        execution: Value::Null,
    };
    let names = expected_files(&id)?;
    for file in &names {
        fs::write(runtime.join(file), b"test")?;
    }
    assert_eq!(names.len(), 21);
    assert!(super::super::super::binding::never_started(&backend, &binding.selected).is_err());
    assert_eq!(check_layout(&backend, &binding, &json!(id))?, names);
    assert!(check_layout(&backend, &binding, &json!("b".repeat(32))).is_err());
    for file in [
        "api-control.lock/result.json",
        "worker.json",
        "producer-history.json",
    ] {
        let path = runtime.join(file);
        fs::write(&path, b"unknown")?;
        assert!(check_layout(&backend, &binding, &json!(id)).is_err());
        fs::remove_file(path)?;
    }
    let progress = runtime.join("api-control.lock/progress.json");
    fs::remove_file(&progress)?;
    assert!(check_layout(&backend, &binding, &json!(id)).is_err());
    fs::write(progress, b"test")?;
    fs::create_dir(&ledger)?;
    assert!(check_layout(&backend, &binding, &json!(id)).is_err());
    Ok(())
}
