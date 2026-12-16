//! 原第五代批准与历史收据的只读保护。调用方持有原锁并核验控制器、运行状态和完整现场。
//! 加载并不领用批准。首次创建账本前仍须以原索引重建任务并执行 verify_approval。
use super::{Document, Fifth, Path, Result, Value, approval::Pins, binding, document, json, state};
use crate::recovery::{
    clone::native::target_verify::guard::Inputs, fixture_control::services::history,
};

#[cfg(any(windows, test))]
#[path = "live.rs"]
mod live;

pub(in crate::recovery) const PINS: Pins<'static> = Pins {
    approval_sha256: "842de2fe504071211e7e52bfc852ea0e5a1715f69f88297b91482696d1149dfd",
    review_sha256: "cf3a264dcbceefdc817b26fbbc672d8b5559b29b9c6ec3942873a3599ff6eb76",
    marker_close_sha256: "8f7813ca321bc36d720dff4764eb6cd204985796f876a33cc597ba561c2b9bba",
    current_generation_sha256: "fca45e0aa01e336251d1fdf0e355d7e42faabbd84c80d11483c9d5054a5dd1ec",
    report_sha256: "79b8369fef1642b7024368d327e876365570ec8103ffe9b9fb8e632d5eb2b772",
};

pub(in crate::recovery) struct Approved {
    registration: Document,
    state: Document,
    restart: Document,
    generation: Document,
    close: Document,
    #[cfg(windows)]
    service: live::Service,
    files: Vec<Inputs>,
}

impl Approved {
    pub(in crate::recovery) fn open(
        backend: &Path,
        approval: &Document,
        review: &Document,
        report: &Document,
    ) -> Result<Self> {
        let mut held = Held {
            backend,
            files: Vec::new(),
        };
        held.originals(approval, review, report)?;
        let value = &review.value;
        let current = &value["current"]["binding"];
        let close = held.read(&value["marker_close"], "两标记封口")?;
        let registration = held.read(&current["registration"], "原测量初始化登记")?;
        let state = held.read(&current["state"], "当前服务账本")?;
        let restart = held.read(&current["restart"], "第五步重启签收")?;
        let generation = held.read(&current["generation"], "第五代服务原件")?;
        let run = state.path.parent().ok_or("原服务目录缺失")?;
        if state.path != run.join("state.json")
            || run.file_name().is_none_or(|n| n != "service-run")
            || registration.value["storage_run"]["path"] != json!(run)
            || registration.value["request"] != current["request"]
            || value["current_state"] != binding(&state)
            || value["current_generation_sha256"] != PINS.current_generation_sha256
            || document::hash(&generation.value)? != PINS.current_generation_sha256
            || value["current"]["image"]["binding"] != *current
            || value["current"]["summary"]["redis_state"] != "registered_markers"
            || close.value["operation"]["current"]["image"]["binding"] != *current
            || current["report"] != binding(report)
            || current["target_plan"] != close.value["target_plan"]
        {
            return Err("批准的原测量范围、第五代代次或标记绑定变化".into());
        }
        held.interruption(report, current, &close.value, &value["reference_plan"])?;
        held.history(run, &state, current, &restart)?;
        held.markers(run, current, &close.value)?;
        let approved = Self {
            #[cfg(windows)]
            service: live::Service::open(&mut held, &value["reference_plan"], &generation.value)?,
            registration,
            state,
            restart,
            generation,
            close,
            files: held.files,
        };
        approved.finish()?;
        Ok(approved)
    }

    pub(in crate::recovery) fn fifth(&self) -> Fifth<'_> {
        Fifth {
            registration: &self.registration,
            state: &self.state,
            restart: &self.restart,
            generation: &self.generation,
            close: &self.close,
        }
    }

    pub(in crate::recovery) fn checkpoint(&self) -> Result<()> {
        for files in &self.files {
            #[cfg(windows)]
            files.check_identities()?;
            #[cfg(not(windows))]
            files.check()?;
        }
        Ok(())
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        let run = self.state.path.parent().ok_or("服务账本无父目录")?;
        self.checkpoint()?;
        self.fifth().history()?;
        if state::load(run, true)? != self.state.value {
            return Err("批准的第五代服务账本或结果发生变化".into());
        }
        let history = history::validate(run, &self.state.value, true, true)?;
        if history["active_generation"] != binding(&self.restart)
            || history["closed"] != false
            || history["initial_complete"] != true
            || history["unsettled"] != json!([])
            || ["external_recovery", "restart_predecessor"]
                .iter()
                .any(|&k| history.get(k) != Some(&Value::Null))
            || !history["rustfs_handoff"].is_null()
        {
            return Err("原服务历史退出、后继代次或活动状态不符合批准".into());
        }
        for files in &self.files {
            files.check()?;
        }
        Ok(())
    }
}

