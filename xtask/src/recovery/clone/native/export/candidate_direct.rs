//! 正式首次来源的唯一导出只在原 STOP 的控制窗口内读原资源。
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{
    capture, proof,
    transport::{SystemTransport, Transport},
};
use crate::{
    Result,
    recovery::{
        clone::native::{
            bridge::scope::Scope,
            json as document,
            lifecycle::{
                lock::{RunLock, owner_observation},
                state,
            },
            resources::common,
            source,
        },
        source::evidence::control::candidate_direct::{StoppedCandidate, with_stopped},
    },
};

#[path = "candidate_direct/authority.rs"]
mod authority;
#[path = "candidate_direct/guard.rs"]
mod guard;
#[path = "candidate_direct/publication.rs"]
mod publication;

pub(in crate::recovery) use publication::{
    Continuation, IDENTIFICATION, Published, check_seal, inspect_complete, inspect_failed,
    read_published, read_published_stopped, read_published_with_payloads, restart_rustfs, seal,
};
#[cfg(windows)]
pub(in crate::recovery) use publication::{
    RestoreHistory, RestoreWindow, close_arm_publication, open_arm_publication,
};

const ROOT: &str = "candidate-source-export";
const LAUNCH: &str = "candidate-source-export.intent.json";
const MODE: &str = "candidate-direct-source";
const STAGE: &str = "export";
const ATTEMPT: u64 = 1;

pub(in crate::recovery) fn run(backend: &Path, stop: &Value) -> Result<Value> {
    with_stopped(backend, stop, None, |held| {
        capture_stopped(backend, stop, held, &SystemTransport)
    })
}

pub(in crate::recovery) fn inspect_resume(
    backend: &Path,
    ledger: &Path,
    successor: &Path,
) -> Result<Value> {
    if ledger.file_name().is_none_or(|v| v != ROOT) || owner_observation(ledger)?.is_some() {
        return Err("只能核对已释放的原导出账本".into());
    }
    let saved = common::binding(&common::common_file(backend, successor, "受管后继")?)?;
    let proof = Continuation::open(backend, ledger, &saved)?;
    proof.recheck_prefix(backend)?;
    let start = std::time::Instant::now();
    proof.live(backend)?;
    Ok(
        json!({"kind":"candidate-export-resume-inspected","successor":saved,"live_ms":start.elapsed().as_millis(),"remote_writes":0}),
    )
}

pub(in crate::recovery) fn resume(
    backend: &Path,
    ledger: &Path,
    successor: &Path,
) -> Result<Value> {
    if !cfg!(windows)
        || ledger.file_name().is_none_or(|v| v != ROOT)
        || successor != state::result_path(&ledger.join("rustfs-successor"), ATTEMPT)
    {
        return Err("后继导出只接受原 Windows 主机和同账本首条后继结果".into());
    }
    let original = Paths::for_seed(ledger.parent().ok_or("原 seed 缺失")?);
    let saved = common::binding(&common::common_file(backend, successor, "受管后继")?)?;
    let stop = document::read(&original.launch)?["snapshot"]["stop"].clone();
    let next = original.next();
    if next.launch.try_exists()? || next.root.try_exists()? {
        return Err("已有接续意图或输出，禁止重放".into());
    }
    with_stopped(backend, &stop, Some(&saved), |held| {
        let proof = held.continuation.as_ref().ok_or("缺少后继验证")?;
        if held.runtime().admission.initialized.storage != original.seed {
            return Err("后继与原导出不属于同一 seed".into());
        }
        proof.recheck_prefix(backend)?;
        capture_stopped(backend, &stop, held, &SystemTransport)
    })
}

fn capture_stopped(
    backend: &Path,
    stop: &Value,
    held: &StoppedCandidate<'_>,
    transport: &impl Transport,
) -> Result<Value> {
    let lease = authority::Lease::read(backend, stop, held)?;
    let scope = Scope::load(backend, &[], &[])?;
    let paths = Paths::for_seed(&lease.seed);
    let mut sources = source::current(backend)?;
    let paths = if let Some(proof) = &held.continuation {
        sources["continuation"] = proof.binding().clone();
        paths.next()
    } else {
        paths
    };
    lease.boundary()?;
    let launch = launch(&paths, &lease, &sources)?;
    let lock = RunLock::claim(&paths.root)?;
    let outcome = execute(&paths, &lease, &launch, &sources, &lock, &scope, transport);
    let release = lock.release();
    match (outcome, release) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(close)) => {
            Err(format!("首次来源导出保留原件并禁止重采：{error}；导出账本收口：{close}").into())
        }
    }
}

fn execute(
    paths: &Paths,
    lease: &authority::Lease<'_, '_>,
    launch: &Value,
    sources: &Value,
    lock: &RunLock,
    scope: &Scope,
    transport: &impl Transport,
) -> Result<Value> {
    let (number, attempt) = state::begin(&paths.root, STAGE, MODE, sources)?;
    if number != ATTEMPT {
        return Err("同一原 seed 只允许一次正式来源导出".into());
    }
    let (_, owner) = owner_observation(&paths.root)?.ok_or("导出原控制锁缺失")?;
    state::bind_controller(&paths.root, ATTEMPT, &owner, &attempt)?;
    let timings = guard::Timings::default();
    let checkpoint = || {
        timings.checkpoint.measure(|| {
            lock.verify()?;
            common::bound_file(lease.backend, launch, "唯一候选导出启动意图")?;
            lease.checkpoint()
        })
    };
    let result = capture_record(
        paths,
        lease,
        launch,
        scope,
        transport,
        &timings,
        &checkpoint,
    )
    .and_then(|record| {
        checkpoint()?;
        state::finish(&paths.root, ATTEMPT, Some(&record), None)?;
        common::binding(&state::result_path(&paths.root, ATTEMPT))
    });
    let result = result.map_err(
        |error| match preserve_failure(paths, lock, error.as_ref()) {
            Ok(()) => error,
            Err(close) => format!("首次导出失败：{error}；原失败现场封存未确认：{close}").into(),
        },
    );
    timings.report(std::io::stderr().lock());
    result
}

