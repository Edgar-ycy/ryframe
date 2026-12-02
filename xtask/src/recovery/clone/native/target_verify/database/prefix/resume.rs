//! 在新采集目录接续已核验前缀；原失败目录始终只读。
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::Path,
};

use serde_json::{Value, json};

use super::{
    Capture, Captured, FailedNextInventory, FailedTargets, Originals, Responses, SourceBinding,
    SourcePrefixVerifier, StorageInputs, binding, common, evidence, json_io, regular_binding,
    targets,
};
use crate::{
    Result,
    cli::CloneSide,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::clone::native::{digest, export::transport::Transport},
};

#[derive(Clone, Copy)]
pub(crate) enum CapturedPrefix<'a> {
    Targets(&'a FailedTargets),
    NextInventory(&'a FailedNextInventory),
}

impl<'a> CapturedPrefix<'a> {
    fn directory(self) -> &'a Path {
        match self {
            Self::Targets(value) => &value.directory,
            Self::NextInventory(value) => &value.directory,
        }
    }

    fn binding(self) -> &'a Value {
        match self {
            Self::Targets(value) => &value.binding,
            Self::NextInventory(value) => &value.binding,
        }
    }

    fn completed(self) -> usize {
        match self {
            Self::Targets(value) => value.completed_targets,
            Self::NextInventory(value) => value.completed_targets,
        }
    }

    fn next_inventory(self) -> Option<&'a Value> {
        match self {
            Self::Targets(_) => None,
            Self::NextInventory(value) => Some(&value.next_inventory),
        }
    }

    fn opening(self) -> &'a BTreeMap<(String, String), String> {
        match self {
            Self::Targets(value) => value.initial_responses(),
            Self::NextInventory(value) => value.initial_responses(),
        }
    }

    fn round(self) -> super::super::Round {
        let (raw, observations) = match self {
            Self::Targets(value) => (value.raw(), value.observations()),
            Self::NextInventory(value) => (value.raw(), value.observations()),
        };
        super::super::Round {
            raw: raw.clone(),
            observations: observations.clone(),
        }
    }

    fn original_files(self) -> Vec<Value> {
        match self {
            Self::Targets(value) => value.original_files(),
            Self::NextInventory(value) => value.original_files(),
        }
    }

    fn verify(
        self,
        context: &StorageInputs<'_>,
        source: &SourceBinding<'_>,
        verifier: &dyn SourcePrefixVerifier,
    ) -> Result<()> {
        match self {
            Self::Targets(value) => value.verify(context, source, verifier),
            Self::NextInventory(value) => value.verify(context, source, verifier),
        }
    }
}

pub(in super::super) struct Before {
    pub(in super::super) round: super::super::Round,
    pub(in super::super) next_inventory: Option<String>,
}

