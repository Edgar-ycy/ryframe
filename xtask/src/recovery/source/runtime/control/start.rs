//! START 在统一持锁区间消费双角色预留；未知结果保留原意图和完整前后像。
use super::{
    configuration,
    frame::Frame,
    observation::{self, Observation, Prepared},
    trees,
};
use crate::recovery::source::evidence::running::start_failure::{self, Phase};
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::transport::Transport, json as document, lifecycle::state, resources::common,
            seed::generation::coordinator, target_verify::guard::Inputs,
        },
        full_stack::worker::{role::Role, start as supervised},
        source::evidence::running::history,
        source::evidence::running::roles,
    },
};
use serde_json::{Value, json};
use std::path::Path;

#[path = "start/publication.rs"]
mod publication;
#[cfg(windows)]
#[path = "start/retained.rs"]
mod retained;
#[cfg(windows)]
#[path = "start/retained_image.rs"]
mod retained_image;

pub(super) fn run<T: Transport + Sync>(
    frame: &mut Frame<'_>,
    request: &Path,
    transport: &T,
) -> Result<Value> {
    let plan = Plan::load(frame, request)?;
    #[cfg(windows)]
    frame.hold_sources(&plan.prepared.facts["request"])?;
    let preflight = plan.preflight;
    let config = plan.prepared.config.clone();
    let observation = Observation::create(
        frame,
        plan.prepared,
        configuration::Selection::Copy(&config),
        transport,
    )?;
    let output = observation.output()?;
    document::write_new(
        &output.join("request.json"),
        &observation.prepared.facts["request"],
    )?;
    observation.quiet()?;
    let execution = Path::new(document::text(
        &observation.prepared.facts["execution"],
        "START执行根",
    )?);
    let runtime = output.join("runtime");
    let environment = &observation.prepared.facts["request"]["source_environment"];
    let api = supervised::reserve(Role::Api, execution, &runtime, environment)?;
    let worker = supervised::reserve(Role::Worker, execution, &runtime, environment)?;
    let operations = json!({"api":api.id(),"worker":worker.id()});
    let guard = protect_intent(output, &runtime, &operations)?;
    let checkpoint = || {
        guard.check()?;
        observation.checkpoint()?;
        guard.check()
    };
    checkpoint()?;
    let (before, image) = observation.capture("before")?;
    preflight.verify_image(&image["image"])?;
    let lineage = publication::lineage(&observation, &before, &image)?;
    document::write_new(&output.join("dataset-lineage.json"), &lineage)?;
    let frame = observation.frame;
    let bindings =
        start_failure::Bindings::capture(frame.run, frame.state(), output, frame.number)?;
    let result = (|| {
        Phase::BeforeApi.check(checkpoint())?;
        Phase::ApiStart.check(api.start(90.0))?;
        Phase::AfterApi.check(checkpoint())?;
        Phase::WorkerStart.check(worker.start(90.0))?;
        Phase::AfterWorker.check(checkpoint())?;
        let (running, current) = Phase::RunningObservation.check(observation.capture("running"))?;
        if image["image"] != current["image"] {
            return Phase::RunningVerification.check(Err(
                "源启动前后完整数据库、对象或Redis像变化；保留现场，不发布、不重放".into(),
            ));
        }
        Phase::RunningEvidence.check(publication::evidence(&observation, &operations))?;
        Phase::AfterRunningEvidence.check(checkpoint())?;
        let receipt =
            Phase::StartReceipt.check(publication::receipt(&observation, &before, &running))?;
        Phase::AfterStartReceipt.check(checkpoint())?;
        Ok(receipt)
    })();
    match result {
        Ok(value) => Ok(value),
        Err((phase, error)) => Err(start_failure::finish(
            error,
            |error| bindings.publish(observation.frame.backend, output, phase, error),
            || cleanup_failed_start(&observation, &image["image"]),
        )),
    }
}

fn protect_intent(output: &Path, runtime: &Path, operations: &Value) -> Result<Inputs> {
    let request = output.join("request.json");
    let intent = output.join("intent.json");
    document::write_new(
        &intent,
        &json!({"format_version":1,"kind":"seed-source-runtime-intent",
        "request":common::binding(&request)?,"runtime_directory":runtime,"operations":operations}),
    )?;
    Inputs::open([request, intent])
}

