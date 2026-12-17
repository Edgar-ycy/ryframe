//! Windows 浏览器单次恢复运行的编译来源持有与只读核验。只接受父进程管道传入的绑定。
use super::{
    emit,
    source_guard::{Failure, LIMIT, ProtectedSources},
};
use crate::Result;
use hmac::{KeyInit, Mac, SimpleHmac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{self, BufRead, Read},
    path::PathBuf,
};
use tokio::sync::oneshot;
use uuid::Uuid;

#[path = "window/pipe.rs"]
mod pipe;
#[path = "window/target.rs"]
mod target;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    attempt: String,
    secret: String,
    root: PathBuf,
    binding: String,
    bytes: usize,
    token: String,
    #[serde(default, deserialize_with = "target::required_if_present")]
    restore: Option<target::Restore>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    attempt: String,
    pid: u32,
    binding: String,
    token: String,
    challenge: String,
    mac: String,
}

struct Session {
    attempt: Uuid,
    binding: String,
    token: String,
    key: [u8; 32],
    seen: BTreeSet<String>,
}

const REJECTED: &str = "浏览器来源窗口身份、请求或代次无效";

fn key(value: &str) -> Result<[u8; 32]> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(REJECTED.into());
    }
    let mut bytes = [0; 32];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| REJECTED)?;
    Ok(bytes)
}

impl Session {
    fn new(input: &Open) -> Result<Self> {
        let attempt = Uuid::parse_str(&input.attempt).map_err(|_| REJECTED)?;
        if attempt.get_version_num() != 4
            || attempt.to_string() != input.attempt
            || attempt.get_variant() != uuid::Variant::RFC4122
            || !input.root.is_absolute()
            || input.bytes == 0
            || input.bytes > LIMIT
        {
            return Err(REJECTED.into());
        }
        key(&input.binding)?;
        key(&input.token)?;
        let secret = key(&input.secret)?;
        if secret == [0; 32] {
            return Err(REJECTED.into());
        }
        Ok(Self {
            attempt,
            binding: input.binding.clone(),
            token: input.token.clone(),
            key: secret,
            seen: BTreeSet::new(),
        })
    }

    fn mac(&self, purpose: &str, challenge: &str) -> Result<SimpleHmac<Sha256>> {
        let mut mac = SimpleHmac::<Sha256>::new_from_slice(&self.key).map_err(|_| REJECTED)?;
        let message = format!(
            "{purpose}\n{}\n{}\n{}\n{}\n{challenge}",
            self.attempt,
            std::process::id(),
            self.binding,
            self.token
        );
        mac.update(message.as_bytes());
        Ok(mac)
    }

    fn reply(&mut self, bytes: &[u8], check: impl FnOnce() -> Result<()>) -> Result<Vec<u8>> {
        let mut request: Proof = serde_json::from_slice(bytes).map_err(|_| REJECTED)?;
        if request.attempt != self.attempt.to_string()
            || request.pid != std::process::id()
            || request.binding != self.binding
            || request.token != self.token
            || serde_json::to_vec(&request)? != bytes
            || self.seen.len() >= 65_536
        {
            return Err(REJECTED.into());
        }
        key(&request.challenge)?;
        self.mac("request", &request.challenge)?
            .verify_slice(&key(&request.mac)?)
            .map_err(|_| REJECTED)?;
        if !self.seen.insert(request.challenge.clone()) {
            return Err(REJECTED.into());
        }
        check()?;
        request.mac = hex::encode(
            self.mac("verified", &request.challenge)?
                .finalize()
                .into_bytes(),
        );
        Ok(serde_json::to_vec(&request)?)
    }
}

// 每个请求只通过已有文件描述符提交。父进程关闭写端意味着收口，意外断开不等于成功。
fn first_line(input: impl BufRead) -> Result<Open> {
    let mut bytes = Vec::new();
    input.take(16385).read_until(b'\n', &mut bytes)?;
    if bytes.len() > 16384 || bytes.pop() != Some(b'\n') || bytes.first() != Some(&b'{') {
        return Err(REJECTED.into());
    }
    serde_json::from_slice(&bytes).map_err(|_| REJECTED.into())
}

