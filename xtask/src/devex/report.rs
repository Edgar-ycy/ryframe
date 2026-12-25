use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::{Result, devex::save_measurement::ReadyKind, utc_timestamp::rfc3339_order_key};

use super::{
    metadata::{RunMetadata, SourceFingerprints},
    model::{
        BaselineContract, BaselineProvenance, CacheState, DevexSuite, PairedArm, PairingMetadata,
    },
};

#[path = "report/acceptance.rs"]
mod acceptance;
#[path = "report/baseline_contract.rs"]
mod baseline_contract;
#[path = "report/comparability.rs"]
mod comparability;

use comparability::ensure_comparable;
pub(super) use comparability::ensure_compile_surface;
#[path = "report/markdown.rs"]
mod markdown;
#[path = "report/sccache.rs"]
mod sccache;
#[path = "report/validation.rs"]
mod validation;

#[allow(unused_imports)]
pub(crate) use acceptance::checks as comparison_checks;
pub(crate) use acceptance::duration_acceptance;
use validation::{validate_execution_contract, validate_samples};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum SampleKind {
    Warmup,
    Measurement,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum SampleStatus {
    Passed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceGateDecisionEvidence {
    pub(crate) format_version: u16,
    pub(crate) recognized: bool,
    pub(crate) mode: String,
    pub(crate) fallback: Option<String>,
    pub(crate) steps: Vec<String>,
    pub(crate) artifact_sha256: String,
}

impl ResourceGateDecisionEvidence {
    pub(super) fn matches_plan(&self, steps: &[String]) -> bool {
        self.is_targeted() && self.steps == steps
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.is_targeted()
            || (self.format_version == 1
                && self.mode == "full"
                && self
                    .fallback
                    .as_ref()
                    .is_some_and(|reason| !reason.trim().is_empty())
                && !self.steps.is_empty()
                && self.steps.iter().all(|step| !step.trim().is_empty())
                && valid_sha256(&self.artifact_sha256))
    }

    pub(crate) fn is_targeted(&self) -> bool {
        self.format_version == 1
            && self.recognized
            && self.mode == "targeted"
            && self.fallback.is_none()
            && !self.steps.is_empty()
            && self.steps.iter().all(|step| !step.trim().is_empty())
            && valid_sha256(&self.artifact_sha256)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct SampleRecord {
    pub(super) memory: super::memory::MemoryEvidence,
    #[serde(default)]
    pub(super) runtime: Option<super::runtime::RuntimeEvidence>,
    pub(super) schema_version: u8,
    pub(super) run_id: String,
    pub(super) sequence: usize,
    pub(super) kind: SampleKind,
    pub(super) cache_state: CacheState,
    pub(super) started_at: String,
    pub(super) duration_ms: f64,
    #[serde(default)]
    pub(super) cargo_invocations: Option<usize>,
    #[serde(default)]
    pub(super) ready_kind: Option<ReadyKind>,
    pub(super) status: SampleStatus,
    pub(super) exit_code: Option<i32>,
    pub(super) target_directory: String,
    #[serde(default)]
    pub(super) arm: Option<PairedArm>,
    #[serde(default)]
    pub(super) pair: Option<usize>,
    #[serde(default)]
    pub(super) order: Option<usize>,
    #[serde(default)]
    pub(super) source_fingerprints: Option<SourceFingerprints>,
    #[serde(default)]
    pub(super) resource_gate_decision: Option<ResourceGateDecisionEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct RunSummary {
    pub(crate) memory: Option<super::memory::MemorySummary>,
    #[serde(default)]
    pub(crate) runtime: Option<super::runtime::RuntimeSummary>,
    pub(crate) schema_version: u8,
    pub(crate) run_id: String,
    pub(crate) suite: DevexSuite,
    pub(crate) variant: String,
    pub(crate) cache_state: CacheState,
    pub(crate) compile_surface_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) common_toolchain: Option<super::common_toolchain::CommonToolchain>,
    pub(crate) input_fingerprint: String,
    pub(crate) requested_runs: usize,
    pub(crate) samples: usize,
    pub(crate) passed: usize,
    pub(crate) failed: usize,
    pub(crate) duration_ms: Option<Distribution>,
    #[serde(default)]
    pub(crate) sccache_version: Option<String>,
    pub(crate) sccache: Option<SccacheDelta>,
    #[serde(default)]
    pub(crate) resource_gate_targeted_decisions: usize,
    #[serde(default)]
    pub(crate) pairing: Option<PairingMetadata>,
    #[serde(default)]
    pub(crate) source_fingerprints: SourceFingerprints,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Distribution {
    pub(crate) min: f64,
    pub(crate) p50: f64,
    pub(crate) p95: f64,
    pub(crate) p99: f64,
    pub(crate) max: f64,
    pub(crate) mean: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct SccacheDelta {
    pub(crate) compile_requests: u64,
    pub(crate) cache_hits: u64,
    pub(crate) cache_misses: u64,
    /// sccache 原始 `requests_not_cacheable` 计数，包含 Cargo 的编译器探测。
    pub(crate) not_cacheable: u64,
    /// `-` 与 `missing input` 探测请求，不属于实际编译。
    pub(crate) not_cacheable_control_probes: u64,
    /// 去除控制探测后的实际不可缓存编译请求。
    pub(crate) not_cacheable_compilations: u64,
    pub(crate) cache_errors: u64,
    pub(crate) hit_rate: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ComparisonReport<'a> {
    schema_version: u8,
    comparison_id: &'a str,
    suite: DevexSuite,
    variant: &'a str,
    cache_state: CacheState,
    compile_surface_fingerprint: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    common_toolchain: Option<&'a super::common_toolchain::CommonToolchain>,
    baseline_run: &'a str,
    candidate_run: &'a str,
    baseline_input_fingerprint: &'a str,
    candidate_input_fingerprint: &'a str,
    baseline_duration_ms: &'a Distribution,
    candidate_duration_ms: &'a Distribution,
    baseline_memory: &'a Option<super::memory::MemorySummary>,
    candidate_memory: &'a Option<super::memory::MemorySummary>,
    baseline_resource_gate_targeted_decisions: usize,
    candidate_resource_gate_targeted_decisions: usize,
    baseline_contract: Option<BaselineContract>,
    baseline_provenance: Option<&'a BaselineProvenance>,
    checks: &'a [acceptance::ComparisonCheck],
    passed: bool,
}

pub(super) fn write_metadata(run_dir: &Path, metadata: &RunMetadata) -> Result<()> {
    write_json(run_dir.join("metadata.json"), metadata)
}

pub(super) fn append_sample(run_dir: &Path, sample: &SampleRecord) -> Result<()> {
    let path = run_dir.join("samples.jsonl");
    let mut output = OpenOptions::new().create(true).append(true).open(&path)?;
    serde_json::to_writer(&mut output, sample)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

pub(crate) fn summarize(run_dir: &Path) -> Result<RunSummary> {
    summarize_with_evidence(run_dir).map(|(summary, _, _)| summary)
}

/// 仅单侧运行的正常终点要求完整序列。中断后的诊断汇总仍保留原始部分记录。
pub(crate) fn completed_runtime(
    run_dir: &Path,
    suite: DevexSuite,
    variant: &str,
    cache: CacheState,
    runs: usize,
) -> Result<RunSummary> {
    let (summary, records, _) = summarize_with_evidence(run_dir)?;
    let warm = usize::from(cache == CacheState::Warm);
    if !suite.is_runtime()
        || summary.suite != suite
        || summary.variant != variant
        || summary.cache_state != cache
        || summary.pairing.is_some()
        || summary.requested_runs != runs
        || summary.passed != runs
        || !(suite.minimum_runs(variant)..=50).contains(&runs)
        || records.len() != runs + warm
    {
        return Err("单侧运行时样本数、预热数或运行契约不一致".into());
    }
    for (index, row) in records.iter().enumerate() {
        let (sequence, kind, label) = if index < warm {
            (0, SampleKind::Warmup, "warmup".to_owned())
        } else {
            let sequence = index + 1 - warm;
            (
                sequence,
                SampleKind::Measurement,
                format!("sample-{sequence:03}"),
            )
        };
        if row.sequence != sequence
            || row.kind != kind
            || row.status != SampleStatus::Passed
            || row.exit_code != Some(0)
            || row.arm.is_some()
            || row.pair.is_some()
            || row.order.is_some()
        {
            return Err(format!("单侧运行时 {label} 顺序或完成状态不一致").into());
        }
        let target = super::support::sample_target(run_dir, suite, cache, sequence);
        let original = super::runtime::read(
            &target,
            &label,
            suite,
            true,
            super::runtime::capacity(variant, false, kind == SampleKind::Measurement),
        )?;
        if original != row.runtime {
            return Err(format!("单侧运行时 {label} 与原始测量证据不一致").into());
        }
    }
    Ok(summary)
}

type SummaryEvidence = (
    RunSummary,
    Vec<SampleRecord>,
    Option<sccache::SampleDaemons>,
);

fn summarize_with_evidence(run_dir: &Path) -> Result<SummaryEvidence> {
    let metadata = read_metadata(run_dir)?;
    validate_execution_contract(&metadata)?;
    baseline_contract::validate_source_binding(&metadata)?;
    let records = read_samples(run_dir)?;
    validate_samples(&metadata, &records)?;
    let measurements = records
        .iter()
        .filter(|sample| sample.kind == SampleKind::Measurement)
        .collect::<Vec<_>>();
    let passed = measurements
        .iter()
        .filter(|sample| sample.status == SampleStatus::Passed)
        .count();
    let failed = measurements.len().saturating_sub(passed);
    let durations = measurements
        .iter()
        .filter(|sample| sample.status == SampleStatus::Passed)
        .map(|sample| sample.duration_ms)
        .collect::<Vec<_>>();
    let source_fingerprints = metadata.source_fingerprints();
    let pairing = metadata.pairing.clone();
    let sccache::Evidence {
        delta: sccache,
        daemons: sccache_daemons,
    } = sccache::read_delta(run_dir, &metadata, &records)?;
    let summary = RunSummary {
        memory: super::memory::summarize(&measurements)?,
        runtime: super::runtime::summarize(&measurements)?,
        schema_version: 1,
        run_id: metadata.run_id,
        suite: metadata.suite,
        variant: metadata.variant,
        cache_state: metadata.cache_state,
        compile_surface_fingerprint: metadata.compile_surface_fingerprint,
        common_toolchain: metadata.toolchain.common,
        input_fingerprint: metadata.input_fingerprint,
        requested_runs: metadata.requested_runs,
        samples: measurements.len(),
        passed,
        failed,
        duration_ms: distribution(&durations),
        sccache_version: metadata.toolchain.sccache,
        sccache,
        resource_gate_targeted_decisions: measurements
            .iter()
            .filter(|sample| {
                sample
                    .resource_gate_decision
                    .as_ref()
                    .is_some_and(ResourceGateDecisionEvidence::is_targeted)
            })
            .count(),
        pairing,
        source_fingerprints,
    };
    write_json(run_dir.join("summary.json"), &summary)?;
    fs::write(run_dir.join("summary.md"), markdown::render(&summary))?;
    Ok((summary, records, sccache_daemons))
}

pub(crate) fn compare(baseline_dir: &Path, candidate_dir: &Path) -> Result<String> {
    let (baseline, base_records, base_daemons) = summarize_with_evidence(baseline_dir)?;
    let (candidate, next_records, next_daemons) = summarize_with_evidence(candidate_dir)?;
    ensure_comparable(&baseline, &candidate, &base_records, &next_records)?;
    sccache::validate_pair(
        (&base_records, base_daemons.as_ref()),
        (&next_records, next_daemons.as_ref()),
    )?;
    let baseline_duration = baseline
        .duration_ms
        .as_ref()
        .ok_or("基线没有成功的测量样本")?;
    let candidate_duration = candidate
        .duration_ms
        .as_ref()
        .ok_or("候选没有成功的测量样本")?;
    let sccache_version = baseline
        .sccache_version
        .as_deref()
        .map_or_else(|| "n/a".to_owned(), ToOwned::to_owned);
    let checks = acceptance::checks(&baseline, &candidate, baseline_duration, candidate_duration)?;
    let mut document = markdown::render_comparison(
        &baseline,
        &candidate,
        baseline_duration,
        candidate_duration,
        &sccache_version,
        &checks,
    );
    let violations = checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| {
            format!(
                "- {}：{}（实测 {}）",
                check.name, check.requirement, check.observed
            )
        })
        .collect::<Vec<_>>();
    let passed = violations.is_empty();
    if !passed {
        document.push_str(&format!("\n## 未通过项\n\n{}\n", violations.join("\n")));
    }
    let pairing = baseline
        .pairing
        .as_ref()
        .expect("ensure_comparable 已校验 pairing");
    let report = ComparisonReport {
        schema_version: 1,
        comparison_id: &pairing.comparison_id,
        suite: baseline.suite,
        variant: &baseline.variant,
        cache_state: baseline.cache_state,
        compile_surface_fingerprint: &baseline.compile_surface_fingerprint,
        common_toolchain: baseline.common_toolchain.as_ref(),
        baseline_run: &baseline.run_id,
        candidate_run: &candidate.run_id,
        baseline_input_fingerprint: &baseline.input_fingerprint,
        candidate_input_fingerprint: &candidate.input_fingerprint,
        baseline_duration_ms: baseline_duration,
        candidate_duration_ms: candidate_duration,
        baseline_memory: &baseline.memory,
        candidate_memory: &candidate.memory,
        baseline_resource_gate_targeted_decisions: baseline.resource_gate_targeted_decisions,
        candidate_resource_gate_targeted_decisions: candidate.resource_gate_targeted_decisions,
        baseline_contract: pairing.baseline_contract,
        baseline_provenance: pairing.baseline_provenance.as_ref(),
        checks: &checks,
        passed,
    };
    fs::write(candidate_dir.join("comparison.md"), &document)?;
    write_json(candidate_dir.join("comparison.json"), &report)?;
    if passed {
        Ok(document)
    } else {
        Err(document.into())
    }
}

pub(crate) fn distribution(values: &[f64]) -> Option<Distribution> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let sum = sorted.iter().sum::<f64>();
    Some(Distribution {
        min: sorted[0],
        p50: nearest_rank(&sorted, 0.50),
        p95: nearest_rank(&sorted, 0.95),
        p99: nearest_rank(&sorted, 0.99),
        max: sorted[sorted.len() - 1],
        mean: sum / sorted.len() as f64,
    })
}

fn nearest_rank(sorted: &[f64], percentile: f64) -> f64 {
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn read_metadata(run_dir: &Path) -> Result<RunMetadata> {
    let path = run_dir.join("metadata.json");
    let metadata: RunMetadata = serde_json::from_slice(&fs::read(&path)?)?;
    if metadata.schema_version != 1 {
        return Err(format!(
            "不支持的 DevEx metadata schema：{}",
            metadata.schema_version
        )
        .into());
    }
    Ok(metadata)
}

fn read_samples(run_dir: &Path) -> Result<Vec<SampleRecord>> {
    let path = run_dir.join("samples.jsonl");
    let input = fs::File::open(&path)?;
    BufReader::new(input)
        .lines()
        .enumerate()
        .filter_map(|(index, line)| match line {
            Ok(line) if line.trim().is_empty() => None,
            line => Some((index, line)),
        })
        .map(|(index, line)| {
            let line = line?;
            serde_json::from_str(&line).map_err(|error| {
                format!(
                    "{} 第 {} 行不是有效样本：{error}",
                    path.display(),
                    index + 1
                )
                .into()
            })
        })
        .collect()
}

fn validate_paired_records(
    baseline: &RunSummary,
    candidate: &RunSummary,
    baseline_records: &[SampleRecord],
    candidate_records: &[SampleRecord],
) -> Result<()> {
    let baseline_pairing = baseline
        .pairing
        .as_ref()
        .ok_or("DevEx compare 只接受 paired runner 生成的基线")?;
    let candidate_pairing = candidate
        .pairing
        .as_ref()
        .ok_or("DevEx compare 只接受 paired runner 生成的候选")?;
    if baseline_pairing.comparison_id.trim().is_empty()
        || baseline_pairing.comparison_id != candidate_pairing.comparison_id
        || baseline_pairing.arm != PairedArm::Baseline
        || candidate_pairing.arm != PairedArm::Candidate
    {
        return Err("DevEx paired comparison id 或 arm 不匹配".into());
    }
    baseline_contract::validate(
        baseline,
        candidate,
        baseline_records,
        candidate_records,
        baseline_pairing,
        candidate_pairing,
    )?;
    validate_source_fingerprints(baseline)?;
    validate_source_fingerprints(candidate)?;
    let baseline_samples = measurement_samples(baseline_records);
    let candidate_samples = measurement_samples(candidate_records);
    for pair in 1..=baseline.requested_runs {
        validate_paired_sample(
            baseline_samples[pair - 1],
            baseline,
            PairedArm::Baseline,
            pair,
            paired_order(pair, PairedArm::Baseline),
        )?;
        validate_paired_sample(
            candidate_samples[pair - 1],
            candidate,
            PairedArm::Candidate,
            pair,
            paired_order(pair, PairedArm::Candidate),
        )?;
    }
    validate_timestamp_order(&baseline_samples, &candidate_samples)
}

fn validate_source_fingerprints(summary: &RunSummary) -> Result<()> {
    let frontend_required = summary
        .suite
        .definition(&summary.variant)
        .map_err(|error| format!("paired metadata 变体无效：{error}"))?
        .requires_frontend;
    if summary.source_fingerprints.backend.trim().is_empty()
        || (frontend_required
            && summary
                .source_fingerprints
                .frontend
                .as_deref()
                .is_none_or(|fingerprint| fingerprint.trim().is_empty()))
        || (summary.suite.is_runtime()
            && summary
                .source_fingerprints
                .runner_frontend
                .as_deref()
                .is_none_or(|fingerprint| fingerprint.trim().is_empty()))
    {
        return Err("DevEx paired 源码指纹缺失".into());
    }
    Ok(())
}

fn measurement_samples(records: &[SampleRecord]) -> Vec<&SampleRecord> {
    let mut samples = records
        .iter()
        .filter(|sample| sample.kind == SampleKind::Measurement)
        .collect::<Vec<_>>();
    samples.sort_by_key(|sample| sample.sequence);
    samples
}

fn validate_paired_sample(
    sample: &SampleRecord,
    summary: &RunSummary,
    arm: PairedArm,
    pair: usize,
    order: usize,
) -> Result<()> {
    if sample.sequence != pair
        || sample.arm != Some(arm)
        || sample.pair != Some(pair)
        || sample.order != Some(order)
        || sample.source_fingerprints.as_ref() != Some(&summary.source_fingerprints)
    {
        return Err(format!(
            "DevEx paired 样本审计字段不匹配：arm={} pair={pair} order={order}",
            arm.as_str()
        )
        .into());
    }
    Ok(())
}

fn paired_order(pair: usize, arm: PairedArm) -> usize {
    let first = pair * 2 - 1;
    match (pair % 2, arm) {
        (1, PairedArm::Baseline) | (0, PairedArm::Candidate) => first,
        _ => first + 1,
    }
}

fn validate_timestamp_order(baseline: &[&SampleRecord], candidate: &[&SampleRecord]) -> Result<()> {
    let mut ordered = baseline
        .iter()
        .chain(candidate)
        .copied()
        .collect::<Vec<_>>();
    ordered.sort_by_key(|sample| sample.order);
    let mut previous = None;
    for sample in ordered {
        let started = rfc3339_order_key(&sample.started_at)
            .map_err(|error| format!("paired 样本时间戳无效：{error}"))?;
        if previous.is_some_and(|previous| started < previous) {
            return Err("DevEx paired 样本时间戳与 ABBA order 不一致".into());
        }
        previous = Some(started);
    }
    Ok(())
}

fn ensure_complete(label: &str, summary: &RunSummary) -> Result<()> {
    if summary.samples != summary.requested_runs
        || summary.passed != summary.requested_runs
        || summary.failed != 0
    {
        return Err(format!(
            "DevEx {label}样本不完整：请求 {}，记录 {}，通过 {}，失败 {}",
            summary.requested_runs, summary.samples, summary.passed, summary.failed
        )
        .into());
    }
    Ok(())
}

fn percentage_change(baseline: f64, candidate: f64) -> String {
    if baseline == 0.0 {
        return "n/a".to_owned();
    }
    format!("{:+.1}%", (candidate / baseline - 1.0) * 100.0)
}

fn valid_sha256(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn write_json(path: impl AsRef<Path>, value: &impl Serialize) -> Result<()> {
    let mut document = serde_json::to_vec_pretty(value)?;
    document.push(b'\n');
    fs::write(path, document)?;
    Ok(())
}
