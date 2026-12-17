//! 受管恢复只接受原配置绑定的权限核验和同一岗位导出任务。路径从父进程取得，不能由客户端选择。
use super::{BindingStage, REJECTED, Session, key};
use crate::{
    Result,
    cli::FixtureArtifactOptions,
    recovery::{fixture_control, inputs::bindings, runtime::dataset_authority},
};
use hmac::{Mac, SimpleHmac};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Restore {
    backend: PathBuf,
    runtime: PathBuf,
    target: PathBuf,
    directory: PathBuf,
}

pub(super) fn required_if_present<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<Restore>, D::Error> {
    Restore::deserialize(input).map(Some)
}

pub(super) fn is_target(line: &[u8]) -> Result<bool> {
    Ok(serde_json::from_slice::<Value>(line)?
        .get("action")
        .is_some())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    attempt: String,
    pid: u32,
    binding: String,
    token: String,
    challenge: String,
    action: String,
    job: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    mac: String,
}

#[derive(PartialEq, Debug, Clone, Copy)]
enum Operation {
    Authority,
    Snapshot(i64),
    Deleted(i64),
}

impl Message {
    fn operation(&self) -> Result<Operation> {
        if self.action == "authority" && self.job.is_empty() {
            return Ok(Operation::Authority);
        }
        let id = self.job.parse::<i64>().map_err(|_| REJECTED)?;
        if id <= 0 || self.job != id.to_string() {
            return Err(REJECTED.into());
        }
        match self.action.as_str() {
            "snapshot" => Ok(Operation::Snapshot(id)),
            "verify-deleted" => Ok(Operation::Deleted(id)),
            _ => Err(REJECTED.into()),
        }
    }

    fn mac(&self, session: &Session) -> Result<SimpleHmac<Sha256>> {
        let purpose = if self.result.is_some() {
            "result"
        } else {
            "target"
        };
        let mut mac = session.mac(purpose, &self.challenge)?;
        mac.update(format!("\n{}\n{}", self.action, self.job).as_bytes());
        if let Some(result) = &self.result {
            mac.update(b"\n");
            mac.update(hex::encode(Sha256::digest(result.as_bytes())).as_bytes());
        }
        Ok(mac)
    }

    fn admit(&self, session: &mut Session, line: &[u8]) -> Result<Operation> {
        if self.result.is_some()
            || self.attempt != session.attempt.to_string()
            || self.pid != std::process::id()
            || self.binding != session.binding
            || self.token != session.token
            || session.seen.len() >= 65_536
            || serde_json::to_vec(self)? != line
        {
            return Err(REJECTED.into());
        }
        key(&self.challenge)?;
        let op = self.operation()?;
        self.mac(session)?
            .verify_slice(&key(&self.mac)?)
            .map_err(|_| REJECTED)?;
        if !session.seen.insert(self.challenge.clone()) {
            return Err(REJECTED.into());
        }
        Ok(op)
    }
}

pub(super) struct Bound<'a> {
    input: &'a Restore,
    checked: bool,
    job: Option<i64>,
}

pub(super) fn with_proofs<T>(
    restore: Option<&Restore>,
    run: impl FnOnce(Option<Bound<'_>>) -> Result<T>,
) -> Result<T> {
    let Some(input) = restore else {
        return run(None);
    };
    if [
        &input.backend,
        &input.runtime,
        &input.target,
        &input.directory,
    ]
    .iter()
    .any(|path| !path.is_absolute())
    {
        return Err(REJECTED.into());
    }
    crate::local_test_path::validate_local_test_path(
        &input.directory,
        &input.backend,
        crate::local_test_path::LocalTestPathKind::ExistingDirectory,
    )?;
    let mut entered = false;
    let mut returned = false;
    let result =
        bindings::with_browser_proofs(&input.backend, &input.runtime, &input.target, || {
            entered = true;
            let outcome = run(Some(Bound {
                input,
                checked: false,
                job: None,
            }));
            returned = outcome.is_ok();
            outcome
        });
    result.map_err(|error| {
        if error.is::<BindingStage>() || error.to_string() == REJECTED {
            return error;
        }
        let stage = if !entered {
            "target_binding"
        } else if returned {
            "target_terminal"
        } else {
            "target_operation_or_terminal"
        };
        Box::new(BindingStage(stage))
    })
}

impl Bound<'_> {
    fn execute(&mut self, op: Operation) -> Result<Value> {
        let input = self.input;
        let (id, snapshot) = match op {
            Operation::Authority => {
                let result = dataset_authority::request(&json!({
                    "backend_dir":input.backend,"runtime_receipt":input.runtime,"target_plan":input.target
                }))?;
                self.checked = true;
                return Ok(json!({"ok":true, "result":{"value":result}}));
            }
            Operation::Snapshot(id) if self.checked && self.job.is_none() => {
                self.job = Some(id);
                (id, true)
            }
            Operation::Deleted(id) if self.checked && self.job == Some(id) => (id, false),
            _ => return Err(REJECTED.into()),
        };
        let options = FixtureArtifactOptions {
            runtime_dir: input.directory.clone(),
            job_id: id,
            receipt: input.directory.join(format!("export-artifact-{id}.json")),
            restore: Some((input.runtime.clone(), input.target.clone())),
        };
        fixture_control::inspect_restore(&options, &input.backend, snapshot)
    }

    pub(super) fn reply(
        &mut self,
        session: &mut Session,
        line: &[u8],
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Vec<u8>> {
        respond(session, line, check, |op| self.execute(op))
    }
}

fn respond(
    session: &mut Session,
    line: &[u8],
    check: &mut dyn FnMut() -> Result<()>,
    execute: impl FnOnce(Operation) -> Result<Value>,
) -> Result<Vec<u8>> {
    let mut message: Message = serde_json::from_slice(line).map_err(|_| REJECTED)?;
    let op = message.admit(session, line)?;
    check()?;
    let result = execute(op);
    let after = check();
    let value = match (result, after) {
        (Ok(value), Ok(())) => value,
        (Err(_), Err(_)) => return Err(Box::new(BindingStage("target_operation_and_checkpoint"))),
        (Err(_), _) => {
            let stage = match op {
                Operation::Authority => "target_authority",
                Operation::Snapshot(_) => "target_snapshot",
                Operation::Deleted(_) => "target_deleted",
            };
            return Err(Box::new(BindingStage(stage)));
        }
        (_, Err(error)) => return Err(error),
    };
    let result = serde_json::to_string(&value)?;
    let limit = if op == Operation::Authority {
        1024 * 1024
    } else {
        64 * 1024
    };
    if result.len() > limit {
        return Err(REJECTED.into());
    }
    message.result = Some(result);
    message.mac = hex::encode(message.mac(session)?.finalize().into_bytes());
    Ok(serde_json::to_vec(&message)?)
}

#[cfg(test)]
#[path = "../../../tests/unit/frontend_origin/window_target.rs"]
mod tests;
