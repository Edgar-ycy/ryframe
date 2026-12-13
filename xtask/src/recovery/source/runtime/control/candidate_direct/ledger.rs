//! 直建候选的固定 STOP 原生账本只允许一次写入尝试。
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{Selection, directory_identity, finish};
use crate::{
    Result,
    recovery::clone::native::{
        json as document,
        lifecycle::{
            lock::{RunLock, owner_observation},
            state,
        },
        resources::common,
    },
};

const STAGE: &str = "seed-runtime";
pub(super) const MODE: &str = "candidate-direct-stop";
pub(super) const FAILURE: &str = "CandidateDirectStopFailure";

pub(super) fn require_new(path: &Path) -> Result<()> {
    if present(path)? {
        return Err("该代候选 STOP 已留下账本或占位路径；只能只读核对，禁止重放".into());
    }
    Ok(())
}

pub(super) fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn manifest(selection: &Selection<'_>) -> Value {
    json!({"format_version":1,"kind":"restore-candidate-direct-closeout",
        "generation":selection.generation,"source_runtime":selection.descriptor,
        "candidate_admission":selection.authority,"service_state":selection.intent["admission"]["service_state"],
        "runtime":selection.intent["admission"]["runtime"]})
}

fn selection_binding(selection: &Selection<'_>) -> Value {
    let mut value =
        json!({"source_runtime":selection.descriptor,"candidate_admission":selection.authority});
    if let Some(previous) = &selection.previous {
        value["failed_stop"] = previous.clone();
    }
    value
}

pub(super) struct Ledger {
    directory: PathBuf,
    identity: (u64, u64),
    owner: RunLock,
    manifest: Value,
    running: Value,
}

impl Ledger {
    pub(super) fn start(selection: &Selection<'_>) -> Result<Self> {
        selection.check()?;
        require_new(&selection.closeout)?;
        let directory = &selection.closeout;
        fs::create_dir(directory)?;
        let identity = directory_identity(selection.backend, directory)?;
        let manifest = manifest(selection);
        document::write_new(&directory.join("manifest.json"), &manifest)?;
        state::initialize(directory)?;
        let owner = RunLock::claim(directory)?;
        let (number, running) =
            state::begin(directory, STAGE, MODE, &selection_binding(selection))?;
        if number != 1 {
            return Err("候选 STOP 必须属于同一账本的唯一首段".into());
        }
        state::bind_controller(directory, number, &owner.owner, &running)?;
        let ledger = Self {
            directory: directory.clone(),
            identity,
            owner,
            manifest,
            running,
        };
        ledger.check_active(selection)?;
        Ok(ledger)
    }

    fn check_identity(&self, selection: &Selection<'_>) -> Result<()> {
        selection.check()?;
        self.owner.verify()?;
        if directory_identity(selection.backend, &self.directory)? != self.identity
            || document::read(&self.directory.join("manifest.json"))? != self.manifest
            || manifest(selection) != self.manifest
        {
            return Err("候选 STOP 原账本根或清单变化，保留控制锁".into());
        }
        Ok(())
    }

    pub(super) fn check_active(&self, selection: &Selection<'_>) -> Result<()> {
        self.check_identity(selection)?;
        let saved = state::load(&self.directory, true)?;
        if state::attempts(&saved)? != std::slice::from_ref(&self.running)
            || state::controller_record(&self.directory, 1, &self.running)?.1 != self.owner.owner
        {
            return Err("候选 STOP 活动阶段或原控制器变化，保留现场".into());
        }
        self.owner.verify()
    }

    pub(super) fn finish(&self, selection: &Selection<'_>, result: Result<Value>) -> Result<Value> {
        let recorded = (|| {
            self.check_active(selection)?;
            if let Ok(value) = &result {
                state::finish(&self.directory, 1, Some(value), None)?;
            } else {
                state::record_failure(&self.directory, 1, STAGE, MODE, FAILURE)?;
                state::finish(&self.directory, 1, None, Some(FAILURE))?;
            }
            self.check_identity(selection)?;
            self.check_terminal()
        })();
        finish(result, recorded)
    }

    pub(super) fn check_terminal(&self) -> Result<()> {
        self.owner.verify()?;
        let saved = state::load(&self.directory, true)?;
        let [row] = state::attempts(&saved)? else {
            return Err("候选 STOP 收尾缺少唯一终态".into());
        };
        if !matches!(row["status"].as_str(), Some("passed" | "failed"))
            || !row["finished_at"].is_string()
            || running_projection(row) != self.running
            || state::controller_record(&self.directory, 1, &self.running)?.1 != self.owner.owner
        {
            return Err("候选 STOP 终态或原控制器不一致，保留控制锁".into());
        }
        Ok(())
    }

    pub(super) fn release(&self) -> Result<()> {
        self.check_terminal()?;
        self.owner.release()
    }
}

fn running_projection(row: &Value) -> Value {
    let mut original = row.clone();
    original["status"] = json!("running");
    for field in ["finished_at", "result", "error_type"] {
        original[field] = Value::Null;
    }
    original
}

