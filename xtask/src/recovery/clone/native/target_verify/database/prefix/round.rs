//! 核验首轮库存命令，供测试验证已完成首轮但没有后轮尾部的原始库存。
#[cfg(test)]
use std::{collections::BTreeMap, path::Path};

use serde_json::Value;
#[cfg(test)]
use serde_json::json;

#[cfg(test)]
use super::super::Round;
use super::json_io;
#[cfg(test)]
use super::{
    KEYS, Originals, SourceBinding, SourcePrefixVerifier, StorageInputs, binding, common, evidence,
    expected_commands, model, record_name, sealed_response, validate_response,
};
use crate::Result;
#[cfg(test)]
use crate::cli::CloneSide;

#[cfg(test)]
const MEMBERS: usize = KEYS.len() * (5 * 3 + 2) + 2;

#[cfg(test)]
#[derive(PartialEq)]
pub(crate) struct FailedRound {
    pub(crate) binding: Value,
    pub(crate) failure: Value,
    directory: std::path::PathBuf,
    originals: Originals,
    round: Round,
}

#[cfg(test)]
impl FailedRound {
    pub(crate) fn raw(&self) -> &BTreeMap<String, Value> {
        &self.round.raw
    }

    pub(crate) fn observations(&self) -> &BTreeMap<String, Value> {
        &self.round.observations
    }

    pub(crate) fn verify(
        &self,
        context: &StorageInputs<'_>,
        source: &SourceBinding<'_>,
        verifier: &dyn SourcePrefixVerifier,
    ) -> Result<()> {
        if inspect_failed_round(context, &self.directory, source, verifier)? != *self {
            return Err("数据库原首轮库存、失败收据或身份变化".into());
        }
        Ok(())
    }
}

