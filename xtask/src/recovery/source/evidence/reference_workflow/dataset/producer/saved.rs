use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{CandidateInputs, LAUNCH, TERMINAL};
use crate::{
    Result,
    recovery::{
        clone::native::resources::common,
        inputs::document::{self, Document},
    },
    utc_timestamp::rfc3339_order_key,
};

pub(in crate::recovery) struct DatasetProof {
    pub plan: Document,
    pub dataset: Document,
    pub terminal: Document,
    inputs: CandidateInputs,
    launch: Document,
    preflight: Document,
    stage: Document,
    tools: Document,
    bound: super::super::binding::Bound,
}

impl DatasetProof {
    pub(in crate::recovery) fn read(execution: &Path, descriptor: &Value) -> Result<Self> {
        let (_, terminal) = document::bound_file(execution, descriptor, "候选数据生产者终态")?;
        let work = terminal.path.parent().ok_or("生产者终态缺少工作目录")?;
        if terminal.path != work.join(TERMINAL) {
            return Err("候选数据生产者必须读取固定终态文件".into());
        }
        require_finished(work)?;
        let launch = fixed(execution, &terminal.value["launch"], &work.join(LAUNCH))?;
        let dataset = fixed(
            execution,
            &terminal.value["dataset"],
            &work.join("dataset/result.json"),
        )?;
        let stage = fixed(
            execution,
            &terminal.value["stage_receipt"],
            &work.join("dataset.json"),
        )?;
        let preflight = fixed(
            execution,
            &launch.value["preflight"],
            &work.join("dataset-preflight.json"),
        )?;
        let (_, plan) = document::bound_file(execution, &launch.value["plan"], "候选数据原计划")?;
        let inputs =
            CandidateInputs::load(execution, &plan.value)?.ok_or("原计划不是正式候选数据准备")?;
        let bound = super::super::binding::Bound::capture(
            execution,
            &json!({"plan":plan.path}),
            &plan.value,
        )?;
        let tools = document::read(
            &work.join("dataset-tools.json"),
            execution,
            "候选数据原工具收据",
        )?;
        if tools.value != bound.tools_receipt || stage.value["result"]["source"] != bound.source {
            return Err("候选数据阶段与原工具来源不符".into());
        }
        validate(
            &inputs,
            &terminal.value,
            &launch.value,
            &plan,
            &preflight,
            &stage.value,
            &dataset.value,
        )?;
        let result = Self {
            plan,
            dataset,
            terminal,
            inputs,
            launch,
            preflight,
            stage,
            tools,
            bound,
        };
        result.check()?;
        Ok(result)
    }

    pub(in crate::recovery) fn started_after(&self, completed: &Value) -> Result<()> {
        let completed = rfc3339_order_key(document::text(completed, "原 seed 初始化结束时间")?)?;
        let started = rfc3339_order_key(document::text(
            &self.stage.value["started_at"],
            "原数据阶段开始时间",
        )?)?;
        if started < completed {
            return Err("数据生产早于原 seed 完成初始化".into());
        }
        Ok(())
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.inputs.check()?;
        require_finished(&self.inputs.root)?;
        for input in [
            &self.plan,
            &self.dataset,
            &self.terminal,
            &self.launch,
            &self.preflight,
            &self.stage,
            &self.tools,
        ] {
            input.assert_unchanged()?;
        }
        self.bound.check()?;
        check_tool(&self.launch.value["authorization"]["tool"])
    }
}

fn fixed(backend: &Path, binding: &Value, expected: &Path) -> Result<Document> {
    let (binding, document) = document::bound_file(backend, binding, "候选数据固定文件")?;
    if binding.path != expected {
        return Err("候选数据证据路径与固定位置不符".into());
    }
    Ok(document)
}

fn require_finished(work: &Path) -> Result<()> {
    super::super::require_absent(&work.join(".reference-lock"))
}