pub(super) fn recorded_controller(selection: &Selection<'_>) -> Result<Value> {
    let directory = &selection.closeout;
    let saved = state::load(directory, true)?;
    let [row] = state::attempts(&saved)? else {
        return Err("候选角色停止必须绑定固定账本的唯一控制器".into());
    };
    if row["stage"] != STAGE
        || row["mode"] != MODE
        || row["sources"] != selection_binding(selection)
    {
        return Err("候选角色停止控制器不属于同一封口和固定阶段".into());
    }
    let (_, owner) = state::controller_record(directory, 1, &running_projection(row))?;
    Ok(owner["identity"].clone())
}

pub(super) fn read_passed(selection: &Selection<'_>, result: &Value) -> Result<Value> {
    let directory = &selection.closeout;
    let identity = directory_identity(selection.backend, directory)?;
    selection.check()?;
    if common::bound_file(selection.backend, result, "原候选正式 STOP 结果")?
        != directory.join("results/0001.json")
        || document::read(&directory.join("manifest.json"))? != manifest(selection)
        || owner_observation(directory)?.is_some()
    {
        return Err("候选 STOP 缺少已收口的固定账本和原结果".into());
    }
    let binding = common::binding(&directory.join("state.json"))?;
    let saved = common::read_bound(selection.backend, &binding, "候选 STOP 账本终态")?;
    if state::load(directory, true)? != saved {
        return Err("候选 STOP 账本在核验期间变化".into());
    }
    let [row] = state::attempts(&saved)? else {
        return Err("候选 STOP 必须消费唯一通过阶段".into());
    };
    if row["stage"] != STAGE
        || row["mode"] != MODE
        || row["sources"] != selection_binding(selection)
        || row["status"] != "passed"
        || row["result"] != *result
        || !row["finished_at"].is_string()
    {
        return Err("候选 STOP 未正式通过或结果不属于同代".into());
    }
    state::controller_record(directory, 1, &running_projection(row))?;
    selection.check()?;
    if directory_identity(selection.backend, directory)? != identity
        || common::binding(&directory.join("state.json"))? != binding
        || owner_observation(directory)?.is_some()
    {
        return Err("候选 STOP 账本目录、终态或过去的控制锁变化".into());
    }
    Ok(binding)
}

pub(super) fn status(selection: &Selection<'_>) -> Result<Value> {
    selection.check()?;
    let directory = &selection.closeout;
    if !present(directory)? {
        return Ok(
            json!({"status":"candidate_stop_not_started","source_runtime":selection.descriptor}),
        );
    }
    let identity = directory_identity(selection.backend, directory)?;
    let path = directory.join("manifest.json");
    let manifest_binding = common::binding(&path)?;
    if common::read_bound(selection.backend, &manifest_binding, "候选原 STOP 清单")?
        != manifest(selection)
    {
        return Err("候选 STOP 状态路径与同代固定清单不同".into());
    }
    let before = common::binding(&directory.join("state.json"))?;
    let saved = state::load(directory, true)?;
    let owner = owner_observation(directory)?;
    let fixture_owner = owner_observation(&selection.fixture)?;
    let rows = state::attempts(&saved)?;
    if let [row] = rows {
        if row["stage"] != STAGE
            || row["mode"] != MODE
            || row["sources"] != selection_binding(selection)
        {
            return Err("候选 STOP 阶段不属于已选择的封口代次".into());
        }
        state::controller_record(directory, 1, &running_projection(row))?;
    } else if !rows.is_empty() {
        return Err("候选 STOP 账本存在其他阶段，不能归属同一停止".into());
    }
    let row = rows.first().unwrap_or(&Value::Null);
    selection.check()?;
    if common::binding(&path)? != manifest_binding
        || common::binding(&directory.join("state.json"))? != before
        || directory_identity(selection.backend, directory)? != identity
        || owner_observation(directory)? != owner
        || owner_observation(&selection.fixture)? != fixture_owner
    {
        return Err("状态读取期间候选 STOP 账本或控制器变化；保留现场，只读复核".into());
    }
    let status = if row["status"] == "passed" && owner.is_none() && fixture_owner.is_none() {
        "candidate_stop_recorded"
    } else {
        "candidate_stop_reconciliation_required"
    };
    Ok(
        json!({"status":status,"source_runtime":selection.descriptor,"ledger":before,
        "attempt":row,"controller_present":owner.is_some(),"fixture_controller_present":fixture_owner.is_some()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_stop_rejects_any_preexisting_closeout_path() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("candidate-closeout");
        require_new(&path)?;
        fs::create_dir(&path)?;
        assert!(require_new(&path).is_err());
        fs::remove_dir(&path)?;
        fs::write(&path, b"original interruption")?;
        assert!(require_new(&path).is_err());
        assert_eq!(fs::read(&path)?, b"original interruption");
        Ok(())
    }
}