/// 不执行命令、不授予续写资格；调用方须保持同代授权和完整原件保护。
#[cfg(test)]
pub(crate) fn inspect_failed_round(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<FailedRound> {
    if !matches!(source.side, CloneSide::Source) {
        return Err("数据库失败首轮只接收原来源采集".into());
    }
    let current = binding::capture_source(context, source)?;
    verifier.verify(directory, &current)?;
    let originals = read_originals(context, directory)?;
    if json_io::read(&directory.join("binding-before.json"))? != current {
        return Err("数据库失败首轮与当前来源绑定不同".into());
    }
    let path = directory.join("failure.json");
    if json_io::read(&path)?
        != json!({"format_version":1,"status":"side_inventory_failed",
        "stage":"inventory_after","error_type":"RustError","remote_writes":0,
        "target_ready":false,"clone_verified":false})
    {
        return Err("数据库失败首轮必须是后轮开场的精确RustError".into());
    }
    let round = read_round(context, directory, source, &originals)?;
    let failure = common::binding(&path)?;
    if binding::capture_source(context, source)? != current {
        return Err("数据库失败首轮接纳期间来源绑定变化".into());
    }
    verifier.verify(directory, &current)?;
    if read_originals(context, directory)? != originals {
        return Err("数据库失败首轮成员集合或身份变化".into());
    }
    Ok(FailedRound {
        binding: current,
        failure,
        directory: directory.to_path_buf(),
        originals,
        round,
    })
}

#[cfg(test)]
fn read_originals(context: &StorageInputs<'_>, directory: &Path) -> Result<Originals> {
    let originals = Originals::read_members(context, directory, MEMBERS, |name| {
        matches!(name, "binding-before.json" | "failure.json")
            || record_name(name)
            || KEYS
                .iter()
                .any(|(key, _, _)| name == format!("before-target-{key}.json"))
    })?;
    if originals.files.len() != MEMBERS {
        return Err("数据库失败首轮必须恰好保留70份完整原件且没有后轮尾部".into());
    }
    Ok(originals)
}

#[cfg(test)]
fn read_round(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    originals: &Originals,
) -> Result<Round> {
    let mut used = BTreeMap::from([
        ("binding-before.json".to_owned(), ()),
        ("failure.json".to_owned(), ()),
    ]);
    let owners = read_commands(context, directory, source, originals, &mut used)?;
    let databases = model::databases(context)?;
    let backend = context.execution_backend()?;
    let mut round = Round {
        raw: BTreeMap::new(),
        observations: BTreeMap::new(),
    };
    let mut schemas = None;
    for (key, _, _) in KEYS {
        let name = format!("before-target-{key}.json");
        let raw = json_io::read(&directory.join(&name))?;
        let ownership = owners.get(key).ok_or("数据库失败首轮缺少真实归属结果")?;
        let observed = model::observation(
            &backend,
            &raw,
            &databases[key],
            context.target_scope()?,
            ownership,
        )?;
        let fingerprints = model::fingerprints(&raw)?;
        if schemas.as_ref().is_some_and(|value| *value != fingerprints) {
            return Err("数据库失败首轮四目标来自不同编译schema".into());
        }
        schemas = Some(fingerprints);
        used.insert(name, ());
        round.raw.insert(key.into(), raw);
        round.observations.insert(key.into(), observed);
    }
    if used.keys().ne(originals.files.keys()) {
        return Err("数据库失败首轮包含未配套、重复或未知原件".into());
    }
    Ok(round)
}

#[cfg(test)]
fn read_commands(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    originals: &Originals,
    used: &mut BTreeMap<String, ()>,
) -> Result<BTreeMap<String, Vec<Value>>> {
    let expected = expected_commands(context)?;
    let inventories = KEYS
        .iter()
        .map(|(key, _, _)| {
            evidence::inventory_command(
                context,
                &directory.join(format!("before-target-{key}.json")),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let secrets = evidence::secrets(context, source.configuration, source.side)?;
    let mut counts = [0; 8];
    let mut inventory_counts = [0; 4];
    let mut owners = BTreeMap::new();
    for name in originals
        .files
        .keys()
        .filter(|name| name.starts_with("command-"))
    {
        let command = json_io::read(&directory.join(name))?;
        if let Some(index) = expected
            .iter()
            .position(|(_, _, argv)| command["command"] == json!(argv))
        {
            let (database, check, _) = &expected[index];
            let (response, _) =
                sealed_response(directory, &command, database, check, &secrets, used, false)?;
            validate_response(context, database, check, &response)?;
            counts[index] += 1;
            if check == "ownership" {
                let key = json_io::text(&database["key"], "首轮归属目标")?;
                let rows = model::owners(&response)?;
                if owners.get(key).is_some_and(|previous| *previous != rows) {
                    return Err("数据库失败首轮同目标归属结果不同".into());
                }
                owners.insert(key.to_owned(), rows);
            }
        } else {
            let index = inventories
                .iter()
                .position(|argv| command["command"] == json!(argv))
                .ok_or("数据库失败首轮命令不是原四库核验或库存")?;
            validate_inventory(&command)?;
            inventory_counts[index] += 1;
        }
        used.insert(name.clone(), ());
    }
    if expected
        .iter()
        .enumerate()
        .any(|(index, (_, check, _))| counts[index] != if check == "identity" { 2 } else { 3 })
        || inventory_counts != [1; 4]
    {
        return Err("数据库失败首轮必须完整关联8身份、12归属和4库存命令".into());
    }
    Ok(owners)
}

pub(super) fn validate_inventory(command: &Value) -> Result<()> {
    json_io::exact(
        command,
        &[
            "command",
            "returncode",
            "error_type",
            "stdin",
            "stdout",
            "stderr",
        ],
        "数据库首轮库存命令",
    )?;
    if command["returncode"] != 0
        || !command["error_type"].is_null()
        || !command["stdin"].is_null()
        || command["stdout"].as_str().is_none()
        || command["stderr"] != ""
    {
        return Err("数据库失败首轮库存命令不是完整成功的只读执行".into());
    }
    Ok(())
}
