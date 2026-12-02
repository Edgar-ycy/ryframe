use std::{collections::BTreeMap, fs, path::Path};

use serde_json::{Value, json};

#[cfg(test)]
use super::super::super::export::transport::Transport;
use super::super::super::{digest, json as json_io, resources::common};
use super::super::{input::request::KEYS, storage::StorageInputs};
use super::{Capture, Captured, SourceBinding, binding, evidence, model};
use crate::Result;
#[cfg(test)]
use crate::cli::CloneSide;

#[path = "prefix/round.rs"]
mod round;
#[cfg(test)]
pub(crate) use round::{FailedRound, inspect_failed_round};
#[path = "prefix/targets.rs"]
mod targets;
pub(crate) use targets::{FailedNextInventory, FailedTargets};
#[cfg(test)]
pub(crate) use targets::{inspect_failed_next_inventory, inspect_failed_targets};

#[path = "prefix/resume.rs"]
pub(super) mod resume;
pub(crate) use resume::capture_closed_source;
#[cfg(test)]
pub(crate) use resume::{CapturedPrefix, capture_source_resuming};

/// 调用方须在整个续行区间持有原目录保护，并核验同代父控制器的显式授权。
pub(crate) trait SourcePrefixVerifier {
    fn verify(&self, directory: &Path, current_binding: &Value) -> Result<()>;
}

/// 已有输出尚未完整封口；此入口既不补写诊断，也不重发原命令。
#[derive(Debug)]
pub(crate) struct SourcePrefixUnsealed;

impl std::fmt::Display for SourcePrefixUnsealed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("数据库首轮前缀尚未封口，必须先由父控制区间调和，禁止重发")
    }
}

impl std::error::Error for SourcePrefixUnsealed {}

#[derive(Debug)]
pub(super) struct GuardFailure {
    pub(super) original: Box<dyn std::error::Error>,
    pub(super) close: Box<dyn std::error::Error>,
}

impl std::fmt::Display for GuardFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}；数据库续行收口复核同时失败：{}",
            self.original, self.close
        )
    }
}

impl std::error::Error for GuardFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.original.as_ref())
    }
}

pub(super) struct Responses {
    pub(super) binding: Value,
    values: BTreeMap<(String, String), String>,
}

impl Responses {
    pub(super) fn take(&mut self, database: &Value, check: &str) -> Option<String> {
        self.values
            .remove(&(database["key"].as_str()?.into(), check.into()))
    }
}

/// 只复用首轮固定四库身份和归属核验；完整库存的两轮采集仍由原收集器执行。
#[cfg(test)]
pub(crate) fn capture_source_prefix<T: Transport>(
    context: &StorageInputs<'_>,
    directory: &Path,
    transport: &T,
    checkpoint: &impl Fn() -> Result<()>,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<Captured> {
    if !matches!(source.side, CloneSide::Source) {
        return Err("数据库前缀续行仅支持来源采集".into());
    }
    checkpoint()?;
    let current = binding::capture_source(context, source)?;
    checkpoint()?;
    verifier.verify(directory, &current)?;
    let (evidence, responses, originals) = admit(context, directory, source, &current)?;
    let guarded = || {
        checkpoint()?;
        verifier.verify(directory, &current)?;
        originals.check(directory)
    };
    guarded()?;
    let mut capture = Capture {
        context,
        transport,
        checkpoint: &guarded,
        directory,
        evidence,
        artifacts: BTreeMap::new(),
        stage: "inputs",
        source: Some(source),
        require_fresh: false,
        prefix: Some(responses),
        resuming: None,
    };
    capture.run()
}

#[derive(PartialEq)]
struct Originals {
    directory: (u64, u64),
    files: BTreeMap<String, (Value, (u64, u64))>,
}

impl Originals {
    #[cfg(test)]
    fn read(context: &StorageInputs<'_>, directory: &Path) -> Result<Self> {
        Self::read_as(context, directory, false)
    }

    #[cfg(test)]
    fn read_as(context: &StorageInputs<'_>, directory: &Path, failure: bool) -> Result<Self> {
        let maximum = 1 + KEYS.len() * 2 * 3 + usize::from(failure);
        Self::read_members(context, directory, maximum, |name| {
            name == "binding-before.json" || failure && name == "failure.json" || record_name(name)
        })
    }

    fn read_members(
        context: &StorageInputs<'_>,
        directory: &Path,
        maximum: usize,
        accepts: impl Fn(&str) -> bool,
    ) -> Result<Self> {
        common::local_directory(context.backend, directory, "数据库续行目录")?;
        let entries = fs::read_dir(directory)?
            .take(maximum + 1)
            .collect::<std::io::Result<Vec<_>>>()?;
        if entries.len() > maximum {
            return Err("数据库首轮前缀条目超过固定核验上限".into());
        }
        let mut files = BTreeMap::new();
        for entry in entries {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "数据库前缀文件名无效")?;
            if !accepts(&name) {
                return Err(
                    "数据库续行仅接受首轮身份和归属前缀，不能包含库存、失败或未知文件".into(),
                );
            }
            files.insert(name, regular_binding(&entry.path())?);
        }
        let directory = common::device_inode_for(directory, &fs::symlink_metadata(directory)?)?;
        Ok(Self { directory, files })
    }

    #[cfg(test)]
    fn check(&self, directory: &Path) -> Result<()> {
        if common::device_inode_for(directory, &fs::symlink_metadata(directory)?)? != self.directory
        {
            return Err("数据库前缀目录身份变化".into());
        }
        for (name, expected) in &self.files {
            if regular_binding(&directory.join(name))? != *expected {
                return Err("数据库原前缀文件身份或字节变化".into());
            }
        }
        Ok(())
    }
}

