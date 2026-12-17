//! 在独立登记与目标存储锁中消费单侧 B1 测量 ARM 请求。
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{
    arm::{CANDIDATE_KIND, INDEPENDENT_B1_KIND},
    arm_target::{self, IndependentB1Review, Target},
};
use crate::{
    Result,
    cli::FixtureSuccessorArmInput,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            cache::{
                binding::source::relationship,
                handoff::locks::{Storage, registered_target},
            },
            digest,
            export::frozen::HeldPayloads,
            input, json as native,
            lifecycle::lock::{ProcessGuard, RunLock, owner_observation},
            resources::common,
            target_verify::guard::Inputs,
        },
        fixture_control::portable_path,
        inputs::document::{self, Document},
        source::evidence::comparison::published::{self, Verified},
    },
};

#[path = "arm_input/direct.rs"]
pub(super) mod direct;
#[path = "arm_input/receipt.rs"]
mod receipt;
#[path = "arm_input/source_history.rs"]
mod source_history;
pub(in crate::recovery) use receipt::IndependentB1Receipt;

const RUN_KIND: &str = "devex-clone-independent-b1-arm-run";
const INTENT_KIND: &str = "devex-clone-independent-b1-arm-intent";
const RESULT_KIND: &str = "devex-clone-independent-b1-arm-result";
const RESULT_STATUS: &str = "independent_b1_arm_input_registered";

const REQUEST_FIELDS: &[&str] = &[
    "format_version",
    "kind",
    "source_registration",
    "review_successor",
    "source_export",
    "source_export_result",
    "source_rebind",
    "source_generation",
    "id",
    "initialized",
    "target_registration",
    "target_initialized_files",
    "target_environment",
    "copy_directory",
    "build_bridges",
    "independent_b1_review",
    "independent_b1_collision_projection",
];

pub(in crate::recovery::fixture_control) fn run(
    backend: &Path,
    options: &FixtureSuccessorArmInput,
) -> Result<Value> {
    let directory = new_directory(backend, &options.run_dir)?;
    let (bound, initial) = with_arm_reads(|| {
        let bound = Bound::read(backend, &options.request, None)?;
        source_history::require_ready(&bound)?;
        let initial = bound.observe(
            false,
            #[cfg(windows)]
            None,
        )?;
        Ok((bound, initial))
    })?;
    let storage = registered_target(
        backend,
        &initial.target.registration,
        &initial.target.generation,
    )?;
    bound.check_paths(&directory, &storage, &initial.review)?;
    common::ensure_new_directory(backend, &directory, "独立 B1 ARM 登记目录")?;
    let metadata = fs::symlink_metadata(&directory)?;
    let (device, inode) = common::device_inode_for(&directory, &metadata)?;
    let identity = json!({"path":directory, "device":device, "inode":inode});
    let run = Registration {
        directory,
        identity,
    };
    match run.execute(&bound, &initial) {
        Ok(result) => Ok(result),
        Err(error) => finish(Err(error), run.record_failure(&bound)),
    }
}

/// 已发布的独立后继由目标核验持有导出。锁前和持锁观察分别重建历史退出证明，
/// 不在显式持有者外另开 ARM 命令的导出窗口。
pub(in crate::recovery) fn with_registration_history<T>(
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    #[cfg(windows)]
    let operation = || crate::recovery::full_stack::worker::sealed::with_arm_history(operation);
    crate::recovery::fixture_control::services::lifecycle::readonly::with_retired_window(operation)
}

pub(in crate::recovery) fn with_arm_reads<T>(operation: impl FnOnce() -> Result<T>) -> Result<T> {
    #[cfg(windows)]
    let operation = || crate::recovery::full_stack::worker::sealed::with_arm_history(operation);
    crate::recovery::fixture_control::services::lifecycle::readonly::with_retired_window(|| {
        relationship::with_arm_export(operation)
    })
}

#[derive(PartialEq)]
struct Observation {
    target: Target,
    review: IndependentB1Review,
}