/// 原父锁已由调用方接续。按已封口形状选择唯一 intake，失败不尝试其他分支。
pub(crate) fn capture_closed_source<T: Transport>(
    context: &StorageInputs<'_>,
    directory: &Path,
    transport: &T,
    checkpoint: &impl Fn() -> Result<()>,
    source: &SourceBinding<'_>,
    prior_directory: &Path,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<Captured> {
    if targets::next_inventory_is_open(prior_directory)? {
        let prior =
            targets::inspect_failed_next_inventory(context, prior_directory, source, verifier)?;
        capture_source_resuming(
            context,
            directory,
            transport,
            checkpoint,
            source,
            CapturedPrefix::NextInventory(&prior),
            verifier,
        )
    } else {
        let prior = targets::inspect_failed_targets(context, prior_directory, source, verifier)?;
        capture_source_resuming(
            context,
            directory,
            transport,
            checkpoint,
            source,
            CapturedPrefix::Targets(&prior),
            verifier,
        )
    }
}

/// 调用方须持有同代父授权和原件保护；本入口不接管旧锁或原运行目录。
pub(crate) fn capture_source_resuming<T: Transport>(
    context: &StorageInputs<'_>,
    new_directory: &Path,
    transport: &T,
    checkpoint: &impl Fn() -> Result<()>,
    source: &SourceBinding<'_>,
    prior: CapturedPrefix<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<Captured> {
    if !matches!(source.side, CloneSide::Source) {
        return Err("数据库前缀新目录续采仅支持来源采集".into());
    }
    checkpoint()?;
    prior.verify(context, source, verifier)?;
    let current = binding::capture_source(context, source)?;
    if current != *prior.binding() {
        return Err("数据库前缀续采的当前来源绑定不同".into());
    }
    let directory = validate_local_test_path(
        new_directory,
        context.backend,
        LocalTestPathKind::NewDirectory,
    )?;
    common::local_directory(
        context.backend,
        directory.parent().ok_or("续采目录缺少父目录")?,
        "续采父目录",
    )?;
    if directory == prior.directory() {
        return Err("数据库前缀续采必须使用不同的新目录".into());
    }
    let declared = prior.original_files();
    let originals = original_members(context, prior.directory(), &declared)?;
    let guarded = || {
        checkpoint()?;
        verifier.verify(prior.directory(), &current)?;
        let observed =
            Originals::read_members(context, prior.directory(), originals.files.len(), |name| {
                originals.files.contains_key(name)
            })?;
        if observed != originals {
            return Err("原前缀完整成员、身份或字节在续采期间变化".into());
        }
        Ok(())
    };
    guarded()?;
    let result = (|| {
        fs::create_dir(&directory)?;
        let (evidence, artifacts, next_inventory) =
            copy_evidence(&directory, prior, &declared, &originals, &guarded)?;
        let mut capture = Capture {
            context,
            transport,
            checkpoint: &guarded,
            directory: &directory,
            evidence,
            artifacts,
            stage: "inputs",
            source: Some(source),
            require_fresh: false,
            prefix: Some(Responses {
                binding: current.clone(),
                values: prior.opening().clone(),
            }),
            resuming: Some(Before {
                round: prior.round(),
                next_inventory,
            }),
        };
        capture.run()
    })();
    finish_capture(result, guarded(), prior.verify(context, source, verifier))
}

fn finish_capture(
    result: Result<Captured>,
    checked: Result<()>,
    original: Result<()>,
) -> Result<Captured> {
    let closing = match (checked, original) {
        (Ok(()), other) | (other, Ok(())) => other,
        (Err(check), Err(original)) => {
            Err(format!("{check}；原前缀完整收口也失败：{original}").into())
        }
    };
    match (result, closing) {
        (Ok(captured), Ok(())) => Ok(captured),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(original), Err(close)) => Err(Box::new(super::GuardFailure { original, close })),
    }
}

fn original_members(
    context: &StorageInputs<'_>,
    directory: &Path,
    declared: &[Value],
) -> Result<Originals> {
    let mut expected = BTreeMap::new();
    for row in declared {
        let path = Path::new(json_io::text(&row["path"], "原前缀文件")?);
        if path.parent() != Some(directory) {
            return Err("原前缀文件不属于明确平面目录".into());
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("原前缀文件名无效")?;
        let identity = row["identity"].as_array().ok_or("原前缀文件身份无效")?;
        if identity.len() != 2 || expected.contains_key(name) {
            return Err("原前缀文件身份或唯一名称无效".into());
        }
        expected.insert(
            name.to_owned(),
            (
                json!({"bytes":row["bytes"],"sha256":row["sha256"]}),
                (
                    identity[0].as_u64().ok_or("原前缀设备身份无效")?,
                    identity[1].as_u64().ok_or("原前缀文件身份无效")?,
                ),
            ),
        );
    }
    let original = Originals::read_members(context, directory, expected.len(), |name| {
        expected.contains_key(name)
    })?;
    if original.files != expected {
        return Err("原前缀完整成员、摘要或身份与接纳结果不同".into());
    }
    Ok(original)
}

fn copy_evidence(
    directory: &Path,
    prior: CapturedPrefix<'_>,
    declared: &[Value],
    originals: &Originals,
    checkpoint: &impl Fn() -> Result<()>,
) -> Result<(evidence::Evidence, BTreeMap<String, Value>, Option<String>)> {
    let mut evidence = evidence::Evidence::default();
    // 仅复制本地已核对字节。整批首尾核对来源，每份副本仍单独核对原件身份和摘要。
    for (name, expected) in &originals.files {
        if name == "failure.json" {
            continue;
        }
        let original = prior.directory().join(name);
        if regular_binding(&original)? != *expected {
            return Err("复制前原前缀文件发生变化".into());
        }
        let path = directory.join(name);
        let limit = expected.0["bytes"]
            .as_u64()
            .and_then(|bytes| bytes.checked_add(1))
            .ok_or("原前缀文件大小无效")?;
        let mut input = File::open(&original)?.take(limit);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let bytes = io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        drop(output);
        if Some(bytes) != expected.0["bytes"].as_u64()
            || evidence::descriptor(&path)? != expected.0
            || regular_binding(&original)? != *expected
        {
            return Err("原前缀复制品的字节、摘要或原身份不同".into());
        }
        evidence.track(directory, name)?;
    }
    let next = prior
        .next_inventory()
        .map(|value| json_io::text(&value["key"], "下一库存key").map(str::to_owned))
        .transpose()?;
    evidence.write(directory, "reused-prefix.json", &json!({
        "format_version":1,"kind":"source-inventory-reused-prefix","directory":prior.directory(),
        "binding_sha256":digest::plan_hash(prior.binding())?,"originals":declared,
        "completed_targets":prior.completed(),"next_inventory":next,
    }))?;
    let mut artifacts = BTreeMap::new();
    let round = prior.round();
    for key in round.raw.keys().map(String::as_str).chain(next.as_deref()) {
        let name = format!("before-target-{key}.json");
        artifacts.insert(name.clone(), evidence::descriptor(&directory.join(name))?);
    }
    evidence.files(directory)?;
    checkpoint()?;
    Ok((evidence, artifacts, next))
}
