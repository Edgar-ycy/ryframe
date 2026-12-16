//! 独立恢复沿用原维护构建；协调根与发布四根由同一恢复控制器另行持有。
use super::{Inputs, Result, bridge, common, digest, document, maintenance, verify_maintenance};
use crate::local_test_path::{LocalTestPathKind, validate_absolute_path, validate_local_test_path};
use crate::recovery::{
    clone::native::target_verify::input::request_review::{self, Kind},
    inputs::{
        document as input,
        target::{
            TargetRequest, validate_b1_measurement, validate_candidate_recovery, validate_successor,
        },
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
        let kind = review_kind(backend, expected)?;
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

    pub(super) fn check_storage(&self, target: &Value, run: &Path) -> Result<()> {
        if is_r4next(&self.request.document.value) || is_r4next(target) {
            if self.request.document.value != *target {
                return Err("后继初始化请求与维护构建的已签请求不一致".into());
            }
            shared_service(&self.backend, &self.request, run, None)?;
        }
        Ok(())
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

const REQUEST: &str = "2bd8a87671b0470bb6ac11475a16f5f3379001a096d506c886f70a1b9b3a0e98";
const MANIFEST: &str = "8e68e935639bc8c2d11135cbdbf98db6f43ae08d4db44f92a2a9f479fdba0104";

fn is_r4next(target: &Value) -> bool {
    target["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
}

// Kind 只选择拓扑。v2 的实际审阅、原关系及签收由 verified_request 完整重建。
fn review_kind(backend: &Path, expected: &TargetRequest) -> Result<Kind> {
    let target = &expected.document.value;
    if is_r4next(target) {
        return Ok(Kind::CandidateRecovery);
    }
    Kind::read(&request_review::read(backend, &target["review"])?)
}

pub(in crate::recovery) fn claim_kind(
    backend: &Path,
    expected: &TargetRequest,
    run: &Path,
    export: &Value,
) -> Result<Kind> {
    let kind = review_kind(backend, expected)?;
    if is_r4next(&expected.document.value) {
        let actual = verified_request(backend, expected, kind)?;
        shared_service(backend, &actual, run, Some(export))?;
    }
    Ok(kind)
}

// 取锁前与持锁后必须是同一原服务、后继请求和正式导出。签收与实时服务另由恢复窗口核验。
fn shared_service(
    backend: &Path,
    request: &TargetRequest,
    run: &Path,
    export: Option<&Value>,
) -> Result<()> {
    let target = &request.document.value;
    let relation = common::read_bound(backend, &target["candidate_relationship"], "后继签收关系")?;
    let binding = |file: &str| {
        common::binding(&common::common_file(
            backend,
            &run.join(file),
            "原共享服务",
        )?)
    };
    let child = binding("candidate-source-export/dual-successor/manifest.json")?;
    if child["sha256"] != MANIFEST {
        return Err("独立恢复要求 r4 原服务的唯一双后继清单".into());
    }
    let manifest = common::read_bound(backend, &child, "原双后继清单")?;
    let terminal = common::read_bound(backend, &manifest["terminal"], "原双服务终态")?;
    let service = binding("manifest.json")?;
    let result = binding("candidate-source-export/resumed/results/0001.json")?;
    if manifest["service_manifest"] != service
        || terminal["service_manifest"] != service
        || manifest["successor_request"] != input::binding(&request.document)
        || terminal["source_export"] != result
        || !matches_relation(target, &relation, &result, export)
    {
        return Err("后继签发、原服务目录与正式导出不一致".into());
    }
    Ok(())
}

fn matches_relation(
    target: &Value,
    relation: &Value,
    result: &Value,
    export: Option<&Value>,
) -> bool {
    is_r4next(target)
        && target["review"].is_object()
        && result.is_object()
        && relation["review"] == target["review"]
        && relation["target"]["scope_id"] == target["target"]["scope_id"]
        && relation["source_export"]["result"] == *result
        && export.is_none_or(|value| relation["source_export"] == *value)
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
        Kind::CandidateRecovery if is_r4next(&request.value) => {
            if request.sha256() != REQUEST {
                return Err("独立恢复仅能使用已签收的 r4next 原请求".into());
            }
            validate_successor(backend, request, None)?
        }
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