struct Held<'a> {
    backend: &'a Path,
    files: Vec<Inputs>,
}

impl Held<'_> {
    fn read(&mut self, descriptor: &Value, label: &str) -> Result<Document> {
        let (expected, file) = document::bound_file(self.backend, descriptor, label)?;
        let protected = Inputs::open([expected.path])?;
        file.assert_unchanged()?;
        self.files.push(protected);
        Ok(file)
    }

    fn originals(
        &mut self,
        approval: &Document,
        review: &Document,
        report: &Document,
    ) -> Result<()> {
        check_originals(approval, review, report, &PINS)?;
        for (file, label) in [
            (approval, "原精确批准"),
            (review, "第五代审阅"),
            (report, "中断观察"),
        ] {
            let saved = self.read(&binding(file), label)?;
            if saved.value != file.value || saved.raw != file.raw {
                return Err(format!("{label}与批准原件不同").into());
            }
        }
        Ok(())
    }

    fn interruption(
        &mut self,
        report: &Document,
        current: &Value,
        close: &Value,
        reference: &Value,
    ) -> Result<()> {
        let observation = &report.value["observation"];
        let input = self.read(&report.value["request"], "中断观察请求")?;
        let failed = self.read(&observation["failed"], "原中断结果")?;
        let target = self.read(&current["target_plan"], "原测量目标计划")?;
        let runtime = self.read(&close["runtime_registration"], "原运行登记")?;
        if report.value["controller"] != input.value["controller"]
            || report.value["original_pid_absent"] != true
            || report.value["authoritative_exit"] != false
            || report.value["structured_exit_receipt"] != false
            || binding(&failed) != input.value["failed"]
            || failed.value["status"] != "failed"
            || failed.value["target_plan"] != binding(&target)
            || input.value["target_plan"] != binding(&target)
            || failed.value["runtime_registration"] != binding(&runtime)
            || input.value["runtime_registration"] != binding(&runtime)
            || observation["bindings"]["runtime_registration"] != binding(&runtime)
            || runtime.value["kind"] != "restore-runtime-registration"
            || runtime.value["format_version"] != 2
            || runtime.value["target_plan"] != binding(&target)
            || runtime.value["remote_writes"] != 0
            || input.value["reference_plan"] != *reference
            || runtime.value["reference_plan"] != input.value["reference_plan"]
            || target.value["fresh_target"]["registration"] != current["registration"]
            || target.value["fresh_target"]["initialized"] != current["initialized"]
        {
            return Err("原 R2 中断、目标计划、控制器或历史运行登记不一致".into());
        }
        Ok(())
    }

    fn history(
        &mut self,
        run: &Path,
        ledger: &Document,
        current: &Value,
        restart: &Document,
    ) -> Result<()> {
        let rows = state::attempts(&ledger.value)?;
        let [storage, cache, buckets, recover, last] = rows else {
            return Err("独立副本必须恰好有五项原服务记录".into());
        };
        let manifest = self.read(&ledger.value["manifest"], "服务清单")?;
        history::validate_manifest(&manifest.value)?;
        let first = self.read(&storage["result"], "初代对象服务")?;
        let original = self.read(&cache["result"], "初代缓存")?;
        self.read(&buckets["result"], "初代五桶")?;
        let recovery = self.read(&recover["result"], "事故封口")?;
        let incident = self.read(&current["incident"], "原双服务终止证据")?;
        if manifest.path != run.join("manifest.json")
            || recovery.path != state::result_path(run, 4)
            || restart.path != state::result_path(run, 5)
            || last["result"] != binding(restart)
            || incident.path != run.join("lifecycle-0004/external-termination.json")
            || recovery.value["evidence"] != binding(&incident)
            || recovery.value["status"] != "external_termination_reconciled"
            || recovery.value["owner"] != recover["sources"]["state_before"]
            || incident.value["owner"] != recovery.value["owner"]
            || incident.value.get("normal_shutdown_proof") != Some(&Value::Null)
            || incident.value["observation"]["evidence"]["rustfs_tree"] != first.value["tree"]
        {
            return Err("第五代重启前驱未绑定原服务退出及事故证据".into());
        }
        for doc in [&original, &recovery, restart] {
            self.read(&doc.value["controller"], "夹具受管控制器")?;
        }
        let cause = &incident.value["observation"]["evidence"]["redis_incident"];
        let closed = &cause["windows_closed"];
        if closed["state"] != "stopped"
            || closed["process"] != original.value["runtime"]["process"]
            || closed["supervisor"] != original.value["runtime"]["supervisor"]
        {
            return Err("初代 Redis 终态与原进程及监督器不一致".into());
        }
        for (key, name) in [("failure", "failed.json"), ("exit", "exited.json")] {
            let file = self.read(&closed[key], "初代 Redis 退出双收据")?;
            if file.path != run.join("redis").join(name)
                || closed[key] != cause["bindings"][format!("redis_{name}")]
            {
                return Err("初代 Redis 退出双收据与签收目录不符".into());
            }
        }
        Ok(())
    }

    fn markers(&mut self, run: &Path, current: &Value, close: &Value) -> Result<()> {
        let observed = self.read(&close["observation"], "第五代补回前观察")?;
        let operation = &close["operation"];
        let intent = self.read(&operation["intent"], "唯一两标记意图")?;
        let result = self.read(&operation["result"], "唯一两标记签收")?;
        let directory = run.join("target-cache-markers");
        if intent.path != directory.join("intent.json")
            || result.path != directory.join("result.json")
            || observed.value["binding"] != *current
            || observed.value["summary"]["redis_state"] != "empty"
            || intent.value["binding"] != *current
            || intent.value["observation"] != binding(&observed)
            || result.value["intent"] != binding(&intent)
            || result.value["after"] != operation["current"]
            || result.value["after"]["image"]["redis"] != intent.value["expected"]
            || [close, operation, &result.value].iter().any(|doc| {
                doc["status"] != "confirmed"
                    || doc["remote_writes"] != 1
                    || doc["automatic_retry_permitted"] != false
                    || doc["successor_authorized"] != false
                    || doc["measurement_qualified"] != false
                    || doc["restore_qualified"] != false
            })
        {
            return Err("未绑定原空像、唯一标记意图和已签第五代后像".into());
        }
        Ok(())
    }
}