fn regular_binding(path: &Path) -> Result<(Value, (u64, u64))> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || digest::linked(&metadata)
        || common::link_count_for(path, &metadata)? != 1
        || digest::linked_path(path)?.into_iter().any(|linked| linked)
    {
        return Err("数据库前缀必须保持为无链接普通文件".into());
    }
    Ok((
        evidence::descriptor(path)?,
        common::device_inode_for(path, &metadata)?,
    ))
}

fn record_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".json")
        .or_else(|| name.strip_suffix(".stdout"))
    else {
        return false;
    };
    ["command-", "mysql-identity-", "mysql-ownership-"]
        .iter()
        .any(|prefix| {
            stem.strip_prefix(*prefix).is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            }) && (!name.ends_with(".stdout") || *prefix != "command-")
        })
}

#[cfg(test)]
fn admit(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    current: &Value,
) -> Result<(evidence::Evidence, Responses, Originals)> {
    let originals = Originals::read(context, directory)?;
    let (responses, _) = analyze(context, directory, source, current, &originals, false)?;
    let mut evidence = evidence::Evidence::default();
    for name in originals.files.keys() {
        evidence.track(directory, name)?;
    }
    originals.check(directory)?;
    evidence.files(directory)?;
    Ok((evidence, responses, originals))
}

/// 自然失败只读接纳结果；失败尾部不计为成功，也不授予重发或续写资格。
#[cfg(test)]
#[derive(PartialEq)]
pub(crate) struct FailedPrefix {
    pub(crate) binding: Value,
    pub(crate) failure: Value,
    pub(crate) sealed_steps: usize,
    pub(crate) checkpoint_tail: Option<CheckpointTail>,
    directory: std::path::PathBuf,
    originals: Originals,
}

#[cfg(test)]
#[derive(PartialEq)]
pub(crate) struct CheckpointTail {
    pub(crate) position: usize,
    pub(crate) target_key: String,
    pub(crate) check: String,
    pub(crate) command: Value,
    pub(crate) diagnostic: Value,
    pub(crate) stdout: Value,
}