fn cleanup_failed_start<T: Transport + Sync>(
    observation: &Observation<'_, '_, T>,
    before: &Value,
) -> Result<()> {
    let mut facts = observation.prepared.facts.clone();
    facts["runtime"] = observation.contract.clone();
    trees::stop(observation.frame, &facts)?;
    observation.checkpoint()?;
    let (_, after) = observation.capture("after")?;
    if after["image"] != *before {
        return Err("失败启动后完整像变化；禁止重放".into());
    }
    Ok(())
}

fn archived_image(archive: &Value, segment: &Value, current: &Value) -> Result<()> {
    if archive.is_null() {
        return Ok(());
    }
    if !segment["reboot"].is_null() {
        let mut expected = archive["image"].clone();
        expected["storage"] =
            json!({"rustfs":segment["storage"]["storage"],"redis":segment["cache"]["redis"]});
        crate::recovery::source::evidence::model::write_effects(
            &json!({"before":expected,"after":current}),
        )?;
        return Ok(());
    }
    // 复用原算法；只需提升其可见性，不复制比较或增加文件桥。
    crate::recovery::clone::native::seed::generation::archived_image(
        &archive["image"],
        current,
        segment,
    )
}

pub(super) struct Plan {
    pub prepared: Prepared,
    preflight: Preflight,
}

pub(super) struct Preflight {
    archive: Value,
    segment: Value,
    #[cfg(windows)]
    retained: Option<retained::Baseline>,
}

impl Preflight {
    #[cfg(windows)]
    pub(super) fn check_prelaunch(
        &self,
        backend: &Path,
        run: &Path,
        saved: &Value,
        request: &Path,
        bridges: &Value,
    ) -> Result<()> {
        let Some(retained) = self
            .retained
            .as_ref()
            .filter(|retained| matches!(retained.number, 100 | 101))
        else {
            return Ok(());
        };
        let descriptor = common::binding(request)?;
        let value = common::read_bound(backend, &descriptor, "正式 START 请求")?;
        let source = history::predecessor(backend, run, saved)?;
        let prepared = prepare(backend, run, retained.number, &descriptor, &value, &source)?;
        let execution = Path::new(document::text(&prepared.facts["execution"], "来源执行根")?);
        let mut scope = crate::recovery::clone::native::bridge::scope::Scope::load(
            backend,
            document::array(bridges, "源控制构建桥接")?,
            &[],
        )?;
        scope.hold_windows_sources(&[execution])?;
        scope.assert_unchanged()
    }

    fn verify_image(&self, current: &Value) -> Result<()> {
        #[cfg(windows)]
        if let Some(baseline) = &self.retained {
            return baseline.verify_image(current);
        }
        archived_image(&self.archive, &self.segment, current)
    }
}

pub(super) fn preflight(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    request: &Path,
) -> Result<Preflight> {
    let descriptor = common::binding(request)?;
    let value = common::read_bound(backend, &descriptor, "正式 START 请求")?;
    coordinator::current_request(&value)?;
    #[cfg(windows)]
    if let Some(baseline) = retained::load(backend, run, attempts, &value)? {
        return Ok(Preflight {
            archive: Value::Null,
            segment: Value::Null,
            retained: Some(baseline),
        });
    }
    let archive = history::prelaunch::closed(backend, run, attempts)?;
    partial_request(&archive, &descriptor)?;
    let planned = model(
        "preflight-plan",
        json!({"attempts":attempts,"archive":archive}),
    )?;
    let segment = if document::boolean(&planned["needs_segment"], "START 历史续作选择")? {
        history::segment::read(
            backend,
            run,
            attempts,
            &archive,
            &archive["receipt"]["source_registration"],
            &Value::Null,
        )?
    } else {
        Value::Null
    };
    model(
        "preflight-finish",
        json!({"attempts":attempts,"archive":archive,
        "segment":segment,"request":descriptor,"current_request":common::binding(request)?}),
    )?;
    common::bound_file(backend, &descriptor, "正式 START 请求")?;
    Ok(Preflight {
        archive,
        segment,
        #[cfg(windows)]
        retained: None,
    })
}