pub(in crate::recovery::inputs::measurement::resumed) fn check_originals(
    approval: &Document,
    review: &Document,
    report: &Document,
    pins: &Pins<'_>,
) -> Result<()> {
    if approval.sha256() != pins.approval_sha256
        || review.sha256() != pins.review_sha256
        || report.sha256() != pins.report_sha256
        || review.value["marker_close"]["sha256"] != pins.marker_close_sha256
        || review.value["current_generation_sha256"] != pins.current_generation_sha256
        || !report.path.is_absolute()
        || report
            .path
            .file_name()
            .is_none_or(|name| name != "r2-observe-result-r2.json")
        || approval.path != report.path.with_file_name("r2-approval-v2-r1.json")
        || review.path != report.path.with_file_name("r2-review-v2-r1.json")
        || review.value["format_version"] != 2
        || review.value["kind"] != "p16-r2-object-reconciliation-review"
        || review.value["observation"] != binding(report)
        || review.value["observation_request"] != report.value["request"]
        || approval.value
            != json!({"format_version":1,"kind":"interrupted-copy-object-approval",
            "operation":"put-if-absent","scope_id":review.value["scope"],
            "review":binding(review),"observation":binding(report)})
    {
        return Err("原独立批准、审阅、第五代或观察不属于本次唯一签收".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/inputs/measurement/resumed/fifth/approved.rs"]
mod tests;
