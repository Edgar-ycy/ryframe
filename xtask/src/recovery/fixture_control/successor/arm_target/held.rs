//! 独立恢复沿用原维护构建；协调根与发布四根由同一恢复控制器另行持有。
use super::{Inputs, Result, bridge, common, digest, document, maintenance, verify_maintenance};
use crate::local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path};
use crate::recovery::{
    clone::native::target_verify::input::request_review::{self, Kind},
    inputs::{
        document as input,
        target::{TargetRequest, validate_b1_measurement, validate_candidate_recovery},
    },
};
use crate::recovery::{fixture_control::portable_path, runtime::dataset_authority::reads};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(in crate::recovery) struct HeldMaintenance {
    backend: PathBuf,
    request: TargetRequest,
    kind: Kind,
    execution: PathBuf,
    receipt: Value,
    build: BuildDirectory,
    settings: Settings,
    cache_paths: BTreeSet<PathBuf>,
}

impl HeldMaintenance {
    pub(in crate::recovery) fn open(
        backend: &Path,
        expected: &TargetRequest,
        bridges: &[Value],
    ) -> Result<Self> {
        outer_boundary()?;
        let review = request_review::read(backend, &expected.document.value["review"])?;
        let kind = Kind::read(&review)?;
        let target = &expected.document.value;
        let declared = execution_root(target, bridges, kind)?;
        let request = verified_request(backend, expected, kind)?;
        validate_absolute_path(backend, LocalTestPathKind::ExistingDirectory)?;
        validate_absolute_path(declared, LocalTestPathKind::ExistingDirectory)?;
        let execution = portable_path(&fs::canonicalize(declared)?);
        let coordinator = portable_path(&fs::canonicalize(backend)?);
        if execution != coordinator {
            validate_local_test_path(
                &execution,
                &coordinator,
                LocalTestPathKind::ExistingDirectory,
            )?;
        }
        let path = common::bound_file(&execution, &target["maintenance_build"], "候选维护收据")?;
        let receipt = document::read(&path)?;
        let build = BuildDirectory::open(&path, &receipt)?;
        if common::read_bound(&execution, &target["maintenance_build"], "持有的维护构建")?
            != receipt
        {
            return Err("持有期间维护收据变化".into());
        }
        let settings = Settings::open(&execution)?;
        let mut cache_paths = BTreeSet::from([PathBuf::from(document::text(
            &receipt["target_directory"],
            "维护构建缓存目录",
        )?)]);
        for item in document::object(&receipt["artifacts"], "维护产物")?.values() {
            cache_paths.insert(PathBuf::from(document::text(
                &item["cargo_executable"],
                "维护 Cargo 产物路径",
            )?));
        }
        let held = Self {
            backend: backend.to_owned(),
            request,
            kind,
            execution,
            receipt,
            build,
            settings,
            cache_paths,
        };
        held.full()?;
        Ok(held)
    }

    pub(in crate::recovery) fn checkpoint(
        &self,
        backend: &Path,
        target: &Value,
        bridges: &[Value],
    ) -> Result<()> {
        if reads::history::is_active()
            || !bridges.is_empty()
            || self.backend.as_os_str() != backend.as_os_str()
            || self.request.document.value != *target
        {
            return Err("维护原件核验不可跨越登记目标、来源桥接或历史窗口".into());
        }
        self.boundary()?;
        let jobs = bridge::build_jobs(&self.execution)?;
        maintenance::require_build_jobs(&self.receipt, jobs)?;
        if maintenance::toolchain(&self.execution, &maintenance::DefaultRunner)?
            != self.receipt["toolchain"]
            || bridge::build_jobs(&self.execution)? != jobs
        {
            return Err("维护构建工具链或并发度在恢复期间变化".into());
        }
        self.boundary()
    }

    pub(in crate::recovery) fn check_end(&self) -> Result<()> {
        outer_boundary()?;
        self.full()?;
        verified_request(&self.backend, &self.request, self.kind)?;
        Ok(())
    }

    fn full(&self) -> Result<()> {
        self.boundary()?;
        verify_maintenance(&self.backend, &self.request.document.value, &[])?;
        self.boundary()
    }

    fn boundary(&self) -> Result<()> {
        let root = execution_root(&self.request.document.value, &[], self.kind)?;
        if digest::linked_path(root)?.contains(&true)
            || portable_path(&fs::canonicalize(root)?) != self.execution
        {
            return Err("维护执行根路径变化".into());
        }
        self.build.check()?;
        self.settings.check()?;
        for path in &self.cache_paths {
            if digest::linked_path(path)?.contains(&true) {
                return Err("维护构建缓存路径经过链接".into());
            }
        }
        Ok(())
    }
}