// 外层协议仅携带受控阶段，不转发来源路径、请求内容或底层错误文本。
fn binding_error(error: Failure) -> Box<dyn std::error::Error> {
    let stage = match error.category {
        "root" => "binding_root",
        "path" => "binding_path",
        "link" => "binding_link",
        "read" => "binding_read",
        "size" => "binding_size",
        "binding" => "binding_manifest",
        "compiled_snapshot" => "binding_compiled_snapshot",
        "input" => "binding_input",
        "request" => "binding_request",
        "identity" => "binding_identity",
        "digest" => "binding_digest",
        "source_set" => "binding_source_set",
        "drift" => "binding_drift",
        "executable" => "binding_executable",
        "protection" => "binding_protection",
        _ => "binding",
    };
    Box::new(BindingStage(stage))
}

#[derive(Debug)]
struct BindingStage(&'static str);

impl std::fmt::Display for BindingStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for BindingStage {}

fn binding(input: &Open) -> Result<Vec<u8>> {
    let bytes = ProtectedSources::read_binding(&input.root).map_err(binding_error)?;
    if bytes.len() != input.bytes || hex::encode(Sha256::digest(&bytes)) != input.binding {
        return Err(REJECTED.into());
    }
    Ok(bytes)
}

fn serve(mut input: Open) -> Result<Value> {
    let mut session = Session::new(&input)?;
    input.root = ProtectedSources::compiled_local_root(&input.root).map_err(binding_error)?;
    let bytes = binding(&input)?;
    let manifest: Value = serde_json::from_slice(&bytes)?;
    let source = serde_json::to_vec(
        &json!({"format_version":1,"root":input.root,"sources":manifest.get("sources").ok_or(REJECTED)?}),
    )?;
    let held = ProtectedSources::open(&source).map_err(binding_error)?;
    let result = (|| -> Result<Value> {
        if binding(&input)? != bytes || held.token().sha256 != input.token {
            return Err(REJECTED.into());
        }
        let (send, stop) = oneshot::channel();
        std::thread::Builder::new()
            .name("browser-origin-owner".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let valid = io::stdin().lock().take(8).read_to_end(&mut bytes).is_ok()
                    && bytes == b"finish\n";
                let _ = send.send(valid);
            })?;
        let ready = json!({"kind":"source-window-ready","attempt":input.attempt,
            "pid":std::process::id(),"binding":input.binding,"token":input.token});
        let mut check_failed = false;
        let delivered = target::with_proofs(input.restore.as_ref(), |mut bound| {
            pipe::serve(
                session.attempt,
                || {
                    emit(&ready)?;
                    Ok(())
                },
                stop,
                |line| {
                    let mut check = || {
                        held.checkpoint().map_err(|_| {
                            check_failed = true;
                            Box::<dyn std::error::Error>::from("浏览器受保护来源已漂移")
                        })
                    };
                    if let Some(restore) = &mut bound
                        && target::is_target(line)?
                    {
                        return restore.reply(&mut session, line, &mut check);
                    }
                    session.reply(line, check)
                },
            )
        });
        if check_failed {
            return Err("浏览器受保护来源已漂移".into());
        }
        delivered?;
        if session.seen.is_empty() {
            return Err(REJECTED.into());
        }
        Ok(
            json!({"kind":"source-window-closed","attempt":input.attempt,
            "pid":std::process::id(),"binding":input.binding,"token":input.token,"checks":session.seen.len()}),
        )
    })();
    let terminal = held.finish();
    match (result, terminal) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(_)) => Err("浏览器来源完整终检失败".into()),
        (Err(_), Err(_)) => Err("浏览器来源窗口与完整终检均失败".into()),
    }
}

pub(super) fn run() -> (Value, i32) {
    match first_line(io::stdin().lock()).and_then(serve) {
        Ok(value) => (value, 0),
        Err(error) => {
            let stage = if let Some(stage) = error.downcast_ref::<BindingStage>() {
                stage.0
            } else {
                match error.to_string().as_str() {
                    "浏览器受保护来源已漂移" => "drift",
                    "浏览器来源完整终检失败" => "terminal",
                    "浏览器来源窗口与完整终检均失败" => "operation_and_terminal",
                    REJECTED => "identity",
                    _ => "transport_or_input",
                }
            };
            (json!({"kind":"source-window-failed","stage":stage}), 2)
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/frontend_origin/window.rs"]
mod tests;