struct Bound<'a> {
    backend: &'a Path,
    request: Document,
    source: Source,
    work: PathBuf,
    copy: PathBuf,
    inputs: Inputs,
}

enum Source {
    Historical(Verified),
    Direct(Box<direct::Source>),
}

impl Source {
    fn read(backend: &Path, request: &Value, held: Option<&HeldPayloads>) -> Result<Self> {
        if direct::Mode::from_request(request).is_some() {
            let source = direct::Source::read(
                backend,
                &request["direct_relationship"],
                &request["source_export"]["result"],
                held,
                request.get("verification"),
            )?;
            source.verify_request(request)?;
            return Ok(Self::Direct(Box::new(source)));
        }
        let source = published::verified(
            backend,
            &request["source_export_result"],
            Some(&request["review_successor"]),
        )?;
        verify_source(request, &source)?;
        Ok(Self::Historical(source))
    }

    fn identity(&self) -> &Value {
        match self {
            Self::Historical(source) => &source.identity,
            Self::Direct(source) => &source.identity,
        }
    }

    fn state(&self) -> &Value {
        match self {
            Self::Historical(source) => &source.state,
            Self::Direct(source) => &source.state,
        }
    }

    fn run(&self) -> Result<&Path> {
        match self {
            Self::Historical(source) => value_path(&source.source["directory"]),
            Self::Direct(source) => Ok(source.run()),
        }
    }

    fn request(&self) -> &Value {
        match self {
            Self::Historical(source) => &source.source["request"],
            Self::Direct(source) => &source.request,
        }
    }

    fn request_binding(&self) -> &Value {
        match self {
            Self::Historical(source) => &source.source["source_request"],
            Self::Direct(source) => &source.identity["source_request"],
        }
    }

    fn check(&self, backend: &Path) -> Result<()> {
        match self {
            Self::Historical(source) => source.check(backend),
            Self::Direct(source) => source.check(backend),
        }
    }
}

impl<'a> Bound<'a> {
    fn read(backend: &'a Path, path: &Path, held: Option<&HeldPayloads>) -> Result<Self> {
        use crate::recovery::timing::projection::at;
        let request = at(
            "ARM 私有请求原件",
            document::read(path, backend, "独立 B1 ARM 私有请求"),
        )?;
        at("ARM 请求结构", validate_request(&request.value))?;
        let value = &request.value;
        let source = at("ARM 来源身份或请求绑定", Source::read(backend, value, held))?;
        let target = at(
            "ARM 目标登记原件",
            common::bound_file(backend, &value["target_registration"], "独立 B1 目标登记"),
        )?;
        if target
            .file_name()
            .is_none_or(|name| name != "registration.json")
        {
            return Err("独立 B1 ARM 必须使用原目标 registration.json".into());
        }
        let work = target.parent().ok_or("独立 B1 目标缺少工作区")?.to_owned();
        let copy = at(
            "ARM 复制目录缺席",
            new_directory(backend, value_path(&value["copy_directory"])?),
        )?;
        let export = common::bound_file(backend, &source.identity()["export"], "原共享导出原件")?;
        let inputs = Inputs::open([request.path.clone(), export])?;
        let bound = Self {
            backend,
            request,
            source,
            work,
            copy,
            inputs,
        };
        at("ARM 来源和目录后验", bound.check())?;
        Ok(bound)
    }

    fn check(&self) -> Result<()> {
        self.inputs.check()?;
        self.request.assert_unchanged()?;
        self.source.check(self.backend)?;
        common::bound_file(
            self.backend,
            &self.source.identity()["export"],
            "原共享导出原件",
        )?;
        if new_directory(
            self.backend,
            value_path(&self.request.value["copy_directory"])?,
        )? != self.copy
        {
            return Err("独立 B1 ARM 原复制路径的目录定位变化".into());
        }
        Ok(())
    }

    fn is_candidate(&self) -> bool {
        self.request.value["kind"] == CANDIDATE_KIND
            || self.direct_mode() == Some(direct::Mode::Functional)
    }

