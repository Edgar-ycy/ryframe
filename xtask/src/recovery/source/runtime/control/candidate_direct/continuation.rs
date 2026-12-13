//! 仅接续已完成原生 Worker 停止、尚未发出 API 停止意图的失败阶段。
use super::{
    Frame, OBJECT_BYTES, Result, Role, Selection, Transport, archive, common, directory_identity,
    document, images, ledger, require_same_image,
};
use crate::recovery::clone::native::lifecycle::{lock::owner_observation, state};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(super) const DIRECTORY: &str = "candidate-closeout-resume";

impl Selection<'_> {
    pub(super) fn select_continuation(&mut self) -> Result<()> {
        if self.previous.is_some() {
            return Err("候选停止已存在接续现场，禁止重复接续".into());
        }
        let original = &self.closeout;
        let previous = failed_inputs(self, original)?;
        if document::read(&original.join("manifest.json"))? != ledger::manifest(self) {
            return Err("原失败清单与同代封口不同".into());
        }
        let saved = state::load(original, true)?;
        let controller = ledger::recorded_controller(self)?;
        let failure = document::read(&original.join("failure-0001.json"))?;
        require_failure(
            state::attempts(&saved)?,
            &failure,
            &previous["files"]["controller-0001.json"],
        )?;
        let mut proof = previous;
        proof["controller"] = controller;
        self.previous = Some(proof);
        self.closeout = self.generation.join(DIRECTORY);
        self.check()
    }
}

fn require_failure(rows: &[Value], failure: &Value, controller: &Value) -> Result<()> {
    let [row] = rows else {
        return Err("仅允许接续唯一失败的候选停止阶段".into());
    };
    if row["number"] != 1
        || row["status"] != "failed"
        || row["error_type"] != ledger::FAILURE
        || !row["result"].is_null()
        || !row["finished_at"].is_string()
        || failure
            != &json!({"format_version":2,"kind":"devex-stage-failure","attempt":1,
            "stage":"seed-runtime","mode":ledger::MODE,"error_type":ledger::FAILURE,
            "operation_id":format!("clone.seed-runtime.{}",ledger::MODE),"controller":controller})
    {
        return Err("原候选停止未以已绑定的失败收据终结".into());
    }
    Ok(())
}

fn failed_inputs(selection: &Selection<'_>, original: &Path) -> Result<Value> {
    let identity = directory_identity(selection.backend, original)?;
    let names = [
        "manifest.json",
        "state.json",
        "failure-0001.json",
        "controller-0001.json",
        "worker-stop-intent.json",
    ];
    let mut files = json!({});
    for entry in fs::read_dir(original)? {
        let name = entry?.file_name();
        let name = name.to_str().ok_or("原候选停止目录文件名无效")?;
        if !names.contains(&name) && !matches!(name, "stop-before" | "results") {
            return Err("原停止包含其他操作或未决现场，禁止接续".into());
        }
    }
    if owner_observation(original)?.is_some()
        || fs::read_dir(common::local_directory(
            selection.backend,
            &original.join("results"),
            "原失败结果目录",
        )?)?
        .next()
        .is_some()
    {
        return Err("原停止仍持锁或已有结果".into());
    }
    for name in names.into_iter().chain(["stop-before/image.json"]) {
        let path = original.join(name);
        let binding = common::binding(&path)?;
        if common::bound_file(selection.backend, &binding, "原失败停止文件")? != path {
            return Err("原失败停止文件路径变化".into());
        }
        files[name] = binding;
    }
    Ok(json!({"identity":identity,"files":files}))
}

pub(super) fn unchanged(selection: &Selection<'_>) -> Result<()> {
    if let Some(previous) = &selection.previous {
        let current = failed_inputs(selection, &selection.generation.join("candidate-closeout"))?;
        if current["identity"] != previous["identity"] || current["files"] != previous["files"] {
            return Err("原失败停止的目录或证据发生变化".into());
        }
    }
    Ok(())
}

pub(super) fn preflight<T: Transport + Sync>(frame: &Frame<'_, T>) -> Result<()> {
    let selection = frame.selection;
    let previous = selection.previous.as_ref().ok_or("接续缺少原停止证明")?;
    let execution = &frame.verified.admission.runtime.execution;
    let api = common::read_bound(
        execution,
        &selection.intent["admission"]["roles"]["api"]["tree"],
        "原 API 树",
    )?;
    let start = document::text(&api["operation_id"], "原 API 启动")?;
    let directory = selection.runtime.join(Role::Api.archive());
    common::local_directory(execution, &directory, "原 API 操作目录")?;
    let entries = fs::read_dir(&directory)?
        .map(|item| item.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    if entries != [directory.join(start)] {
        return Err("原 API 存在其他控制操作，禁止接续".into());
    }
    for suffix in [
        "candidate-source-export",
        "candidate-source-export.intent.json",
    ] {
        ledger::require_new(&selection.fixture.join(suffix))?;
    }
    let before = images::verify_authority(
        selection.backend,
        &previous["files"]["stop-before/image.json"],
        &frame.verified.selected,
        images::Authority::Candidate {
            admission: &selection.authority,
            max_object_bytes: OBJECT_BYTES,
        },
    )?;
    require_same_image(&frame.verified.after, &before)?;
    archive::worker_proof(
        selection,
        execution,
        frame.locks.role(Role::Worker)?,
        &|| frame.check(),
    )?;
    frame.verified.admission.observe_role(Role::Api)?;
    frame.verified.admission.observe_storage()?;
    frame.check()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_stop_resume_requires_single_closed_failure_and_exact_controller() {
        let controller = json!({"path":"controller-0001.json","bytes":10,"sha256":"a".repeat(64)});
        let row = json!({"number":1,"status":"failed","error_type":ledger::FAILURE,"result":null,"finished_at":"2026-12-13T01:16:27Z"});
        let failure = json!({"format_version":2,"kind":"devex-stage-failure","attempt":1,
            "stage":"seed-runtime","mode":"candidate-direct-stop","error_type":"CandidateDirectStopFailure",
            "operation_id":"clone.seed-runtime.candidate-direct-stop","controller":controller});
        let check = |r: &Value| require_failure(std::slice::from_ref(r), &failure, &controller);
        check(&row).unwrap();
        for (key, value) in [
            ("number", json!(2)),
            ("status", json!("passed")),
            ("error_type", json!("other")),
            ("result", json!({})),
            ("finished_at", Value::Null),
        ] {
            let mut changed = row.clone();
            changed[key] = value;
            assert!(check(&changed).is_err());
        }
        assert!(require_failure(&[row.clone(), row.clone()], &failure, &controller).is_err());
        assert!(require_failure(&[row], &failure, &Value::Null).is_err());
    }
}
