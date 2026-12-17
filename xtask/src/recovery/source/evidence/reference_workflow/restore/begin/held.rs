//! 直建功能目标共用原服务。独立测量按源、目标顺序取锁，按相反顺序收口。
use super::super::super::{independent::checkpoints::Checkpoints, with_source};
use super::{Path, RestoreChecks, Result, Snapshot, Storage, Value, combine, path};
use crate::recovery::{
    clone::native::{
        cache::handoff::locks::registered_target,
        export::candidate_direct::{IDENTIFICATION, RestoreHistory},
        resources::common,
        target_verify::{guard::Inputs, input::request_review::Kind},
    },
    fixture_control::successor::arm_target::projection::{Projection, claim_kind},
    inputs::inventory::HeldArtifacts,
    source::evidence::comparison::HeldCandidate,
};

pub(super) struct Selection {
    target: std::path::PathBuf,
    source: Option<Storage>,
}

fn check_mode(kind: Kind, target: &Value, shared: bool) -> Result<()> {
    let matches = match kind {
        Kind::CandidateRecovery => shared && target["candidate_relationship"].is_object(),
        Kind::B1RuntimeMeasurement => !shared && target.get("candidate_relationship").is_none(),
        Kind::Comparison => false,
    };
    if target["side"] != "candidate" || !matches {
        return Err("独立开始登记的审阅类型、目标关系与来源服务不符".into());
    }
    Ok(())
}

pub(super) fn claim_source(
    backend: &Path,
    work: &Path,
    snapshot: &Snapshot,
) -> Result<Option<Selection>> {
    let Some(candidate) = snapshot.candidate.as_ref() else {
        return Ok(None);
    };
    let request = &snapshot.target_request.document;
    let target = &request.value;
    let export = &candidate["source_export"];
    if export["kind"] != IDENTIFICATION
        || !snapshot.build_bridges.is_empty()
        || target["execution_backend"]
            .get("execution_source")
            .is_none()
    {
        return Ok(None);
    }
    // Snapshot::from_plan 已按 ARM 模式核验请求和审阅。取锁前重读绑定，不以缺字段推断测量。
    let inputs = snapshot.inputs();
    if export != &inputs.reference.value["source_export"]
        || export != &inputs.backup_receipt.value["result"]["source_export"]
    {
        return Err("独立开始登记必须沿用原 ARM 与备份的同一正式导出".into());
    }
    request.assert_unchanged()?;
    let directory = registered_target(
        backend,
        &snapshot.binding.registration,
        &snapshot.binding.generation,
    )?;
    let shared = same_service(&directory, candidate)?;
    let kind = claim_kind(backend, &snapshot.target_request, &directory, export)?;
    check_mode(kind, target, shared)?;
    let source = if shared {
        None
    } else {
        // 只有原服务、目标、工作目录物理分离且正式接续与 STOP 同代才会取得源锁。
        let Some(source) =
            RestoreHistory::claim_independent_source(backend, work, &directory, Some(candidate))?
        else {
            // 未接续的导出没有可持有的历史，沿用完整检查。
            let result = common::read_bound(backend, &export["result"], "原独立测量导出")?;
            if result.get("continuation").is_some() {
                return Err("接续测量必须单独取得原服务锁".into());
            }
            return Ok(None);
        };
        Some(source)
    };
    Ok(Some(Selection {
        target: directory,
        source,
    }))
}

pub(super) fn finish_source<T>(selection: Option<Selection>, result: Result<T>) -> Result<T> {
    match selection.and_then(|held| held.source) {
        Some(source) => source.finish(result),
        None => result,
    }
}

fn guarded<T>(locks: &dyn Fn() -> Result<()>, action: impl FnOnce() -> Result<T>) -> Result<T> {
    locks()?;
    combine(action(), locks())
}

