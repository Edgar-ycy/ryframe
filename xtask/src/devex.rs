use std::path::{Component, Path, PathBuf};

use crate::{Result, workspace::root_dir};

#[cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]
#[path = "devex/cgroup.rs"]
pub(crate) mod cgroup;
#[path = "devex/common_toolchain.rs"]
mod common_toolchain;
#[path = "devex/run.rs"]
mod execution;
#[path = "devex/import_samples.rs"]
pub(crate) mod import_samples;
#[path = "devex/incremental.rs"]
mod incremental;
#[path = "devex/job_evidence.rs"]
pub(crate) mod job_evidence;
#[path = "devex/memory.rs"]
pub(crate) mod memory;
#[path = "devex/metadata.rs"]
mod metadata;
#[path = "devex/model.rs"]
mod model;
#[path = "devex/paired.rs"]
mod paired;
#[path = "devex/preflight.rs"]
mod preflight;
#[path = "devex/report.rs"]
mod report;
#[path = "devex/runtime.rs"]
mod runtime;
#[path = "devex/runtime_configuration.rs"]
pub(crate) mod runtime_configuration;
#[path = "devex/runtime_identities.rs"]
mod runtime_identities;
#[path = "devex/runtime_input.rs"]
pub(crate) mod runtime_input;
#[path = "devex/runtime_native/mod.rs"]
pub(crate) mod runtime_native;
#[path = "devex/runtime_pacing.rs"]
pub(crate) mod runtime_pacing;
#[path = "devex/runtime_prepare.rs"]
pub(crate) mod runtime_prepare;
#[path = "devex/runtime_selection.rs"]
pub(crate) mod runtime_selection;
#[path = "devex/runtime_workloads.rs"]
mod runtime_workloads;
#[path = "devex/save_config.rs"]
mod save_config;
#[path = "devex/save_measurement.rs"]
pub(crate) mod save_measurement;
#[path = "devex/support.rs"]
mod support;
#[path = "devex/targeted_source.rs"]
mod targeted_source;

#[allow(unused_imports)]
pub(crate) use model::{
    BaselineContract, CacheState, DevexCgroupOperation, DevexCgroupOptions, DevexCommand,
    DevexPairedOptions, DevexRunOptions, DevexSuite, PairedArm,
};
#[allow(unused_imports)]
pub(crate) use preflight::parse_frontend_fast_plan;
#[allow(unused_imports)]
pub(crate) use preflight::require_frontend_dependencies;
#[allow(unused_imports)]
pub(crate) use preflight::require_runtime_frontend_layout;

pub(crate) fn source_fingerprints(
    backend_root: &Path,
    frontend_root: &Path,
) -> Result<(String, Option<String>)> {
    let value = metadata::collect_source_fingerprints(backend_root, Some(frontend_root))?;
    Ok((value.backend, value.frontend))
}

pub(crate) fn parse_command(args: &[String]) -> std::result::Result<DevexCommand, String> {
    let Some(operation) = args.first() else {
        return Err(usage().to_owned());
    };
    match operation.as_str() {
        "prepare" => match &args[1..] {
            [flag, path, write]
                if flag == "--request" && Path::new(path).is_absolute() && write == "--write" =>
            {
                Ok(DevexCommand::Prepare {
                    request: PathBuf::from(path),
                })
            }
            _ => Err("perf prepare 要求 --request <绝对路径> --write".into()),
        },
        "run" => parse_run(&args[1..], true)
            .map(|(options, source_backend)| DevexCommand::Run(options, source_backend)),
        "paired" => parse_paired(&args[1..]),
        "summarize" => match &args[1..] {
            [run] => Ok(DevexCommand::Summarize { run: run.clone() }),
            _ => Err(usage().to_owned()),
        },
        "compare" => parse_compare(&args[1..]),
        "cgroup" => parse_cgroup(&args[1..]),
        _ => Err(usage().to_owned()),
    }
}

fn parse_cgroup(args: &[String]) -> std::result::Result<DevexCommand, String> {
    let (operation, arguments) = args
        .split_first()
        .ok_or("cgroup 缺少 run 或 cleanup 操作")?;
    let operation = match operation.as_str() {
        "run" => DevexCgroupOperation::Run,
        "cleanup" => DevexCgroupOperation::Cleanup,
        _ => return Err("cgroup 操作只允许 run 或 cleanup".to_owned()),
    };
    let mut output = None;
    let mut plan = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--output" => {
                if output.is_some() {
                    return Err("--output 不能重复".to_owned());
                }
                let value = arguments
                    .get(index + 1)
                    .filter(|value| !value.trim().is_empty() && !value.starts_with('-'))
                    .ok_or("--output 缺少目录")?;
                output = Some(PathBuf::from(value));
                index += 2;
            }
            "--plan" if !plan => {
                plan = true;
                index += 1;
            }
            "--plan" => return Err("--plan 不能重复".to_owned()),
            unknown => return Err(format!("未知参数：{unknown}")),
        }
    }
    let options = DevexCgroupOptions {
        operation,
        output: output.ok_or("cgroup 缺少 --output")?,
        plan,
    };
    cgroup::validate_cli_options(&options)?;
    Ok(DevexCommand::Cgroup(options))
}

