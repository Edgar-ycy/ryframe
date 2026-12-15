//! 仅在同一服务的独立接续导出下，借用本次登记持有的运行锁和存储锁。
use super::super::super::{independent::checkpoints::Checkpoints, with_source};
use super::{Path, RestoreChecks, Result, Snapshot, Storage, Value, combine, path};
use crate::recovery::{
    clone::native::export::candidate_direct::{IDENTIFICATION, RestoreHistory},
    fixture_control::successor::arm_target::projection::Projection,
    inputs::inventory::HeldArtifacts,
    source::evidence::comparison::HeldCandidate,
};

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
    stopped: &dyn Fn(RestoreChecks<'_>) -> Result<Value>,
    prepare: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T>,
) -> Result<T> {
    let full = || stopped(RestoreChecks::default());
    let request = &snapshot.target_request;
    let target = &request.document.value;
    let Some(candidate) = snapshot.candidate.as_ref() else {
        return prepare(&|| full().map(drop));
    };
    if !snapshot.build_bridges.is_empty()
        || !target["candidate_relationship"].is_object()
        || target["execution_backend"]
            .get("execution_source")
            .is_none()
        || !same_service(&storage.directory, candidate)?
    {
        return prepare(&|| full().map(drop));
    }
    let Some(history) = RestoreHistory::open(backend, work, storage, None, Some(candidate))? else {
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
                        .check(full, || {
                            history.checkpoint(|| source.with_restore_checkpoint(|| stopped(held)))
                        })
                        .map(drop)
                });
                combine(result, projection.check_end())
            })();
            combine(result, candidate.check_end())
        });
        combine(result, backup.check_end())
    })();
    combine(result, history.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
