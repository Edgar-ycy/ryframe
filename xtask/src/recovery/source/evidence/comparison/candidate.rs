//! 单独采集和复核交付候选，沿用完整构建、源码与来源导出证明。
use std::path::Path;

use serde_json::{Value, json};

use super::{
    CandidateArmPaths, arms, common, document, path, published, repository, shape, validate_output,
};
use crate::{
    Result,
    recovery::{
        clone::native::export::frozen::HeldPayloads, inputs::comparison::candidate,
        runtime::dataset_authority::reads::Window,
    },
};

fn capture_candidate(
    backend: &Path,
    source_export_result: &Path,
    paths: &CandidateArmPaths<'_>,
) -> Result<Value> {
    let result = common::binding(source_export_result)?;
    capture(backend, &result, paths, None)
}

pub(in crate::recovery) fn publish_candidate(
    backend: &Path,
    source_export_result: &Path,
    paths: &CandidateArmPaths<'_>,
    output: &Path,
) -> Result<Value> {
    validate_output(backend, output)?;
    let window = Window::direct()?;
    let value = window.finish(capture_candidate(backend, source_export_result, paths))?;
    validate_output(backend, output)?;
    document::write_new(output, &value)?;
    Ok(json!({"output":output,"status":"candidate_sources_captured","restore_success":false}))
}

pub(in crate::recovery) fn verify_candidate(
    backend: &Path,
    value: &Value,
    checks: crate::recovery::inputs::RestoreChecks<'_>,
) -> Result<Value> {
    let selected = candidate::arm(value)?;
    let export = &value["source_export"];
    shape::candidate_export(export)?;
    shape::arm("b1", selected, export)?;
    #[cfg(windows)]
    if let Some(protected) = checks.candidate {
        let backend = repository(backend)?;
        for _ in 0..2 {
            if candidate_identity(&backend, &export["result"], checks.export)? != *export {
                return Err("保护期间独立候选的正式导出变化".into());
            }
            protected.checkpoint(value)?;
        }
        return Ok(value.clone());
    }
    let paths = CandidateArmPaths {
        backend: &path(&selected["roots"]["source_backend"])?,
        frontend: &path(&selected["roots"]["frontend"])?,
        backend_build: &path(&selected["builds"]["backend"]["path"])?,
        backend_environment: &path(&selected["backend_environment"]["path"])?,
        frontend_build: &path(&selected["builds"]["frontend"]["path"])?,
    };
    let observed = capture(backend, &export["result"], &paths, checks.export)?;
    if observed != *value {
        return Err("独立候选的源码、构建或共享导出与已登记来源不同".into());
    }
    Ok(observed)
}

fn capture(
    backend: &Path,
    result: &Value,
    paths: &CandidateArmPaths<'_>,
    held: Option<&HeldPayloads>,
) -> Result<Value> {
    let backend = repository(backend)?;
    let export = candidate_identity(&backend, result, held)?;
    let selected = arms::capture_candidate(paths, &export)?;
    if candidate_identity(&backend, result, held)? != export
        || arms::capture_candidate(paths, &export)? != selected
    {
        return Err("独立候选采集期间源码、构建或共享导出变化".into());
    }
    Ok(json!({
        "format_version":1,"kind":candidate::KIND,"source_export":export,"candidate":selected
    }))
}

fn candidate_identity(
    backend: &Path,
    descriptor: &Value,
    held: Option<&HeldPayloads>,
) -> Result<Value> {
    use crate::recovery::clone::native::export::candidate_direct;
    let selected = common::read_bound(backend, descriptor, "候选原正式导出")?;
    if selected["kind"] == candidate_direct::IDENTIFICATION {
        return Ok(
            candidate_direct::read_published_with_payloads(backend, descriptor, held)?.identity,
        );
    }
    published::identity(backend, descriptor)
}