fn parse_paired(args: &[String]) -> std::result::Result<DevexCommand, String> {
    let mut check_comparability = false;
    let mut baseline_backend = None;
    let mut candidate_backend = None;
    let mut baseline_frontend = None;
    let mut candidate_frontend = None;
    let mut baseline_config_dir = None;
    let mut candidate_config_dir = None;
    let mut baseline_contract = None;
    let mut targeted_source = None;
    let mut run_args = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--check-comparability" {
            if check_comparability {
                return Err("--check-comparability 不能重复".to_owned());
            }
            check_comparability = true;
            index += 1;
            continue;
        }
        if args[index] == "--baseline-contract" {
            if baseline_contract.is_some() {
                return Err("--baseline-contract 不能重复".to_owned());
            }
            let value = args
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or("--baseline-contract 缺少取值")?;
            baseline_contract = Some(
                BaselineContract::parse(value)
                    .ok_or("--baseline-contract 无效，见 cargo xtask check perf --help")?,
            );
            index += 2;
            continue;
        }
        let slot = match args[index].as_str() {
            "--base-backend" if baseline_backend.is_none() => Some(&mut baseline_backend),
            "--candidate-backend" if candidate_backend.is_none() => Some(&mut candidate_backend),
            "--base-frontend" if baseline_frontend.is_none() => Some(&mut baseline_frontend),
            "--candidate-frontend" if candidate_frontend.is_none() => Some(&mut candidate_frontend),
            "--base-config-dir" if baseline_config_dir.is_none() => Some(&mut baseline_config_dir),
            "--candidate-config-dir" if candidate_config_dir.is_none() => {
                Some(&mut candidate_config_dir)
            }
            "--targeted-source" if targeted_source.is_none() => Some(&mut targeted_source),
            _ => None,
        };
        if let Some(slot) = slot {
            let value = args
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| format!("{} 缺少目录", args[index]))?;
            *slot = Some(PathBuf::from(value));
            index += 2;
        } else {
            run_args.push(args[index].clone());
            if let Some(value) = args.get(index + 1) {
                run_args.push(value.clone());
            }
            index += 2;
        }
    }
    let (run, _) = parse_run(&run_args, false)?;
    if let Some(contract) = baseline_contract {
        contract.validate(&run)?;
    }
    let save_config_dirs = model::SaveConfigDirs::select(
        &run,
        baseline_contract,
        baseline_config_dir,
        candidate_config_dir,
    )?;
    validate_paired_sources(
        &run,
        baseline_contract,
        targeted_source.is_some(),
        baseline_frontend.is_some(),
        candidate_frontend.is_some(),
    )?;
    Ok(DevexCommand::Paired(DevexPairedOptions {
        check_comparability,
        run,
        baseline_backend: baseline_backend.ok_or("paired 缺少 --base-backend")?,
        candidate_backend: candidate_backend.ok_or("paired 缺少 --candidate-backend")?,
        baseline_frontend,
        candidate_frontend,
        save_config_dirs: save_config_dirs.map(Box::new),
        baseline_contract,
        targeted_source,
    }))
}

fn validate_paired_sources(
    run: &DevexRunOptions,
    baseline_contract: Option<BaselineContract>,
    has_targeted_source: bool,
    has_baseline_frontend: bool,
    has_candidate_frontend: bool,
) -> std::result::Result<(), String> {
    let paired_targeted = run.suite == DevexSuite::ResourceGate
        && baseline_contract.is_some_and(BaselineContract::uses_common_toolchain);
    match (paired_targeted, has_targeted_source) {
        (true, false) => return Err("共同 DevEx 定向入口需要 --targeted-source".into()),
        (false, true) => return Err("--targeted-source 仅用于共同 DevEx resource-gate 配对".into()),
        _ => {}
    }
    if has_baseline_frontend != has_candidate_frontend {
        return Err("paired 的 --base-frontend 与 --candidate-frontend 必须成对提供".to_owned());
    }
    let requires_frontend = run
        .suite
        .definition(&run.variant)
        .map_err(|error| format!("DevEx 变体无效：{error}"))?
        .requires_frontend
        || baseline_contract.is_some_and(BaselineContract::is_stable_readiness_b0);
    if requires_frontend && !has_baseline_frontend {
        return Err("该 paired suite 必须显式提供两个前端 worktree".to_owned());
    }
    Ok(())
}