fn validate(
    inputs: &CandidateInputs,
    terminal: &Value,
    launch: &Value,
    plan: &Document,
    preflight: &Document,
    stage: &Value,
    dataset: &Value,
) -> Result<()> {
    document::exact(
        terminal,
        &[
            "format_version",
            "kind",
            "status",
            "scope_id",
            "producer",
            "launch",
            "dataset",
            "stage_receipt",
            "exit",
        ],
        "候选数据生产者终态",
    )?;
    document::exact(
        launch,
        &[
            "format_version",
            "kind",
            "scope_id",
            "operation",
            "plan",
            "preflight",
            "review",
            "bootstrap",
            "runtime",
            "source_pair",
            "authorization",
        ],
        "候选数据生产者启动",
    )?;
    let authorization = &launch["authorization"];
    if terminal["format_version"] != 1
        || terminal["kind"] != "ryframe-candidate-dataset-producer-terminal"
        || terminal["status"] != "completed"
        || terminal["scope_id"] != inputs.scope
        || launch["format_version"] != 1
        || launch["kind"] != "ryframe-candidate-dataset-producer-start"
        || launch["operation"] != "reference.dataset"
        || launch["scope_id"] != inputs.scope
        || authorization["producer"] != terminal["producer"]
        || launch["review"] != document::binding(&inputs.review)
        || launch["bootstrap"] != document::binding(&inputs.bootstrap)
        || launch["runtime"] != document::binding(&inputs.runtime)
        || launch["source_pair"] != document::binding(&inputs.source_pair)
    {
        return Err("候选数据生产者未绑定同一启动、审阅、环境和终态".into());
    }
    validate_exit(authorization, &terminal["exit"])?;
    let payload = super::super::child::payload(&inputs.backend, &plan.path, &preflight.path)?;
    if authorization["stdin_sha256"] != hex::encode(Sha256::digest(payload.as_bytes())) {
        return Err("候选数据生产者的原写入许可与计划或预检不符".into());
    }
    let projected = super::super::super::model::preflight(&json!({"plan":plan.value}))?;
    if preflight.value != projected
        || super::super::super::files::work(&json!({"plan":plan.value}), false)?
            != json!(inputs.root)
    {
        return Err("候选数据预检或目录归属与原计划不符".into());
    }
    super::super::check_result(dataset, &preflight.value, &plan.value)?;
    validate_stage(stage, dataset, &projected)
}

fn validate_stage(stage: &Value, dataset: &Value, preflight: &Value) -> Result<()> {
    document::exact(
        stage,
        &[
            "command",
            "plan_sha256",
            "started_at",
            "status",
            "completed_at",
            "result",
        ],
        "候选数据完成阶段",
    )?;
    let begin = rfc3339_order_key(document::text(&stage["started_at"], "数据阶段开始时间")?)?;
    let end = rfc3339_order_key(document::text(&stage["completed_at"], "数据阶段完成时间")?)?;
    let mut raw = document::object(&stage["result"], "候选数据阶段结果")?.clone();
    let source = raw.remove("source").ok_or("候选数据阶段缺少原执行来源")?;
    if stage["command"] != "dataset"
        || stage["status"] != "completed"
        || stage["plan_sha256"] != preflight["plan_sha256"]
        || begin > end
        || !source.is_object()
        || Value::Object(raw) != *dataset
    {
        return Err("候选数据完成阶段不匹配原始数据或执行来源".into());
    }
    Ok(())
}

fn validate_exit(authorization: &Value, exit: &Value) -> Result<()> {
    document::exact(
        authorization,
        &["producer", "owner", "job", "tool", "stdin_sha256"],
        "候选数据写入许可",
    )?;
    let named = &authorization["producer"];
    document::exact(named, &["name", "identity"], "候选数据生产者")?;
    let producer = common::validate_process_identity(&named["identity"])?;
    let owner = common::validate_process_identity(&authorization["owner"])?;
    let tool = document::binding_shape(&authorization["tool"], "候选数据工具")?;
    document::exact(
        exit,
        &["code", "exited_filetime", "job_active_process_count"],
        "候选数据生产者退出",
    )?;
    let created = filetime(&producer["started"])?;
    if named["name"] != "dataset"
        || authorization["job"] != "windows-job-object"
        || producer["pid"] == owner["pid"]
        || filetime(&owner["started"])? > created
        || producer["executable"] != json!(tool.path)
        || owner["executable"] != producer["executable"]
        || exit["code"] != 0
        || exit["job_active_process_count"] != 0
        || filetime(&exit["exited_filetime"])? < created
    {
        return Err("候选数据生产者原 Job 或进程终态不完整".into());
    }
    Ok(())
}

