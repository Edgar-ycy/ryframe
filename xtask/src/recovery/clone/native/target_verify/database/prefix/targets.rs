//! 只读识别开场八项及连续完整目标；不向现用控制器或新目录授予接管资格。
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::super::Round;
use super::{
    KEYS, Originals, SourceBinding, SourcePrefixVerifier, StorageInputs, binding, common, evidence,
    expected_commands, json_io, model, record_name, round, sealed_response, validate_response,
};
use crate::{Result, cli::CloneSide};

const OPENING_MEMBERS: usize = KEYS.len() * 2 * 3 + 2;
const TARGET_MEMBERS: usize = 5;

// 先按唯一证据形状分派，完整身份、摘要和内容仍由选定的 intake 核对。
pub(super) fn next_inventory_is_open(directory: &Path) -> Result<bool> {
    let maximum = OPENING_MEMBERS + KEYS.len() * TARGET_MEMBERS;
    let count = fs::read_dir(directory)?
        .take(maximum + 1)
        .collect::<std::io::Result<Vec<_>>>()?
        .len();
    if !(OPENING_MEMBERS + TARGET_MEMBERS..=maximum).contains(&count) {
        return Err("原数据库前像未形成受支持的完整前缀".into());
    }
    match (count - OPENING_MEMBERS) % TARGET_MEMBERS {
        0 => Ok(false),
        2 => Ok(true),
        _ => Err("原数据库前像有未封口或未知证据，禁止接续".into()),
    }
}

#[derive(PartialEq)]
pub(crate) struct FailedTargets {
    pub(crate) binding: Value,
    pub(crate) failure: Value,
    pub(crate) directory: PathBuf,
    pub(crate) completed_targets: usize,
    opening: BTreeMap<(String, String), String>,
    round: Round,
    originals: Originals,
}

impl FailedTargets {
    /// 相同 target/check 的重复归属均已独立封口；不按随机名称标注其执行时序。
    pub(crate) fn initial_responses(&self) -> &BTreeMap<(String, String), String> {
        &self.opening
    }

    pub(crate) fn raw(&self) -> &BTreeMap<String, Value> {
        &self.round.raw
    }

    pub(crate) fn observations(&self) -> &BTreeMap<String, Value> {
        &self.round.observations
    }

    pub(crate) fn original_files(&self) -> Vec<Value> {
        self.originals
            .files
            .iter()
            .map(|(name, (binding, identity))| {
                json!({"path":self.directory.join(name),"bytes":binding["bytes"],
                "sha256":binding["sha256"],"identity":[identity.0,identity.1]})
            })
            .collect()
    }

    pub(crate) fn verify(
        &self,
        context: &StorageInputs<'_>,
        source: &SourceBinding<'_>,
        verifier: &dyn SourcePrefixVerifier,
    ) -> Result<()> {
        if inspect_failed_targets(context, &self.directory, source, verifier)? != *self {
            return Err("原数据库完整目标前缀、失败或输入身份发生变化".into());
        }
        Ok(())
    }
}

/// 下一库存独立于已封口目标；开场响应不能替代下一库存之后的归属封口。
#[derive(PartialEq)]
pub(crate) struct FailedNextInventory {
    pub(crate) binding: Value,
    pub(crate) failure: Value,
    pub(crate) directory: PathBuf,
    pub(crate) completed_targets: usize,
    pub(crate) next_inventory: Value,
    opening: BTreeMap<(String, String), String>,
    round: Round,
    originals: Originals,
}

impl FailedNextInventory {
    pub(crate) fn initial_responses(&self) -> &BTreeMap<(String, String), String> {
        &self.opening
    }

    pub(crate) fn raw(&self) -> &BTreeMap<String, Value> {
        &self.round.raw
    }

    pub(crate) fn observations(&self) -> &BTreeMap<String, Value> {
        &self.round.observations
    }

    pub(crate) fn original_files(&self) -> Vec<Value> {
        self.originals
            .files
            .iter()
            .map(|(name, (binding, identity))| {
                json!({"path":self.directory.join(name),"bytes":binding["bytes"],
                "sha256":binding["sha256"],"identity":[identity.0,identity.1]})
            })
            .collect()
    }

    pub(crate) fn verify(
        &self,
        context: &StorageInputs<'_>,
        source: &SourceBinding<'_>,
        verifier: &dyn SourcePrefixVerifier,
    ) -> Result<()> {
        if inspect_failed_next_inventory(context, &self.directory, source, verifier)? != *self {
            return Err("原数据库未封口库存、已封口前缀或输入身份发生变化".into());
        }
        Ok(())
    }
}