fn parse_run(
    args: &[String],
    allow_source_backend: bool,
) -> std::result::Result<(DevexRunOptions, Option<PathBuf>), String> {
    let mut suite = None;
    let mut variant = None;
    let mut cache_state = None;
    let mut runs = None;
    let mut source_backend = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--suite" if suite.is_none() => {
                let value = args.get(index + 1).ok_or("--suite 缺少取值")?;
                suite = Some(
                    DevexSuite::parse(value)
                        .ok_or_else(|| format!("suite 必须是：{}", suite_names()))?,
                );
                index += 2;
            }
            "--variant" if variant.is_none() => {
                let value = args.get(index + 1).ok_or("--variant 缺少取值")?;
                validate_variant(value)?;
                variant = Some(value.clone());
                index += 2;
            }
            "--cache" if cache_state.is_none() => {
                let value = args.get(index + 1).ok_or("--cache 缺少 cold|warm")?;
                cache_state = Some(CacheState::parse(value).ok_or("--cache 只允许 cold 或 warm")?);
                index += 2;
            }
            "--runs" if runs.is_none() => {
                let value = args.get(index + 1).ok_or("--runs 缺少取值")?;
                runs = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|value| (1..=50).contains(value))
                        .ok_or("--runs 必须是 1 到 50")?,
                );
                index += 2;
            }
            "--source-backend" if allow_source_backend && source_backend.is_none() => {
                let path = args
                    .get(index + 1)
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or("--source-backend 必须提供绝对路径")?;
                source_backend = Some(path);
                index += 2;
            }
            value => return Err(format!("未知或重复参数：{value}")),
        }
    }
    let suite = suite.ok_or("devex run 缺少 --suite")?;
    if source_backend.is_some() && !suite.is_runtime() {
        return Err("--source-backend 只适用于单侧运行时测量".to_owned());
    }
    let variant = variant.ok_or("devex run 缺少 --variant")?;
    let runs = runs.ok_or("devex run 缺少 --runs")?;
    let cache_state = cache_state.ok_or("devex run 缺少 --cache cold|warm")?;
    suite
        .definition(&variant)
        .map_err(|error| format!("{error}；可用变体：{}", suite.variant_help()))?;
    suite.validate_cache_state(cache_state)?;
    let minimum_runs = suite.minimum_runs(&variant);
    if runs < minimum_runs {
        return Err(format!(
            "suite `{}` 至少需要 {} 次测量，当前为 {runs}",
            suite.as_str(),
            minimum_runs
        ));
    }
    Ok((
        DevexRunOptions {
            suite,
            variant,
            cache_state,
            runs,
        },
        source_backend,
    ))
}

fn parse_compare(args: &[String]) -> std::result::Result<DevexCommand, String> {
    let mut baseline = None;
    let mut candidate = None;
    let mut index = 0;
    while index < args.len() {
        let slot = match args[index].as_str() {
            "--base" if baseline.is_none() => &mut baseline,
            "--candidate" if candidate.is_none() => &mut candidate,
            value => return Err(format!("未知或重复参数：{value}")),
        };
        *slot = Some(
            args.get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| format!("{} 缺少目录", args[index]))?
                .clone(),
        );
        index += 2;
    }
    Ok(DevexCommand::Compare {
        baseline: baseline.ok_or("devex compare 缺少 --base")?,
        candidate: candidate.ok_or("devex compare 缺少 --candidate")?,
    })
}

fn validate_variant(value: &str) -> std::result::Result<(), String> {
    let mut characters = value.chars();
    let valid_start = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphanumeric());
    let valid_rest = characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    if valid_start && valid_rest && value.len() <= 64 {
        Ok(())
    } else {
        Err("--variant 必须是 1 到 64 位字母、数字、连字符或下划线".to_owned())
    }
}

pub(crate) fn run(command: &DevexCommand, frontend_dir: &Path) -> Result<()> {
    let root = root_dir();
    let devex_root = root.join(".local-tests/devex");
    match command {
        DevexCommand::Run(options, source_backend) => {
            execution::execute(&root, frontend_dir, options, source_backend.as_deref())?;
        }
        DevexCommand::Prepare { request } => {
            runtime_prepare::command::prepare(&root, frontend_dir, request)?
        }
        DevexCommand::Paired(options) => {
            let (baseline, candidate) = paired::execute(&root, frontend_dir, options)?;
            if !options.check_comparability {
                println!("{}", report::compare(&baseline, &candidate)?);
            }
        }
        DevexCommand::Summarize { run } => {
            let run_dir = resolve_run_reference(&devex_root, run)?;
            let summary = report::summarize(&run_dir)?;
            println!(
                "DevEx 摘要：{} / {} / {} 个样本",
                summary.suite.as_str(),
                summary.cache_state.as_str(),
                summary.samples
            );
        }
        DevexCommand::Compare {
            baseline,
            candidate,
        } => {
            let baseline = resolve_run_reference(&devex_root, baseline)?;
            let candidate = resolve_run_reference(&devex_root, candidate)?;
            println!("{}", report::compare(&baseline, &candidate)?);
        }
        DevexCommand::Cgroup(options) => cgroup::run(options)?,
    }
    Ok(())
}