fn outer_boundary() -> Result<()> {
    if reads::is_active() || reads::history::is_active() {
        return Err("维护原件首尾完整验证不能嵌套静态读取窗口".into());
    }
    Ok(())
}

// 首尾从原绑定回读。测量资格来自已就绪审阅和原 ARM 的目标请求。
fn verified_request(backend: &Path, expected: &TargetRequest, kind: Kind) -> Result<TargetRequest> {
    let (_, request) = input::bound_file(
        backend,
        &input::binding(&expected.document),
        "独立恢复目标请求",
    )?;
    let actual = match kind {
        Kind::B1RuntimeMeasurement => validate_b1_measurement(backend, request, None)?,
        Kind::CandidateRecovery => validate_candidate_recovery(backend, request, None)?,
        Kind::Comparison => return Err("普通比较目标不能复用独立恢复维护构建".into()),
    };
    if actual.document.value != expected.document.value
        || actual.selected != expected.selected
        || actual.execution != expected.execution
        || actual.execution_binding != expected.execution_binding
    {
        return Err("独立恢复维护构建与原 ARM 目标、审阅或执行根绑定不一致".into());
    }
    Ok(actual)
}

fn execution_root<'a>(target: &'a Value, bridges: &[Value], kind: Kind) -> Result<&'a Path> {
    let declared = &target["execution_backend"];
    document::exact(declared, &["path", "execution_source"], "候选发布执行根")?;
    let eligible = match kind {
        Kind::CandidateRecovery => target["candidate_relationship"].is_object(),
        Kind::B1RuntimeMeasurement => target.get("candidate_relationship").is_none(),
        Kind::Comparison => return Err("普通比较目标不能复用独立恢复维护构建".into()),
    };
    if !bridges.is_empty()
        || target["side"] != "candidate"
        || !declared["execution_source"].is_object()
        || !eligible
    {
        return Err("维护原件复用要求无桥接、已发布且与审阅类型一致的独立候选".into());
    }
    Ok(Path::new(document::text(
        &declared["path"],
        "候选发布路径",
    )?))
}

struct BuildDirectory {
    root: PathBuf,
    directory: Inputs,
    members: BTreeSet<PathBuf>,
    files: Vec<Inputs>,
}

impl BuildDirectory {
    fn open(path: &Path, receipt: &Value) -> Result<Self> {
        let root = path.parent().ok_or("维护构建缺少父目录")?.to_owned();
        let directory = Inputs::directory(&root)?;
        let mut members = BTreeSet::from([path.to_owned()]);
        for role in ["reset", "migrate", "tenant-data"] {
            let file = PathBuf::from(document::text(
                &receipt["artifacts"][role]["executable"],
                "维护构建程序",
            )?);
            if file.parent() != Some(root.as_path()) {
                return Err("维护程序不属于原构建目录".into());
            }
            members.insert(file);
            for extension in ["jsonl", "log"] {
                members.insert(root.join(format!("{role}.cargo.{extension}")));
            }
        }
        check_members(&root, &members)?;
        let files = members
            .iter()
            .map(|file| Inputs::hold_file(file))
            .collect::<Result<_>>()?;
        let build = Self {
            root,
            directory,
            members,
            files,
        };
        build.check()?;
        Ok(build)
    }

    fn check(&self) -> Result<()> {
        self.directory.check_identities()?;
        check_members(&self.root, &self.members)?;
        for file in &self.files {
            file.check_identities()?;
        }
        Ok(())
    }
}

fn check_members(root: &Path, expected: &BTreeSet<PathBuf>) -> Result<()> {
    if present(&root.join("failed.json"))? {
        return Err("维护构建存在失败收据".into());
    }
    let actual = fs::read_dir(root)?
        .map(|entry| entry.map(|item| item.path()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    if expected.len() != 10 || actual != *expected {
        return Err("维护构建目录必须恰好包含原收据、三份程序和六份构建日志".into());
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool> {
    if digest::linked_path(path)?.contains(&true) {
        return Err("维护原件路径不能经过链接".into());
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err("维护原件路径不是普通文件".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

struct Settings {
    files: Inputs,
    absent: Vec<PathBuf>,
}

impl Settings {
    fn open(root: &Path) -> Result<Self> {
        let mut files = Vec::new();
        let mut absent = Vec::new();
        for path in [
            root.join("config/tools.toml"),
            root.join(".local-tests/tools.toml"),
        ] {
            if present(&path)? {
                files.push(path);
            } else {
                absent.push(path);
            }
        }
        Ok(Self {
            files: Inputs::open(files)?,
            absent,
        })
    }

    fn check(&self) -> Result<()> {
        self.files.check()?;
        for path in &self.absent {
            if present(path)? {
                return Err("原本缺省的维护工具配置已出现".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/successor/arm_target/held.rs"]
mod tests;