/// 调用方须全程保护原件，并由 verifier 核验同代父授权；本入口不取得锁或授予续写资格。
pub(crate) fn inspect_failed_targets(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<FailedTargets> {
    inspect(context, directory, source, verifier, false).map(|(prefix, _)| prefix)
}

/// 下一目标仅有成功库存，不证明其库存后的归属已经封口；本入口不授予续写资格。
pub(crate) fn inspect_failed_next_inventory(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
) -> Result<FailedNextInventory> {
    let (prefix, next_inventory) = inspect(context, directory, source, verifier, true)?;
    Ok(FailedNextInventory {
        binding: prefix.binding,
        failure: prefix.failure,
        directory: prefix.directory,
        completed_targets: prefix.completed_targets,
        next_inventory: next_inventory.ok_or("未封口库存缺少下一目标")?,
        opening: prefix.opening,
        round: prefix.round,
        originals: prefix.originals,
    })
}

fn inspect(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    verifier: &dyn SourcePrefixVerifier,
    next: bool,
) -> Result<(FailedTargets, Option<Value>)> {
    if !matches!(source.side, CloneSide::Source) {
        return Err("完整目标前缀只接收原来源采集".into());
    }
    let current = binding::capture_source(context, source)?;
    verifier.verify(directory, &current)?;
    let (originals, completed_targets) = read_originals(context, directory, next)?;
    if json_io::read(&directory.join("binding-before.json"))? != current {
        return Err("完整目标前缀与当前来源绑定不同".into());
    }
    let failed = directory.join("failure.json");
    if json_io::read(&failed)?
        != json!({"format_version":1,"status":"side_inventory_failed",
        "stage":"inventory_before","error_type":"RustError","remote_writes":0,
        "target_ready":false,"clone_verified":false})
    {
        return Err("完整目标前缀只接受精确的inventory_before/RustError失败".into());
    }
    let mut used = BTreeMap::from([
        ("binding-before.json".to_owned(), ()),
        ("failure.json".to_owned(), ()),
    ]);
    let opening = read_commands(
        context,
        directory,
        source,
        &originals,
        completed_targets,
        next,
        &mut used,
    )?;
    let round = read_targets(context, directory, &opening, completed_targets, &mut used)?;
    let next_inventory = next
        .then(|| read_next_inventory(context, directory, &opening, &round, &originals, &mut used))
        .transpose()?;
    if used.keys().ne(originals.files.keys()) {
        return Err("完整目标前缀存在未知、后目标或未配套尾部".into());
    }
    let failure = common::binding(&failed)?;
    if binding::capture_source(context, source)? != current {
        return Err("完整目标前缀读取期间来源绑定变化".into());
    }
    verifier.verify(directory, &current)?;
    let repeated = read_originals(context, directory, next)?;
    if repeated.0 != originals || repeated.1 != completed_targets {
        return Err("完整目标前缀读取期间原件身份、摘要或集合变化".into());
    }
    Ok((
        FailedTargets {
            binding: current,
            failure,
            directory: directory.to_path_buf(),
            completed_targets,
            opening,
            round,
            originals,
        },
        next_inventory,
    ))
}

fn read_originals(
    context: &StorageInputs<'_>,
    directory: &Path,
    next: bool,
) -> Result<(Originals, usize)> {
    let maximum = OPENING_MEMBERS + KEYS.len() * TARGET_MEMBERS;
    let originals = Originals::read_members(context, directory, maximum, |name| {
        matches!(name, "binding-before.json" | "failure.json")
            || record_name(name)
            || KEYS
                .iter()
                .any(|(key, _, _)| name == format!("before-target-{key}.json"))
    })?;
    let mut completed = 0;
    for (index, (key, _, _)) in KEYS.iter().enumerate() {
        if originals
            .files
            .contains_key(&format!("before-target-{key}.json"))
        {
            if index != completed {
                return Err("完整目标前缀不能跳过前目标或推断随机名称顺序".into());
            }
            completed += 1;
        }
    }
    if next {
        completed = completed
            .checked_sub(1)
            .ok_or("未封口库存缺少紧邻的下一目标")?;
    }
    if completed == 0
        || next && completed >= KEYS.len()
        || originals.files.len()
            != OPENING_MEMBERS + TARGET_MEMBERS * completed + usize::from(next) * 2
    {
        return Err(if next {
            "下一库存必须恰有开场八项、1至3个封口目标及紧邻库存两件，无归属尾部"
        } else {
            "完整目标前缀必须恰有开场八项及1至4个封口目标，无其他尾部"
        }
        .into());
    }
    Ok((originals, completed))
}

fn read_commands(
    context: &StorageInputs<'_>,
    directory: &Path,
    source: &SourceBinding<'_>,
    originals: &Originals,
    completed: usize,
    next: bool,
    used: &mut BTreeMap<String, ()>,
) -> Result<BTreeMap<(String, String), String>> {
    let expected = expected_commands(context)?;
    let inventories = KEYS
        .iter()
        .take(completed + usize::from(next))
        .map(|(key, _, _)| {
            evidence::inventory_command(
                context,
                &directory.join(format!("before-target-{key}.json")),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let secrets = evidence::secrets(context, source.configuration, source.side)?;
    let mut queries = [0; 8];
    let mut inventory_counts = vec![0; inventories.len()];
    let mut opening = BTreeMap::new();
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
            queries[index] += 1;
            let key = (
                json_io::text(&database["key"], "完整目标key")?.to_owned(),
                check.clone(),
            );
            opening.entry(key).or_insert(response);
        } else {
            let index = inventories
                .iter()
                .position(|argv| command["command"] == json!(argv))
                .ok_or("完整目标前缀命令不属于固定开场或已完成目标")?;
            round::validate_inventory(&command)?;
            inventory_counts[index] += 1;
        }
        used.insert(name.clone(), ());
    }
    if queries
        .iter()
        .enumerate()
        .any(|(index, count)| *count != 1 + usize::from(index / 2 < completed && index % 2 == 1))
        || inventory_counts.iter().any(|count| *count != 1)
    {
        return Err("完整目标前缀缺少开场八项、目标库存或匹配封口归属，或存在重复".into());
    }
    Ok(opening)
}

fn read_targets(
    context: &StorageInputs<'_>,
    directory: &Path,
    opening: &BTreeMap<(String, String), String>,
    completed: usize,
    used: &mut BTreeMap<String, ()>,
) -> Result<Round> {
    let databases = model::databases(context)?;
    let backend = context.execution_backend()?;
    let mut round = Round {
        raw: BTreeMap::new(),
        observations: BTreeMap::new(),
    };
    let mut schemas = None;
    for (key, _, _) in KEYS.into_iter().take(completed) {
        let name = format!("before-target-{key}.json");
        let raw = json_io::read(&directory.join(&name))?;
        let response = opening
            .get(&(key.into(), "ownership".into()))
            .ok_or("完整目标缺少已核验归属")?;
        let owners = model::owners(response)?;
        let observed = model::observation(
            &backend,
            &raw,
            &databases[key],
            context.target_scope()?,
            &owners,
        )?;
        let fingerprints = model::fingerprints(&raw)?;
        if schemas.as_ref().is_some_and(|value| *value != fingerprints) {
            return Err("完整目标前缀来自不同编译schema".into());
        }
        schemas = Some(fingerprints);
        used.insert(name, ());
        round.raw.insert(key.into(), raw);
        round.observations.insert(key.into(), observed);
    }
    Ok(round)
}

fn read_next_inventory(
    context: &StorageInputs<'_>,
    directory: &Path,
    opening: &BTreeMap<(String, String), String>,
    sealed: &Round,
    originals: &Originals,
    used: &mut BTreeMap<String, ()>,
) -> Result<Value> {
    let (key, _, _) = KEYS
        .get(sealed.raw.len())
        .ok_or("未封口库存不是紧邻的下一目标")?;
    let name = format!("before-target-{key}.json");
    let path = directory.join(&name);
    let raw = json_io::read(&path)?;
    let response = opening
        .get(&((*key).into(), "ownership".into()))
        .ok_or("未封口库存缺少已验证的开场归属")?;
    // 开场归属仅用于验证库存结构，不能代替该库存之后的独立归属核验。
    let observed = model::observation(
        &context.execution_backend()?,
        &raw,
        &model::databases(context)?[*key],
        context.target_scope()?,
        &model::owners(response)?,
    )?;
    let first = sealed
        .raw
        .values()
        .next()
        .ok_or("未封口库存缺少已封口前缀")?;
    if model::fingerprints(&raw)? != model::fingerprints(first)? {
        return Err("未封口库存与已封口目标来自不同编译schema".into());
    }
    let expected = evidence::inventory_command(context, &path)?;
    let mut command = None;
    for name in originals
        .files
        .keys()
        .filter(|name| name.starts_with("command-"))
    {
        let path = directory.join(name);
        if json_io::read(&path)?["command"] == json!(expected) {
            command = Some(common::binding(&path)?);
        }
    }
    used.insert(name, ());
    Ok(
        json!({"key":key,"raw":raw,"raw_file":common::binding(&path)?,
        "command":command.ok_or("未封口库存缺少精确成功命令")?,
        "observation":observed,"ownership_sealed":false}),
    )
}
