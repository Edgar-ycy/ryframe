//! 候选业务验证沿用同一个受管会话和完整前像。
use std::path::Path;

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::clone::native::{export::transport::Transport, json as document, resources::common},
};

use super::super::super::{
    authorization_versions, candidate_direct, candidate_lineage, model,
    ready::policy::receipts::{CANDIDATE_RUNTIME_KIND, candidate_pending},
    session::{CandidateBefore, CandidatePending, CandidateSession, Session, policy},
    warm_effects::MirrorPolicy,
};
use super::super::{Facts, producer_origin, refresh_lease, saved, warm};

pub(in crate::recovery::source::evidence) fn run<T: Transport + Sync>(
    backend: &Path,
    request: &Value,
    output: &Path,
    transport: &T,
) -> Result<Value> {
    let admission = candidate_direct::from_request(backend, request)?;
    let generation = output
        .parent()
        .and_then(Path::parent)
        .ok_or("候选验证输出缺少原代次目录")?;
    if output != generation.join("verification/source-runtime.json") {
        return Err("候选验证只能使用本次 verification/source-runtime.json".into());
    }
    Session::with_candidate(admission, generation, transport, |session, before| {
        verify(session, &before)
    })
}

fn verify<T: Transport + Sync>(
    session: &CandidateSession<'_, T>,
    before: &CandidateBefore,
) -> Result<CandidatePending> {
    let backend = &session.admission.backend;
    let directory = &session.directory;
    let file = directory
        .parent()
        .ok_or("候选验证缺少代次目录")?
        .join("dataset-lineage.json");
    let lineage = candidate_lineage::derive(
        &session.admission,
        &before.authority,
        &before.descriptor,
        &before.image,
    )?;
    document::write_new(&file, &lineage)?;
    let facts = Facts::from_parts(
        &session.admission,
        &before.authority,
        &common::binding(&file)?,
        lineage,
    );
    let (node, observation, mirrors) = verify_business(session, before, &facts)?;
    let (after, image) = session.capture_after(&facts.authority)?;
    let producer = policy(
        "producer-bindings",
        json!({"backend":backend,"directory":directory}),
    )?;
    let effects = warm::effects_with_policy(
        backend,
        &before.image["image"],
        &image["image"],
        &node,
        &producer,
        &observation,
        MirrorPolicy::Candidate {
            mirrors: &mirrors,
            lease_seconds: refresh_lease(
                &session.admission.runtime.execution,
                &session.configuration,
            )?,
        },
    )?;
    let mut receipt = policy(
        "runtime-receipt",
        json!({
            "backend":backend,"directory":directory,"lineage":facts.descriptor,"start":facts.authority,
            "started_at":before.started_at,"before":before.descriptor,"after":after,
            "effects":effects,"cleanup":observation,"recovery":null
        }),
    )?;
    receipt["kind"] = json!(CANDIDATE_RUNTIME_KIND);
    session.boundary()?;
    let pending = candidate_pending(directory)?;
    document::write_new(&pending, &receipt)?;
    let descriptor = common::binding(&pending)?;
    saved::candidate::verify_pending(session, &facts, before, &descriptor)?;
    session.checkpoint()?;
    Ok(CandidatePending {
        descriptor,
        value: receipt,
    })
}

fn verify_business<T: Transport + Sync>(
    session: &CandidateSession<'_, T>,
    before: &CandidateBefore,
    facts: &Facts,
) -> Result<(Value, Value, authorization_versions::RedisMirrors)> {
    let directory = &session.directory;
    let audit = directory.join("audit");
    let mut checkpoint = || session.checkpoint();
    let guard = || session.checkpoint();
    let resources = session.resources(&audit, &guard);
    let authorization =
        authorization_versions::capture_candidate(&resources, &facts.model, &before.descriptor)?;
    let (tool, sha) = producer_origin(session)?;
    session.boundary()?;
    let result = facts.producer(session, &tool, &sha).run(&mut checkpoint)?;
    let node = model::result_with_sessions(
        &json!({"value":result["stdout"],"lineage":facts.lineage,
        "start":facts.authority,"lineage_descriptor":facts.descriptor}),
        true,
    )?;
    resources.login_after(
        &before.login_before,
        before.login_upper,
        &facts.lineage,
        &node["subjects"],
        &before.started_at,
    )?;
    let baseline = &before.image["image"]["redis"];
    let namespace = warm::namespace(&facts.model)?;
    let mirrors = authorization.candidate_mirrors(&namespace, &node["subjects"], baseline)?;
    let mut observation = resources.warm_expiry(
        &before.image["image"]["storage"]["redis"],
        baseline,
        &facts.lineage["tenants"],
        &node,
        &mirrors,
    )?;
    warm::bind_observation(
        &mut observation,
        &facts.authority,
        &before.descriptor,
        &node,
    )?;
    observation["authorization_versions"] = authorization.binding;
    warm::validate_candidate(
        &observation,
        &facts.authority,
        &before.descriptor,
        &before.image["image"],
        &facts.model,
        &node,
        &mirrors,
    )?;
    document::write_new(&directory.join("cache-cleanup.json"), &observation)?;
    Ok((node, observation, mirrors))
}
