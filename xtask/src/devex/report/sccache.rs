use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    path::Path,
};

use serde::Deserialize;

use crate::Result;

use super::{
    CacheState, DevexSuite, PairedArm, RunMetadata, SampleKind, SampleRecord, SampleStatus,
    SccacheDelta,
};
use crate::devex::memory::{MemoryMethod, MemoryReading, MemoryScope};

#[derive(Debug, Clone, Default, Deserialize)]
struct Counters {
    compile_requests: u64,
    cache_hits: CounterGroup,
    cache_misses: CounterGroup,
    #[serde(rename = "requests_not_cacheable")]
    not_cacheable: u64,
    not_cached: BTreeMap<String, u64>,
    cache_errors: CounterGroup,
    cache_timeouts: u64,
    cache_read_errors: u64,
    cache_write_errors: u64,
    dist_errors: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CounterGroup {
    counts: BTreeMap<String, u64>,
}

#[derive(Debug, Deserialize)]
struct StatsDocument {
    stats: Counters,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleStats {
    format_version: u8,
    run_id: String,
    sample: String,
    server_pid: u32,
    server_created_100ns: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    peak_bytes: Option<u64>,
    stats: StatsDocument,
}

pub(super) type SampleDaemons = BTreeSet<(u32, u64)>;

pub(super) struct Evidence {
    pub(super) delta: Option<SccacheDelta>,
    pub(super) daemons: Option<SampleDaemons>,
}

pub(super) fn read_delta(
    run_dir: &Path,
    metadata: &RunMetadata,
    records: &[SampleRecord],
) -> Result<Evidence> {
    let directory = run_dir.join("sccache-samples");
    let uses_sample_job = records
        .iter()
        .any(|record| record.memory.scope == MemoryScope::WindowsSccacheJob);
    if metadata.memory_scope != uses_sample_job.then_some(MemoryScope::WindowsSccacheJob) {
        return Err("sccache 统计与运行登记的 Windows Job 范围不一致".into());
    }
    check_evidence_mode(run_dir, &directory, uses_sample_job)?;
    if !uses_sample_job {
        return Ok(Evidence {
            delta: read_legacy_delta(run_dir, metadata.suite.uses_sccache())?,
            daemons: None,
        });
    }
    if metadata.suite != DevexSuite::RustSccache
        || metadata.variant != "migrate"
        || metadata.cache_state != CacheState::Warm
    {
        return Err("sccache 逐样本统计只适用于 Windows rust-sccache/migrate/warm".into());
    }
    let (delta, daemons) = read_sample_delta(&directory, records)?;
    Ok(Evidence {
        delta: Some(delta),
        daemons: Some(daemons),
    })
}

fn check_evidence_mode(run_dir: &Path, directory: &Path, uses_sample_job: bool) -> Result<()> {
    let sample_entry = match fs::symlink_metadata(directory) {
        Ok(entry) => Some(entry),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if !uses_sample_job && sample_entry.is_some() {
        return Err("sccache 逐样本统计缺少对应的 Windows Job 样本".into());
    }
    if uses_sample_job {
        for name in ["sccache-before.json", "sccache-after.json"] {
            match fs::symlink_metadata(run_dir.join(name)) {
                Ok(_) => return Err("sccache 逐样本统计与旧快照不能混用".into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if !sample_entry.is_some_and(|entry| entry.is_dir()) {
            return Err("sccache 缺少逐样本统计目录".into());
        }
    }
    Ok(())
}

fn read_sample_delta(
    directory: &Path,
    records: &[SampleRecord],
) -> Result<(SccacheDelta, SampleDaemons)> {
    let mut files = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(format!("sccache 统计目录含非文件项：{}", entry.path().display()).into());
        }
        files.insert(entry.file_name());
    }
    let mut daemons = BTreeSet::new();
    let mut total = delta(Counters::default(), Counters::default())?;
    for record in records {
        let label = sample_label(record)?;
        let name = format!("{label}.json");
        if !files.remove(OsStr::new(&name)) {
            return Err(format!("sccache 缺少逐样本统计或样本重复：{label}").into());
        }
        let document: SampleStats = serde_json::from_slice(&fs::read(directory.join(name))?)
            .map_err(|error| format!("sccache 样本 {label} 统计无效：{error}"))?;
        let daemon = bind_sample(&document, record, &label)?;
        if !daemons.insert(daemon) {
            return Err(format!("sccache 样本 {label} 重复使用 daemon 身份").into());
        }
        let sample = delta(Counters::default(), document.stats.stats)?;
        if record.kind == SampleKind::Measurement {
            add_measurement(&mut total, sample)?;
        }
    }
    if let Some(extra) = files.first() {
        return Err(format!("sccache 统计文件没有对应样本：{}", extra.to_string_lossy()).into());
    }
    total.hit_rate = hit_rate(total.cache_hits, total.cache_misses)?;
    Ok((total, daemons))
}

pub(super) fn validate_pair(
    (baseline, baseline_daemons): (&[SampleRecord], Option<&SampleDaemons>),
    (candidate, candidate_daemons): (&[SampleRecord], Option<&SampleDaemons>),
) -> Result<()> {
    let (baseline_daemons, candidate_daemons) = match (baseline_daemons, candidate_daemons) {
        (Some(baseline), Some(candidate)) => (baseline, candidate),
        (None, None) => return Ok(()),
        _ => return Err("sccache 两侧未使用相同的逐样本统计口径".into()),
    };
    for (arm, records) in [
        (PairedArm::Baseline, baseline),
        (PairedArm::Candidate, candidate),
    ] {
        let mut warmups = records
            .iter()
            .filter(|record| record.kind == SampleKind::Warmup);
        if !warmups
            .next()
            .is_some_and(|record| record.arm == Some(arm) && record.status == SampleStatus::Passed)
            || warmups.next().is_some()
        {
            return Err(format!("sccache {} 必须有且仅有一条通过的预热记录", arm.as_str()).into());
        }
    }
    if !baseline_daemons.is_disjoint(candidate_daemons) {
        return Err("sccache 两侧重复使用同一个 daemon 身份".into());
    }
    Ok(())
}

fn sample_label(record: &SampleRecord) -> Result<String> {
    match (record.kind, record.arm, record.pair, record.order) {
        (SampleKind::Warmup, _, None, None) if record.sequence == 0 => Ok("warmup".to_owned()),
        (SampleKind::Measurement, None, None, None) if record.sequence > 0 => {
            Ok(format!("sample-{:03}", record.sequence))
        }
        (SampleKind::Measurement, Some(arm), Some(pair), Some(order))
            if pair > 0 && pair == record.sequence && order > 0 =>
        {
            Ok(format!("{}-pair-{pair:03}-order-{order:03}", arm.as_str()))
        }
        _ => Err("sccache 逐样本统计无法识别样本标签".into()),
    }
}

fn bind_sample(document: &SampleStats, record: &SampleRecord, label: &str) -> Result<(u32, u64)> {
    let [reading] = record.memory.steps.as_slice() else {
        return Err(format!("sccache 样本 {label} 必须对应一项 Job 峰值证据").into());
    };
    let peak = match reading {
        MemoryReading::Measured { peak_bytes } => Some(*peak_bytes),
        MemoryReading::Unavailable { .. } => None,
    };
    if document.format_version != 1
        || document.run_id != record.run_id
        || document.sample != label
        || record.memory.method != MemoryMethod::WindowsJobCommit
        || record.memory.scope != MemoryScope::WindowsSccacheJob
        || document.peak_bytes != peak
        || (record.status == SampleStatus::Passed) != (record.exit_code == Some(0))
    {
        return Err(format!("sccache 统计与样本 {label} 的归属、结果或峰值不匹配").into());
    }
    let created = &document.server_created_100ns;
    if document.server_pid == 0 || !created.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("sccache 样本 {label} 的 daemon 身份无效").into());
    }
    let created = created
        .parse::<u64>()
        .ok()
        .filter(|created| *created != 0)
        .ok_or_else(|| format!("sccache 样本 {label} 的 daemon 创建时刻无效"))?;
    Ok((document.server_pid, created))
}

fn add_measurement(total: &mut SccacheDelta, sample: SccacheDelta) -> Result<()> {
    total.compile_requests = checked_sum([total.compile_requests, sample.compile_requests])?;
    total.cache_hits = checked_sum([total.cache_hits, sample.cache_hits])?;
    total.cache_misses = checked_sum([total.cache_misses, sample.cache_misses])?;
    total.not_cacheable = checked_sum([total.not_cacheable, sample.not_cacheable])?;
    total.not_cacheable_control_probes = checked_sum([
        total.not_cacheable_control_probes,
        sample.not_cacheable_control_probes,
    ])?;
    total.not_cacheable_compilations = checked_sum([
        total.not_cacheable_compilations,
        sample.not_cacheable_compilations,
    ])?;
    total.cache_errors = checked_sum([total.cache_errors, sample.cache_errors])?;
    Ok(())
}

fn read_legacy_delta(run_dir: &Path, required: bool) -> Result<Option<SccacheDelta>> {
    let before_path = run_dir.join("sccache-before.json");
    let after_path = run_dir.join("sccache-after.json");
    if !before_path.is_file() && !after_path.is_file() {
        return if required {
            Err("sccache suite 缺少统计快照".into())
        } else {
            Ok(None)
        };
    }
    if !before_path.is_file() || !after_path.is_file() {
        return Err("sccache 统计快照不完整".into());
    }
    delta(
        parse(&fs::read(before_path)?)?,
        parse(&fs::read(after_path)?)?,
    )
    .map(Some)
}

fn parse(document: &[u8]) -> Result<Counters> {
    Ok(serde_json::from_slice::<StatsDocument>(document)?.stats)
}

fn delta(before: Counters, after: Counters) -> Result<SccacheDelta> {
    let cache_hits = group_delta(&before.cache_hits, &after.cache_hits, "cache_hits")?;
    let cache_misses = group_delta(&before.cache_misses, &after.cache_misses, "cache_misses")?;
    let hit_rate = hit_rate(cache_hits, cache_misses)?;
    let cache_errors = checked_sum([
        group_delta(&before.cache_errors, &after.cache_errors, "cache_errors")?,
        counter_delta(
            before.cache_timeouts,
            after.cache_timeouts,
            "cache_timeouts",
        )?,
        counter_delta(
            before.cache_read_errors,
            after.cache_read_errors,
            "cache_read_errors",
        )?,
        counter_delta(
            before.cache_write_errors,
            after.cache_write_errors,
            "cache_write_errors",
        )?,
        counter_delta(before.dist_errors, after.dist_errors, "dist_errors")?,
    ])?;
    let not_cacheable = counter_delta(
        before.not_cacheable,
        after.not_cacheable,
        "requests_not_cacheable",
    )?;
    let not_cached = counter_map_deltas(&before.not_cached, &after.not_cached, "not_cached")?;
    let categorized_not_cacheable = checked_sum(not_cached.values().copied())?;
    if categorized_not_cacheable != not_cacheable {
        return Err(format!(
            "sccache 不可缓存请求分类不一致：总数 {not_cacheable}，分类 {categorized_not_cacheable}"
        )
        .into());
    }
    let not_cacheable_control_probes = control_probe_count(&not_cached)?;
    Ok(SccacheDelta {
        compile_requests: counter_delta(
            before.compile_requests,
            after.compile_requests,
            "compile_requests",
        )?,
        cache_hits,
        cache_misses,
        not_cacheable,
        not_cacheable_control_probes,
        not_cacheable_compilations: not_cacheable
            .checked_sub(not_cacheable_control_probes)
            .ok_or("sccache 控制探测计数超过不可缓存请求")?,
        cache_errors,
        hit_rate,
    })
}

fn hit_rate(hits: u64, misses: u64) -> Result<Option<f64>> {
    let cacheable = hits
        .checked_add(misses)
        .ok_or("sccache 可缓存请求计数溢出")?;
    Ok((cacheable > 0).then(|| hits as f64 / cacheable as f64))
}

fn counter_delta(before: u64, after: u64, name: &str) -> Result<u64> {
    after.checked_sub(before).ok_or_else(|| {
        format!("sccache 计数器 `{name}` 回退：before={before}，after={after}").into()
    })
}

fn group_delta(before: &CounterGroup, after: &CounterGroup, name: &str) -> Result<u64> {
    checked_sum(group_deltas(before, after, name)?.into_values())
}

fn group_deltas(
    before: &CounterGroup,
    after: &CounterGroup,
    name: &str,
) -> Result<BTreeMap<String, u64>> {
    counter_map_deltas(&before.counts, &after.counts, name)
}

fn counter_map_deltas(
    before: &BTreeMap<String, u64>,
    after: &BTreeMap<String, u64>,
    name: &str,
) -> Result<BTreeMap<String, u64>> {
    let mut deltas = BTreeMap::new();
    for (category, before_value) in before {
        let after_value = after.get(category).copied().unwrap_or(0);
        let value = counter_delta(
            *before_value,
            after_value,
            &format!("{name}.counts.{category}"),
        )?;
        deltas.insert(category.clone(), value);
    }
    for (category, after_value) in after {
        if !before.contains_key(category) {
            deltas.insert(category.clone(), *after_value);
        }
    }
    Ok(deltas)
}

fn control_probe_count(not_cached: &BTreeMap<String, u64>) -> Result<u64> {
    checked_sum(
        ["-", "missing input"]
            .into_iter()
            .map(|reason| not_cached.get(reason).copied().unwrap_or(0)),
    )
}

fn checked_sum(values: impl IntoIterator<Item = u64>) -> Result<u64> {
    values.into_iter().try_fold(0_u64, |total, value| {
        total
            .checked_add(value)
            .ok_or_else(|| "sccache 错误计数增量溢出".into())
    })
}

#[cfg(test)]
#[path = "../../../tests/internal/devex_sccache_samples.rs"]
mod tests;