fn resolve_run_reference(devex_root: &Path, reference: &str) -> Result<PathBuf> {
    if reference.trim().is_empty() {
        return Err("DevEx run 引用不得为空".into());
    }
    let reference = reference.replace('\\', "/");
    let supplied = PathBuf::from(&reference);
    let candidate = if supplied.is_absolute() {
        supplied
    } else {
        let relative = reference
            .strip_prefix(".local-tests/devex/")
            .unwrap_or(&reference);
        let relative = Path::new(relative);
        if relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err("DevEx run 引用必须是 .local-tests/devex 内的规范路径".into());
        }
        devex_root.join(relative)
    };
    let root = devex_root.canonicalize().map_err(|error| {
        format!(
            "DevEx 目录 {} 不存在或不可读：{error}",
            devex_root.display()
        )
    })?;
    let candidate = candidate
        .canonicalize()
        .map_err(|error| format!("DevEx run {} 不存在或不可读：{error}", candidate.display()))?;
    if !candidate.starts_with(&root) || candidate == root {
        return Err("DevEx run 引用越过 .local-tests/devex 边界".into());
    }
    Ok(candidate)
}

pub(crate) fn usage() -> &'static str {
    "cargo xtask check perf prepare --request <测量请求绝对路径> --write\n\
    cargo xtask check perf run --suite <suite> --variant <name> --runs <1..50> --cache <cold|warm> [--source-backend <运行时后端绝对目录>]\n\
     cargo xtask check perf paired --base-backend <dir> --candidate-backend <dir> [--base-frontend <dir> --candidate-frontend <dir>] [--base-config-dir <绝对目录> --candidate-config-dir <绝对目录>] [--baseline-contract legacy-cargo-dev-v1|legacy-cargo-dev-v2|legacy-stable-readiness-b0-v1|stable-readiness-b0-common-toolchain-v1] [--targeted-source <JSON 文件>] [--check-comparability] --suite <suite> --variant <name> --runs <1..50> --cache <cold|warm>\n\
     cargo xtask check perf summarize <日期/run-id>\n\
     cargo xtask check perf compare --base <日期/run-id> --candidate <日期/run-id>\n\
     cargo xtask check perf cgroup <run|cleanup> --output <.local-tests 内目录> [--plan]\n\
     Linux 内存测量从当前进程的 cgroup v2 归属核对本次门禁创建的 measure 子树；不在受管 cgroup 门禁中时保留不可用原因并阻止完整性能验收。\n\
     cgroup CI 门禁只允许 Linux GitHub Actions 的非 root runner；run 先创建精确证据目录，再由 Rust xtask 的 prepare、独立降权 Cargo runner、test 和 cleanup 阶段执行。cleanup 只处理同一 run/attempt/nonce 与内核身份匹配的 /sys/fs/cgroup/ryframe-devex-ci-*。"
}

fn suite_names() -> String {
    DevexSuite::ALL
        .into_iter()
        .map(DevexSuite::as_str)
        .collect::<Vec<_>>()
        .join("、")
}

#[allow(unused_imports)]
pub(crate) use cgroup::plan_at as cgroup_plan_at;
#[allow(unused_imports)]
pub(crate) use execution::read_resource_gate_decision;
#[allow(unused_imports)]
pub(crate) use incremental::with_source_edit;
#[allow(unused_imports)]
pub(crate) use metadata::SourceFingerprints;
#[allow(unused_imports)]
pub(crate) use metadata::{PathNormalizer, filter_environment};
#[allow(unused_imports)]
pub(crate) use paired::abba_pair_order;
#[allow(unused_imports)]
pub(crate) use report::comparison_checks;
pub(crate) use report::completed_runtime;
#[allow(unused_imports)]
pub(crate) use report::{
    Distribution, ResourceGateDecisionEvidence, RunSummary, duration_acceptance,
};
#[allow(unused_imports)]
pub(crate) use report::{compare, distribution, summarize};
#[allow(unused_imports)]
pub(crate) use support::{cleanup_successful_sample_target, sample_target};