fn capture_record(
    paths: &Paths,
    lease: &authority::Lease<'_, '_>,
    launch: &Value,
    scope: &Scope,
    transport: &impl Transport,
    timings: &guard::Timings,
    checkpoint: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let context = lease.write_context(paths)?;
    let guarded = guard::ReadOnly::from_context(&context, transport, timings, checkpoint)?;
    fs::create_dir(&context.output_dir)?;
    let generation = || {
        (guarded.checkpoint)()?;
        let facts = proof::generation_in(&context, scope)?;
        (guarded.checkpoint)()?;
        Ok(facts)
    };
    let export = if let Some(proof) = lease.continuation() {
        capture::capture_data_retained(
            &context,
            &guarded,
            &generation,
            guarded.checkpoint,
            &Paths::for_seed(&paths.seed).output(),
            proof.prefix(),
        )?
    } else {
        capture::capture_data(&context, &guarded, &generation, guarded.checkpoint)?
    };
    let sealed =
        publication::validated_capture(lease.backend, paths, Some(&export), &lease.snapshot)?;
    lease.boundary()?;
    scope.assert_unchanged()?;
    publication::result(paths, launch, &lease.snapshot, &sealed)
}

fn preserve_failure(
    paths: &Paths,
    lock: &RunLock,
    error: &(dyn std::error::Error + 'static),
) -> Result<()> {
    lock.verify()?;
    let classified = crate::recovery::clone::native::lifecycle::stage::failure_type(error);
    state::record_failure(&paths.root, ATTEMPT, STAGE, MODE, &classified)?;
    state::finish(&paths.root, ATTEMPT, None, Some(&classified))
}

fn launch(paths: &Paths, lease: &authority::Lease<'_, '_>, sources: &Value) -> Result<Value> {
    // 不存在检查只决定报错，唯一执行资格由同一原种子下的原子独占意图决定。
    match fs::symlink_metadata(&paths.root) {
        Ok(_) => return Err("原 seed 已存在首次来源导出目录；请只读核验原候选".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let controller = common::process_identity(std::process::id())?.ok_or("源导出控制器身份缺失")?;
    document::publish_new(
        &paths.launch,
        &json!({
            "format_version":1,"kind":"restore-candidate-direct-export-intent","attempt":ATTEMPT,
            "controller":controller,"snapshot":lease.snapshot,"execution_source":sources,"remote_writes":0
        }),
        "唯一候选导出启动意图",
    )?;
    let binding = common::binding(&paths.launch)?;
    fs::create_dir(&paths.root)?;
    freeze_state(paths, lease)?;
    document::publish_new(
        &paths.root.join("manifest.json"),
        &json!({
            "format_version":1,"kind":"restore-candidate-direct-export-ledger","intent":binding,
            "seed_manifest":lease.snapshot["seed_manifest"],"remote_writes":0
        }),
        "候选原生导出账本清单",
    )?;
    state::initialize(&paths.root)?;
    Ok(binding)
}

struct Paths {
    seed: PathBuf,
    root: PathBuf,
    launch: PathBuf,
}

impl Paths {
    fn for_seed(seed: &Path) -> Self {
        Self {
            seed: seed.to_owned(),
            root: seed.join(ROOT),
            launch: seed.join(LAUNCH),
        }
    }
    fn next(&self) -> Self {
        Self {
            seed: self.seed.clone(),
            root: self.root.join("resumed"),
            launch: self.root.join("resume.intent.json"),
        }
    }
    fn resumed(&self) -> bool {
        self.root == self.seed.join(ROOT).join("resumed")
    }
    fn output(&self) -> PathBuf {
        self.root.join("e0001")
    }
    fn request(&self) -> PathBuf {
        self.seed.join(ROOT).join("source-request.json")
    }
    fn producers(&self) -> PathBuf {
        self.seed.join(ROOT).join("producers.json")
    }
    fn seed_state(&self) -> PathBuf {
        self.root.join("seed-state.json")
    }
}

fn freeze_state(paths: &Paths, lease: &authority::Lease<'_, '_>) -> Result<()> {
    use std::io::Write;
    let expected = &lease.snapshot["storage_state"];
    let path = common::bound_file(lease.backend, expected, "候选原 seed 状态")?;
    if path != paths.seed.join("state.json") {
        return Err("候选原 seed 状态路径不同".into());
    }
    let bytes = fs::read(&path)?;
    let mut frozen = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(paths.seed_state())?;
    frozen.write_all(&bytes)?;
    frozen.sync_all()?;
    let actual = common::binding(&paths.seed_state())?;
    if actual["bytes"] != expected["bytes"] || actual["sha256"] != expected["sha256"] {
        return Err("候选原 seed 状态副本的字节不同".into());
    }
    Ok(())
}