fn filetime(value: &Value) -> Result<u64> {
    let text = document::text(value, "候选生产者 Windows FILETIME")?;
    let parsed = text.parse::<u64>()?;
    if parsed == 0 || parsed.to_string() != text {
        return Err("候选生产者 Windows FILETIME 无效".into());
    }
    Ok(parsed)
}

fn check_tool(binding: &Value) -> Result<()> {
    let tool = document::binding_shape(binding, "候选数据工具")?;
    crate::local_test_path::validate_absolute_path(
        &tool.path,
        crate::local_test_path::LocalTestPathKind::ExistingFile,
    )?;
    if common::binding(&tool.path)? != *binding {
        return Err("候选数据工具不匹配原启动绑定".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_direct_requires_original_job_and_zero_terminal_exit() -> Result<()> {
        let path = std::env::current_exe()?;
        let authorization = json!({
            "producer":{"name":"dataset","identity":{"pid":42,"started":"20","executable":path}},
            "owner":{"pid":41,"started":"10","executable":path},
            "job":"windows-job-object","tool":{"path":path,"bytes":1,"sha256":"a".repeat(64)},
            "stdin_sha256":"a".repeat(64)
        });
        let exit = json!({"code":0,"exited_filetime":"30","job_active_process_count":0});
        validate_exit(&authorization, &exit)?;
        for (field, changed) in [
            ("code", json!(1)),
            ("job_active_process_count", json!(1)),
            ("exited_filetime", json!("19")),
            ("exited_filetime", json!("030")),
        ] {
            let mut substituted = exit.clone();
            substituted[field] = changed;
            assert!(validate_exit(&authorization, &substituted).is_err());
        }
        let mut wrong_owner = authorization.clone();
        wrong_owner["owner"]["pid"] = json!(42);
        assert!(validate_exit(&wrong_owner, &exit).is_err());
        let mut no_job = authorization;
        no_job["job"] = json!("unknown");
        assert!(validate_exit(&no_job, &exit).is_err());
        Ok(())
    }

    #[test]
    fn candidate_direct_rejects_equivalent_bytes_at_substituted_path() -> Result<()> {
        let work = tempfile::tempdir()?;
        let root = work.path().join(".local-tests");
        std::fs::create_dir(&root)?;
        let original = root.join("dataset-preflight.json");
        let substitute = root.join("substitute.json");
        std::fs::write(&original, b"{}")?;
        std::fs::write(&substitute, b"{}")?;
        assert!(fixed(work.path(), &common::binding(&original)?, &original).is_ok());
        assert!(fixed(work.path(), &common::binding(&substitute)?, &original).is_err());
        Ok(())
    }

    #[test]
    fn candidate_direct_requires_original_completed_stage_result() -> Result<()> {
        let dataset = json!({"plan_sha256":"plan","source_scope_id":"original"});
        let preflight = json!({"plan_sha256":"plan"});
        let stage = json!({
            "command":"dataset","plan_sha256":"plan","status":"completed",
            "started_at":"2026-12-12T05:00:00Z","completed_at":"2026-12-12T05:01:00Z",
            "result":{"plan_sha256":"plan","source_scope_id":"original","source":{"clean":true}}
        });
        validate_stage(&stage, &dataset, &preflight)?;
        let mut incomplete = stage.clone();
        incomplete["status"] = json!("running");
        assert!(validate_stage(&incomplete, &dataset, &preflight).is_err());
        let mut changed_scope = stage;
        changed_scope["result"]["source_scope_id"] = json!("other");
        assert!(validate_stage(&changed_scope, &dataset, &preflight).is_err());
        Ok(())
    }
}