    fn direct_mode(&self) -> Option<direct::Mode> {
        direct::Mode::from_request(&self.request.value)
    }

    fn observe(
        &self,
        live: bool,
        #[cfg(windows)] protected: Option<&arm_target::projection::Projection>,
    ) -> Result<Observation> {
        self.check()?;
        let request = &self.request.value;
        let bridges = native::array(&request["build_bridges"], "独立 B1 ARM 构建桥接")?;
        let (target, review) = match &self.source {
            Source::Direct(source) => arm_target::observe_direct(
                self.backend,
                &self.work,
                source,
                self.direct_mode().ok_or("直建 ARM 缺少精确目标类型")?,
                live,
                #[cfg(windows)]
                protected,
            )?,
            Source::Historical(source) => self.observe_historical(source, bridges, live)?,
        };
        if target.side != "candidate"
            || target.registration != request["target_registration"]
            || target.initialized != request["initialized"]
            || target.files != request["target_initialized_files"]
            || target.environment != request["target_environment"]
            || review.binding != request["independent_b1_review"]
            || review.collision_projection != request["independent_b1_collision_projection"]
        {
            return Err("独立 B1 ARM 请求与当前初始化、审阅或碰撞投影不同".into());
        }
        self.check()?;
        Ok(Observation { target, review })
    }

    fn observe_historical(
        &self,
        source: &Verified,
        bridges: &[Value],
        live: bool,
    ) -> Result<(Target, IndependentB1Review)> {
        let binding = &self.request.value["review_successor"];
        let scope = &source.source["request"]["source"];
        if self.is_candidate() {
            arm_target::observe_candidate(
                self.backend,
                &self.work,
                binding,
                &source.source["review_successor"],
                scope,
                bridges,
                live,
            )
        } else {
            arm_target::observe_independent_b1(
                self.backend,
                &self.work,
                binding,
                scope,
                bridges,
                live,
            )
        }
    }

    fn check_paths(
        &self,
        directory: &Path,
        storage: &Path,
        review: &IndependentB1Review,
    ) -> Result<()> {
        require_disjoint_paths(directory, &self.copy)?;
        let source_run = self.source.run()?;
        for output in [directory, self.copy.as_path()] {
            for path in [source_run, &self.work, storage, &self.request.path] {
                require_disjoint_paths(output, path)?;
            }
            match &self.source {
                Source::Direct(source) => source.protect_output(
                    output,
                    review,
                    self.direct_mode().ok_or("直建 ARM 缺少精确目标类型")?,
                )?,
                Source::Historical(source) => {
                    self.check_historical_paths(output, review, source)?
                }
            }
        }
        Ok(())
    }

    fn check_historical_paths(
        &self,
        output: &Path,
        review: &IndependentB1Review,
        source: &Verified,
    ) -> Result<()> {
        let collision = &source.source["review_successor"]["collision_projection"];
        for role in ["predecessor", "successor"] {
            for item in native::array(&collision[role]["paths"], "原关系受保护路径")? {
                if !self.is_candidate()
                    || role != "successor"
                    || item["owner"] != "successor.future"
                {
                    require_disjoint_paths(output, value_path(&item["identity"])?)?;
                }
            }
        }
        if !self.is_candidate() {
            for item in native::array(&review.collision_projection["paths"], "B1 目标受保护路径")?
            {
                if item["owner"] != "measurement.future" {
                    require_disjoint_paths(output, value_path(&item["identity"])?)?;
                }
            }
        }
        Ok(())
    }

    fn intent(
        &self,
        manifest: &Document,
        owner: &Value,
        observed: &Observation,
        original_state: &Value,
        history: &source_history::SourceHistory,
    ) -> Value {
        let target = &observed.target;
        json!({
            "format_version":1, "kind":INTENT_KIND,
            "registration":document::binding(manifest), "controller":owner,
            "request":document::binding(&self.request),
            "source_export":self.source.identity(), "source_state":original_state,
            "source_state_snapshot":document::binding(&history.snapshot),
            "source_run":history.directory,
            "target_side":target.side, "target_registration":target.registration,
            "initialized":target.initialized, "target_initialized_files":target.files,
            "target_environment":target.environment, "target_storage_run":target.generation,
            "target_storage_state":target.state, "independent_b1_review":observed.review.binding,
            "independent_b1_collision_projection":observed.review.collision_projection,
            "copy_directory":self.request.value["copy_directory"],
            "remote_writes":0, "restore_qualified":false,
        })
    }
}

