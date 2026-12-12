//! 首次验证按唯一阶段图执行；授权只交给已核验 ready 的本次受管生产者。
use super::super::{
    authorization_versions::{self, Captured, RedisMirrors},
    model, pre_producer_attempt,
    session::{Session, policy},
    warm_effects,
};
use super::warm;

#[path = "normal/candidate.rs"]
pub(super) mod candidate;
use crate::utc_timestamp::now_rfc3339;
use crate::{
    Result,
    recovery::clone::native::{export::transport::Transport, json as document},
};
use serde_json::{Value, json};

struct Progress {
    warm: bool,
    started: String,
    old_rows: Vec<u8>,
    upper_id: u64,
    node: Value,
    before: Value,
    before_image: Value,
    after: Value,
    after_image: Value,
    cleanup: Value,
    effects: Value,
    receipt: Value,
    authorization: Option<Captured>,
    mirrors: RedisMirrors,
}

pub(super) fn run<T: Transport + Sync>(session: &Session<'_, T>) -> Result<Value> {
    let mut state = Progress {
        warm: warm::mode(&session.facts)?,
        started: now_rfc3339(),
        old_rows: Vec::new(),
        upper_id: 0,
        node: Value::Null,
        before: Value::Null,
        before_image: Value::Null,
        after: Value::Null,
        after_image: Value::Null,
        cleanup: Value::Null,
        effects: Value::Null,
        receipt: Value::Null,
        authorization: None,
        mirrors: RedisMirrors::new(),
    };
    let stages = policy("flow", json!({"mode":"verify"}))?;
    for stage in document::array(&stages, "来源正式阶段图")? {
        step(session, &mut state, document::text(stage, "来源阶段")?)?;
    }
    Ok(json!({"output":session.output,"status":state.receipt["status"],"restore_success":false}))
}

fn step<T: Transport + Sync>(
    session: &Session<'_, T>,
    s: &mut Progress,
    stage: &str,
) -> Result<()> {
    let checkpoint = || session.checkpoint();
    let audit = session.directory.join("audit");
    let resources = session.resources(&audit, &checkpoint)?;
    match stage {
        "prepare" => {
            std::fs::create_dir(&session.directory)?;
            std::fs::create_dir(&audit)?;
            if let Some(intent) = session.attempt_intent() {
                document::write_new(
                    &session.directory.join(pre_producer_attempt::INTENT),
                    intent,
                )?;
            }
        }
        "login-before" => {
            (s.old_rows, s.upper_id) = resources.login_before(None)?;
        }
        "capture-before" => capture_before(session, s, &resources)?,
        "producer" => {
            let result = session.producer()?.run(&mut || session.checkpoint())?;
            s.node = model::result_with_sessions(
                &json!({"value":result["stdout"],"lineage":session.facts["lineage"],
                "start":session.start,"lineage_descriptor":session.facts["receipt"]["dataset_lineage"]}),
                s.warm,
            )?;
        }
        "login-after" => {
            resources.login_after(
                &s.old_rows,
                s.upper_id,
                &session.facts["lineage"],
                &s.node["subjects"],
                &s.started,
            )?;
        }
        "cache-cleanup" => observe_cache(session, s, &resources)?,
        "capture-after" => {
            (s.after, s.after_image) = session.capture("after")?;
        }
        "effects" => s.effects = effects(session, s)?,
        "receipt" => {
            s.receipt = policy(
                "runtime-receipt",
                json!({"backend":session.backend,"directory":session.directory,
            "lineage":session.facts["receipt"]["dataset_lineage"],"start":session.start,"started_at":s.started,
            "before":s.before,"after":s.after,"effects":s.effects,"cleanup":s.cleanup,"recovery":null}),
            )?;
        }
        "publish" => {
            document::write_new(&session.output, &s.receipt)?;
        }
        "verify-published" => {
            let descriptor =
                crate::recovery::clone::native::resources::common::binding(&session.output)?;
            let actual = super::saved::verify(session.backend, &descriptor, true)?;
            policy(
                "published",
                json!({"expected":s.receipt,"actual":actual["receipt"]}),
            )?;
        }
        "checkpoint" => session.checkpoint()?,
        _ => return Err("来源执行阶段不属于唯一正式计划".into()),
    }
    Ok(())
}

fn capture_before<T: Transport + Sync>(
    session: &Session<'_, T>,
    s: &mut Progress,
    resources: &super::super::resources::Resources<'_, T>,
) -> Result<()> {
    (s.before, s.before_image) = session.capture("before")?;
    policy(
        "image-binding",
        json!({"before":s.before_image["image"],"expected":session.facts["running"]["image"]}),
    )?;
    if super::super::reboot_interruption::is_continuation_runtime(&session.facts) {
        warm_effects::marker_only(&s.before_image["image"]["redis"])?;
    }
    s.authorization = authorization_versions::capture(resources, &session.facts, &s.before)?;
    Ok(())
}

fn observe_cache<T: Transport>(
    session: &Session<'_, T>,
    s: &mut Progress,
    resources: &super::super::resources::Resources<'_, T>,
) -> Result<()> {
    let redis = &session.facts["running"]["image"]["storage"]["redis"];
    if s.warm {
        if let Some(authorization) = &s.authorization {
            let namespace = warm::namespace(&session.facts)?;
            s.mirrors = authorization.mirrors(&namespace, &s.node["subjects"])?;
        }
        let mut observed = resources.warm_expiry(
            redis,
            &s.before_image["image"]["redis"],
            &session.facts["lineage"]["tenants"],
            &s.node,
            &s.mirrors,
        )?;
        warm::bind_observation(&mut observed, &session.start, &s.before, &s.node)?;
        if let Some(authorization) = &s.authorization {
            observed["authorization_versions"] = authorization.binding.clone();
        }
        warm::validate_observation(
            &observed,
            &session.start,
            &s.before,
            &s.before_image["image"],
            &session.facts,
            &s.node,
            &s.mirrors,
        )?;
        document::write_new(&session.directory.join("cache-cleanup.json"), &observed)?;
        s.cleanup = observed;
        return Ok(());
    }
    let (observation, comparisons) = resources.cache_observation(redis, &s.node["subjects"])?;
    s.cleanup = resources.cleanup(redis, &observation, &comparisons)?;
    Ok(())
}

fn effects<T: Transport>(session: &Session<'_, T>, s: &Progress) -> Result<Value> {
    let before = &s.before_image["image"];
    let after = &s.after_image["image"];
    if s.warm {
        let producer = policy(
            "producer-bindings",
            json!({"backend":session.backend,"directory":session.directory}),
        )?;
        return warm::effects(
            session.backend,
            before,
            after,
            &s.node,
            &producer,
            &s.cleanup,
            &s.mirrors,
        );
    }
    let effects = model::write_effects(&json!({"before":before,"after":after}))?;
    policy(
        "cache-effects",
        json!({"cleanup":s.cleanup,"effects":effects,"recovered":false}),
    )?;
    Ok(effects)
}