#[cfg(test)]
impl FailedPrefix {
    pub(crate) fn verify(
        &self,
        context: &StorageInputs<'_>,
        source: &SourceBinding<'_>,
        verifier: &dyn SourcePrefixVerifier,
    ) -> Result<()> {
        if inspect_failed_prefix(context, &self.directory, source, verifier)? != *self {
            return Err("数据库原自然失败前缀、绑定或分类变化".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn inspect_failed_prefix(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<FailedPrefix> {
    if !matches!(source.side, CloneSide::Source) {
        return Err("数据库失败前缀只接收原来源采集".into());
    }
    let current = binding::capture_source(context, source)?;
    verifier.verify(directory, &current)?;
    let originals = Originals::read_as(context, directory, true)?;
    let path = directory.join("failure.json");
    if json_io::read(&path)?
        != json!({"format_version":1,"status":"side_inventory_failed",
        "stage":"inventory_before","error_type":"RustError","remote_writes":0,"target_ready":false,"clone_verified":false})
    {
        return Err("数据库失败前缀不属于精确的首轮RustError只读失败".into());
    }
    let (responses, checkpoint_tail) =
        analyze(context, directory, source, &current, &originals, true)?;
    let failure = common::binding(&path)?;
    verifier.verify(directory, &current)?;
    originals.check(directory)?;
    let repeated = Originals::read_as(context, directory, true)?;
    if repeated != originals {
        return Err("数据库失败前缀文件集合变化".into());
    }
    Ok(FailedPrefix {
        binding: current,
        failure,
        sealed_steps: responses.values.len(),
        checkpoint_tail,
        directory: directory.to_path_buf(),
        originals,
    })
}

#[cfg(test)]
fn analyze(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    current: &Value,
    originals: &Originals,
    failure: bool,
) -> Result<(Responses, Option<CheckpointTail>)> {
    if json_io::read(&directory.join("binding-before.json"))? != *current {
        return Err("数据库前缀与当前来源绑定不同".into());
    }
    let expected = expected_commands(context)?;
    let secrets = evidence::secrets(context, source.configuration, source.side)?;
    let mut values = BTreeMap::new();
    let mut used = BTreeMap::from([("binding-before.json".to_owned(), ())]);
    let mut completed = [false; 8];
    let mut seen = [false; 8];
    let mut tail = None;
    if failure {
        used.insert("failure.json".into(), ());
    }
    for name in originals
        .files
        .keys()
        .filter(|name| name.starts_with("command-"))
    {
        let command = json_io::read(&directory.join(name))?;
        let position = expected
            .iter()
            .position(|(_, _, argv)| command["command"] == json!(argv))
            .ok_or("数据库前缀命令不是本次首轮固定核验")?;
        if seen[position] {
            return Err("数据库首轮前缀命令重复".into());
        }
        let (database, check, _) = &expected[position];
        let (response, checkpoint) = sealed_response(
            directory, &command, database, check, &secrets, &mut used, failure,
        )?;
        validate_response(context, database, check, &response)?;
        if checkpoint {
            let stdout = Path::new(json_io::text(
                &command["stdout_file"]["path"],
                "失败尾部stdout",
            )?);
            if tail
                .replace(CheckpointTail {
                    position,
                    target_key: json_io::text(&database["key"], "数据库key")?.into(),
                    check: check.clone(),
                    command: common::binding(&directory.join(name))?,
                    diagnostic: common::binding(&stdout.with_extension("json"))?,
                    stdout: command["stdout_file"].clone(),
                })
                .is_some()
            {
                return Err("数据库失败前缀不能包含多个checkpoint尾部".into());
            }
        } else {
            values.insert(
                (
                    json_io::text(&database["key"], "数据库key")?.into(),
                    check.clone(),
                ),
                response,
            );
            completed[position] = true;
        }
        seen[position] = true;
        used.insert(name.clone(), ());
    }
    let prefix = completed.iter().take_while(|done| **done).count();
    if completed[prefix..].iter().any(|done| *done) {
        return Err("数据库首轮前缀存在缺口，不能猜测执行顺序".into());
    }
    if tail.as_ref().is_some_and(|tail| tail.position != prefix) {
        return Err("数据库失败尾部必须紧接完整成功前缀".into());
    }
    if originals.files.keys().any(|name| !used.contains_key(name)) {
        return Err(Box::new(SourcePrefixUnsealed));
    }
    Ok((
        Responses {
            binding: current.clone(),
            values,
        },
        tail,
    ))
}

fn expected_commands(context: &StorageInputs<'_>) -> Result<Vec<(Value, String, Vec<String>)>> {
    let databases = model::databases(context)?;
    let mut commands = Vec::new();
    for (key, _, _) in KEYS {
        for check in ["identity", "ownership"] {
            let database = &databases[key];
            let mut command = vec![context.tool("mysql")?.display().to_string()];
            command.extend(evidence::mysql_arguments(context, database, check)?);
            commands.push((database.clone(), check.into(), command));
        }
    }
    Ok(commands)
}

fn sealed_response(
    directory: &Path,
    command: &Value,
    database: &Value,
    check: &str,
    secrets: &[String],
    used: &mut BTreeMap<String, ()>,
    failure: bool,
) -> Result<(String, bool)> {
    json_io::exact(
        command,
        &[
            "command",
            "returncode",
            "error_type",
            "stdin",
            "stdout",
            "stderr",
            "stdout_file",
        ],
        "数据库前缀命令",
    )?;
    if command["returncode"] != 0
        || !command["error_type"].is_null()
        || !command["stdin"].is_null()
        || command["stderr"] != ""
    {
        return Err("数据库前缀命令不是完整成功的只读核验".into());
    }
    let output = &command["stdout_file"];
    json_io::exact(output, &["path", "bytes", "sha256"], "数据库前缀原始输出")?;
    let path = Path::new(json_io::text(&output["path"], "数据库原始输出路径")?);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("数据库原始输出文件名无效")?;
    if path.parent() != Some(directory)
        || !record_name(name)
        || !name.starts_with(&format!("mysql-{check}-"))
        || !name.ends_with(".stdout")
    {
        return Err("数据库前缀输出不属于固定目录和检查".into());
    }
    let diagnostic = path.with_extension("json");
    if !diagnostic.try_exists()? {
        return Err(Box::new(SourcePrefixUnsealed));
    }
    let checkpoint = validate_diagnostic(
        &json_io::read(&diagnostic)?,
        database,
        check,
        output,
        failure,
    )?;
    if evidence::descriptor(path)? != json!({"bytes":output["bytes"],"sha256":output["sha256"]}) {
        return Err("数据库前缀原始输出摘要不同".into());
    }
    let raw = fs::read(path)?;
    let response = std::str::from_utf8(&raw).map_err(|_| "数据库前缀原始输出不是UTF-8")?;
    if command["stdout"] != evidence::redact(&raw, secrets) {
        return Err("数据库前缀命令与原始输出不一致".into());
    }
    let diagnostic_name = diagnostic
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("数据库诊断名无效")?;
    if used.insert(name.into(), ()).is_some() || used.insert(diagnostic_name.into(), ()).is_some() {
        return Err("数据库前缀原始输出被重复引用".into());
    }
    Ok((response.trim().to_owned(), checkpoint))
}

fn validate_diagnostic(
    value: &Value,
    database: &Value,
    check: &str,
    output: &Value,
    failure: bool,
) -> Result<bool> {
    json_io::exact(
        value,
        &[
            "format_version",
            "kind",
            "check",
            "target_key",
            "returncode",
            "error_type",
            "stderr_bytes",
            "stderr_sha256",
            "stdout_file",
        ],
        "数据库前缀诊断",
    )?;
    let checkpoint = failure && value["error_type"] == "CheckpointError";
    let error_type = if checkpoint {
        json!("CheckpointError")
    } else {
        Value::Null
    };
    if *value
        != json!({"format_version":1,"kind":"mysql-verification-output",
        "check":check,"target_key":database["key"],"returncode":0,"error_type":error_type,
        "stderr_bytes":0,"stderr_sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","stdout_file":output})
    {
        return Err("数据库前缀诊断未完整绑定成功检查".into());
    }
    Ok(checkpoint)
}

fn validate_response(
    context: &StorageInputs<'_>,
    database: &Value,
    check: &str,
    response: &str,
) -> Result<()> {
    let valid = if check == "identity" {
        response.split('\t').collect::<Vec<_>>()
            == [
                json_io::text(&database["server_uuid"], "数据库UUID")?,
                json_io::text(&database["database"], "物理库名")?,
            ]
    } else {
        let expected =
            model::expected_owners(context.target_scope()?, database["kind"] == "combined");
        model::owners(response).is_ok_and(|rows| rows == expected)
    };
    if !valid {
        return Err(evidence::mismatch(check, database, response));
    }
    Ok(())
}