struct Registration {
    directory: PathBuf,
    identity: Value,
}

impl Registration {
    fn execute(&self, bound: &Bound<'_>, initial: &Observation) -> Result<Value> {
        common::directory_identity(bound.backend, &self.identity)?;
        let manifest = publish(
            bound.backend,
            &self.directory.join("manifest.json"),
            &json!({
                "format_version":1, "kind":RUN_KIND,
                "directory":self.identity, "id":bound.request.value["id"],
                "request":document::binding(&bound.request),
                "request_canonical_sha256":digest::plan_hash(&bound.request.value)?,
                "copy_directory":bound.request.value["copy_directory"],
            }),
        )?;
        let process = ProcessGuard::acquire(&self.directory)?;
        let local = RunLock::claim(&self.directory)?;
        let check = || {
            process.check()?;
            local.verify()?;
            common::directory_identity(bound.backend, &self.identity)?;
            manifest.assert_unchanged()
        };
        let result = self.under_storage(bound, initial, &manifest, &check);
        let result = finish(result, check());
        let result = finish(result, local.release());
        finish(result, process.check())
    }

    fn under_storage(
        &self,
        bound: &Bound<'_>,
        initial: &Observation,
        manifest: &Document,
        local: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        local()?;
        let storage = Storage::acquire_independent_target(
            bound.backend,
            &self.directory,
            &initial.target.registration,
            &initial.target.generation,
        )?;
        let result = with_arm_reads(|| {
            let check = || {
                local()?;
                storage.check()?;
                if bound.observe(
                    true,
                    #[cfg(windows)]
                    None,
                )? != *initial
                {
                    return Err("独立 B1 ARM 取得目标锁后的观察与原登记不同".into());
                }
                local()?;
                storage.check()
            };
            check()?;
            let (_, owner) =
                owner_observation(&self.directory)?.ok_or("独立 B1 ARM 缺少本地控制锁")?;
            self.publish(bound, initial, manifest, &owner, &check)
        });
        let result = finish(result, local());
        let result = finish(result, storage.check());
        storage.finish(result)
    }

    fn publish(
        &self,
        bound: &Bound<'_>,
        observed: &Observation,
        manifest: &Document,
        owner: &Value,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let target = &observed.target;
        let source_history = source_history::capture(bound, &self.directory)?;
        check()?;
        let intent = publish(
            bound.backend,
            &self.directory.join("intent.json"),
            &bound.intent(
                manifest,
                owner,
                observed,
                bound.source.state(),
                &source_history,
            ),
        )?;
        check()?;
        intent.assert_unchanged()?;
        source_history.check(bound.backend)?;
        let result = publish(
            bound.backend,
            &self.directory.join("result.json"),
            &json!({
                "format_version":1, "kind":RESULT_KIND,
                "status":RESULT_STATUS,
                "registration":document::binding(manifest), "intent":document::binding(&intent),
                "request":document::binding(&bound.request), "target_side":target.side,
                "remote_writes":0, "restore_qualified":false,
            }),
        )?;
        check()?;
        intent.assert_unchanged()?;
        source_history.check(bound.backend)?;
        result.assert_unchanged()?;
        Ok(
            json!({"status":result.value["status"], "receipt":document::binding(&result),
            "remote_writes":0, "restore_qualified":false}),
        )
    }