// Windows 锁目录创建时间可能相同。持有真实目录和 owner 文件直到历史终检完成。
fn hold_lock(storage: &Storage) -> Result<[Inputs; 2]> {
    storage.check()?;
    let path = storage.directory.join("run.lock");
    let held = [
        Inputs::directory(&path)?,
        Inputs::hold_file(&path.join("owner.json"))?,
    ];
    storage.check()?;
    Ok(held)
}

// 路径只决定是否尝试持有。唯一接续结果、停止凭据和服务身份仍由 RestoreHistory 核实。
fn same_service(seed: &Path, candidate: &Value) -> Result<bool> {
    let source = &candidate["source_export"];
    Ok(source["kind"] == IDENTIFICATION && path(&source["result"]["path"])?.starts_with(seed))
}

pub(super) fn with_checks<T>(
    backend: &Path,
    work: &Path,
    snapshot: &Snapshot,
    storage: &Storage,
    selection: Option<&Selection>,
    stopped: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
    prepare: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T>,
) -> Result<T> {
    let full = || stopped(RestoreChecks::default());
    let request = &snapshot.target_request;
    let target = &request.document.value;
    let Some(selection) = selection else {
        return prepare(&|| full().map(drop));
    };
    let source_storage = selection.source.as_ref();
    let locks = source_storage
        .into_iter()
        .chain([storage])
        .map(hold_lock)
        .collect::<Result<Vec<_>>>()?;
    let check_locks = || {
        for input in locks.iter().flatten() {
            input.check_identities()?;
        }
        combine(
            storage.check(),
            source_storage.map_or(Ok(()), Storage::check),
        )
    };
    if storage.directory != selection.target {
        return Err("开始登记取得的目标锁与原 ARM 服务不一致".into());
    }
    check_locks()?;
    let candidate = snapshot.candidate.as_ref().ok_or("开始登记缺少候选来源")?;
    let Some(history) =
        RestoreHistory::open(backend, work, storage, source_storage, Some(candidate))?
    else {
        if source_storage.is_some() {
            return Err("已取原服务锁的独立测量缺少同代接续证明".into());
        }
        return prepare(&|| full().map(drop));
    };
    let result = (|| {
        let inputs = snapshot.inputs();
        let backup = HeldArtifacts::open(inputs.root, &inputs.manifest.value)?;
        let result = with_source(backend, request, |source| {
            let source = source.ok_or("独立开始登记缺少已持有的目标来源")?;
            let candidate = HeldCandidate::open(candidate)?;
            let result = (|| {
                let projection = Projection::open(backend, request, &snapshot.build_bridges)?
                    .hold_prepare(&snapshot.binding.initialized, target, storage)?;
                let held = RestoreChecks {
                    backup: Some(&backup),
                    // 运行锁外层已持有导出原件，沿用原有的停机核对入口。
                    export: None,
                    source: Some(source),
                    candidate: Some(&candidate),
                    projection: Some(&projection),
                };
                let checks = Checkpoints::new("independent-begin");
                let result = prepare(&|| {
                    checks
                        .check(
                            || guarded(&check_locks, full),
                            || {
                                guarded(&check_locks, || {
                                    history.checkpoint(|| {
                                        source.with_restore_checkpoint(|| {
                                            if target["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
                                                && snapshot.build_bridges.is_empty()
                                            {
                                                use crate::recovery::fixture_control::environment::SuccessorConfiguration;
                                                return SuccessorConfiguration::with_restore_maintenance(
                                                    backend, request, &projection, storage, || stopped(held),
                                                );
                                            }
                                            stopped(held)
                                        })
                                    })
                                })
                            },
                        )
                        .map(drop)
                });
                combine(result, projection.check_end())
            })();
            combine(result, candidate.check_end())
        });
        combine(result, backup.check_end())
    })();
    combine(combine(result, history.finish()), check_locks())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn begin_requires_explicit_review_and_matching_service_topology() -> Result<()> {
        let functional = json!({"side":"candidate","candidate_relationship":{"path":"relation"}});
        let measurement = json!({"side":"candidate"});
        check_mode(Kind::CandidateRecovery, &functional, true)?;
        check_mode(Kind::B1RuntimeMeasurement, &measurement, false)?;
        for shared in [true, false] {
            assert!(check_mode(Kind::Comparison, &measurement, shared).is_err());
            assert!(check_mode(Kind::CandidateRecovery, &measurement, shared).is_err());
            assert!(check_mode(Kind::B1RuntimeMeasurement, &functional, shared).is_err());
        }
        assert!(check_mode(Kind::CandidateRecovery, &functional, false).is_err());
        assert!(check_mode(Kind::B1RuntimeMeasurement, &measurement, true).is_err());
        for invalid in [
            json!({"side":"candidate","candidate_relationship":null}),
            json!({"side":"base"}),
        ] {
            assert!(check_mode(Kind::B1RuntimeMeasurement, &invalid, false).is_err());
        }
        Ok(())
    }

    #[test]
    fn begin_checks_both_lock_boundaries_and_releases_source_on_target_failure() -> Result<()> {
        use crate::recovery::clone::native::lifecycle::lock::ProcessGuard;
        use std::fs;

        let backend = crate::workspace::root_dir();
        let local = backend.join(".local-tests");
        fs::create_dir_all(&local)?;
        let root = tempfile::tempdir_in(local)?;
        let source = root.path().join("source/service-run");
        let target = root.path().join("target/service-run");
        let work = root.path().join("work");
        for directory in [&source, &target, &work] {
            fs::create_dir_all(directory)?;
        }
        let manifest = source.join("manifest.json");
        let state = source.join("state.json");
        fs::write(&manifest, br#"{"kind":"reference-fixture-service-run"}"#)?;
        fs::write(&state, br#"{"generation":1}"#)?;
        drop(ProcessGuard::acquire(&source)?);
        let acquire = || {
            Storage::acquire_independent_source(
                &backend,
                &work,
                &target,
                &source,
                &common::binding(&manifest)?,
                &common::binding(&state)?,
            )
        };
        let selection = || -> Result<_> {
            Ok(Some(Selection {
                target: target.clone(),
                source: Some(acquire()?),
            }))
        };
        let held = selection()?;
        let error = finish_source::<()>(held, Err("目标锁冲突".into())).unwrap_err();
        assert!(error.to_string().contains("目标锁冲突"));
        assert!(!source.join("run.lock").try_exists()?);

        let held = selection()?;
        let lock = held.as_ref().unwrap().source.as_ref().unwrap();
        let handles = hold_lock(lock)?;
        let check = || lock.check();
        let result = guarded(&check, || {
            assert!(fs::rename(source.join("run.lock"), source.join("original.lock")).is_err());
            assert!(fs::write(source.join("run.lock/owner.json"), b"{}").is_err());
            fs::write(&state, br#"{"generation":2}"#)?;
            Ok(())
        });
        assert!(result.is_err());
        assert!(guarded::<()>(&check, || panic!("失效后不得再执行")).is_err());
        drop(handles);
        assert!(finish_source(held, result).is_err());
        assert!(!source.join("run.lock").try_exists()?);
        Ok(())
    }

    #[test]
    fn begin_filters_external_exports_and_rejects_parent_traversal() -> Result<()> {
        let root = Path::new(r"D:\isolated");
        let seed = root.join("seed");
        let candidate = |result| {
            json!({
                "source_export":{"kind":IDENTIFICATION,"result":{"path":result}}
            })
        };
        assert!(same_service(&seed, &candidate(seed.join("result.json")))?);
        for other in ["seed-other", "external"] {
            assert!(!same_service(
                &seed,
                &candidate(root.join(other).join("result.json"))
            )?);
        }
        assert!(same_service(&seed, &candidate(seed.join("..").join("result.json"))).is_err());
        assert!(!same_service(
            &seed,
            &json!({"source_export":{"kind":"other"}})
        )?);
        Ok(())
    }
}