fn partial_request(archive: &Value, descriptor: &Value) -> Result<()> {
    let receipt = &archive["receipt"];
    if (receipt["status"] == "seed_source_partial_prelaunch_closed"
        || receipt["status"] == super::super::running::history::prelaunch::revalidated::STATUS
        || receipt["status"] == super::super::running::history::prelaunch::dual_closed::STATUS)
        && receipt["request"] != *descriptor
    {
        return Err("部分启动前封存后的实际 START 必须使用同一正式请求".into());
    }
    Ok(())
}

impl Plan {
    pub(super) fn load(frame: &Frame<'_>, request: &Path) -> Result<Self> {
        if frame.mode != "source-generation-start" || frame.source()["snapshot"]["clean"] != true {
            return Err("START 必须由当前干净来源的正式持锁阶段执行".into());
        }
        frame.checkpoint()?;
        let preflight = preflight(frame.backend, frame.run, &frame.prefix, request)?;
        let descriptor = common::binding(request)?;
        let value = common::read_bound(frame.backend, &descriptor, "正式 START 请求")?;
        let source = history::predecessor(frame.backend, frame.run, frame.state())?;
        let checked = model(
            "inputs",
            json!({"request":value,"source":source,
            "attempts":state::attempts(frame.state())?,"number":frame.number}),
        )?;
        if checked["prefix"] != json!(frame.prefix) {
            return Err("START 输入模型没有绑定完整持锁历史前缀".into());
        }
        let prepared = prepare(
            frame.backend,
            frame.run,
            frame.number,
            &descriptor,
            &value,
            &source,
        )?;
        let archive = &preflight.archive;
        let segment = &preflight.segment;
        if !archive.is_null() {
            let previous = common::read_bound(
                frame.backend,
                &archive["receipt"]["request"],
                "封存原 START 请求",
            )?;
            let selected = if segment.is_null() {
                Value::Null
            } else {
                json!({"phase":segment["phase"],"storage":segment["storage"],"cache":segment["cache"]})
            };
            if crate::recovery::clone::native::seed::generation::archived_request(
                &previous, &value, &selected,
            )? {
                crate::recovery::clone::native::seed::generation::builds::verify(
                    frame.backend,
                    &previous,
                    &value,
                )?;
            }
        }
        common::bound_file(frame.backend, &descriptor, "正式 START 请求")?;
        frame.checkpoint()?;
        Ok(Self {
            prepared,
            preflight,
        })
    }
}

fn prepare(
    backend: &Path,
    run: &Path,
    number: u64,
    descriptor: &Value,
    request: &Value,
    source: &Value,
) -> Result<Prepared> {
    let config = crate::recovery::source::evidence::generation_request::configuration::directory(
        backend, request,
    )?;
    observation::prepare(
        backend,
        run,
        number,
        descriptor,
        source,
        &run.join(format!("g{number:04}")),
        &config,
    )
}

fn model(action: &str, input: Value) -> Result<Value> {
    let value = coordinator::dispatch(&json!({"action":action,"input":input}))?;
    if let Some(reason) = value.get("rejected") {
        return Err(document::text(reason, "START 阶段拒绝原因")?
            .to_owned()
            .into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_prelaunch_start_requires_original_request_binding() {
        let request = json!({"path":"original.json","bytes":12,"sha256":"digest"});
        let mut other = request.clone();
        other["path"] = json!("identical-copy.json");
        let mut archive = json!({"receipt":{"request":request}});
        for status in [
            "seed_source_partial_prelaunch_closed",
            super::super::super::running::history::prelaunch::revalidated::STATUS,
            super::super::super::running::history::prelaunch::dual_closed::STATUS,
        ] {
            archive["receipt"]["status"] = json!(status);
            assert!(partial_request(&archive, &request).is_ok());
            assert!(partial_request(&archive, &other).is_err());
        }
        archive["receipt"]["status"] = json!("seed_source_prelaunch_closed");
        assert!(partial_request(&archive, &other).is_ok());
    }
}