    fn record_failure(&self, bound: &Bound<'_>) -> Result<()> {
        common::directory_identity(bound.backend, &self.identity)?;
        native::publish_new(
            &self.directory.join("failure.json"),
            &json!({"format_version":1,"kind":"devex-clone-independent-b1-arm-failure",
                "status":"unconfirmed","directory":self.identity,
                "request":document::binding(&bound.request),
                "remote_writes":0,"restore_qualified":false}),
            "独立 B1 ARM 失败收据",
        )
    }
}

fn validate_request(value: &Value) -> Result<()> {
    let version = if value["kind"] == direct::SUCCESSOR_KIND {
        2
    } else {
        1
    };
    if value["format_version"] != version {
        return Err("独立 B1 ARM 请求的版本与用途不一致".into());
    }
    match value["kind"].as_str() {
        Some(INDEPENDENT_B1_KIND | CANDIDATE_KIND) => {
            native::exact(value, REQUEST_FIELDS, "独立 B1 ARM 请求")?;
        }
        Some(direct::FUNCTIONAL_KIND | direct::MEASUREMENT_KIND | direct::SUCCESSOR_KIND) => {
            direct::validate_request(value)?
        }
        _ => return Err("独立 B1 ARM 请求类型无效".into()),
    }
    input::name(native::text(&value["id"], "独立 B1 ARM 请求 ID")?)?;
    Ok(())
}

fn verify_source(request: &Value, source: &Verified) -> Result<()> {
    let expected = &source.identity;
    if (request["kind"] == CANDIDATE_KIND)
        != relationship::is_candidate(&source.source["review_successor"])
    {
        return Err("独立 ARM 请求与已发布来源的审阅关系模式不同".into());
    }
    for (requested, verified) in [
        ("source_registration", "source_registration"),
        ("source_rebind", "source_rebind"),
        ("review_successor", "review_successor"),
        ("source_generation", "source_generation"),
        ("source_export_result", "result"),
        ("source_export", "export"),
    ] {
        if expected[verified].is_null() || request[requested] != expected[verified] {
            return Err("独立 B1 ARM 请求与原 h 已发布共享导出不同".into());
        }
    }
    if source.source["seed_target"]["side"] != "seed"
        || source.source["review_successor"]["source_result"] != expected["source_registration"]
        || source.source["manifest"]["build_bridges"] != request["build_bridges"]
    {
        return Err("独立 B1 ARM 请求未绑定共享来源的原角色或构建桥接".into());
    }
    Ok(())
}

fn new_directory(backend: &Path, path: &Path) -> Result<PathBuf> {
    validate_local_test_path(path, backend, LocalTestPathKind::NewDirectory)?;
    let parent = path.parent().ok_or("独立 B1 ARM 输出缺少父目录")?;
    let name = path.file_name().ok_or("独立 B1 ARM 输出缺少目录名")?;
    let path = portable_path(&parent.canonicalize()?).join(name);
    Ok(validate_local_test_path(
        &path,
        backend,
        LocalTestPathKind::NewDirectory,
    )?)
}

fn value_path(value: &Value) -> Result<&Path> {
    Ok(Path::new(native::text(value, "独立 B1 ARM 路径")?))
}

pub(super) fn require_disjoint_paths(left: &Path, right: &Path) -> Result<()> {
    let left = portable_path(left);
    let right = portable_path(right);
    if relationship::paths_overlap(&left.to_string_lossy(), &right.to_string_lossy()) {
        return Err("独立 B1 ARM 输出路径与现有资源或复制路径重叠".into());
    }
    Ok(())
}

fn publish(backend: &Path, file: &Path, value: &Value) -> Result<Document> {
    native::publish_new(file, value, "独立 B1 ARM 本地收据")?;
    let saved = document::read(file, backend, "独立 B1 ARM 本地收据")?;
    if saved.value != *value {
        return Err("独立 B1 ARM 收据发布回读不同".into());
    }
    Ok(saved)
}

pub(super) fn finish<T>(result: Result<T>, checked: Result<()>) -> Result<T> {
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => Err(format!("{error}；独立 B1 ARM 收尾也失败：{check}").into()),
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor/arm_input.rs"]
mod tests;
