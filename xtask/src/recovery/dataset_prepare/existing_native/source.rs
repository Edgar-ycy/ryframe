use super::{
    super::{documents, existing, model},
    common,
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::clone::native::{
        digest, input::BUCKETS, lifecycle::state, resources::common as bindings,
        s3::protocol::validate_key, seed::generation::coordinator,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
};

// 新会话证据只适用于这次保留原 Redis 会话的来源登记和显式 v2 请求。
const H_SOURCE_REGISTRATION: &str =
    "4f084753d4c2b797d3aa73c967a3bab0d9051f8cc569536651e2eaed79166ff6";
const H_GENERATION_ID: &str = "wkc61111h-current-20261127-r1";
const APPLICATION_ROOT: &str = "--application-configuration-root";

const REQUIRED: &[&str] = &[
    "--backend-dir",
    "--lineage",
    "--contract",
    "--staging-manifest",
    "--configuration",
    "--configuration-root",
    "--run-dir",
    "--operation-id",
    "--source-generation-sha256",
];
pub(super) const DESCRIPTORS: &[&str] = &[
    "source_registration",
    "seed_registration",
    "post_copy",
    "post_verify",
    "post_verify_evidence",
    "post_verify_target",
    "reference_plan",
    "dataset",
    "copy_stage_receipt",
    "copy_result",
    "ledger_head",
    "copy_plan",
    "current_image",
];

pub(super) fn run(args: &[OsString]) -> Result<()> {
    let args = common::arguments(args, REQUIRED, Some(APPLICATION_ROOT), "--write")?;
    let root = common::path(&args, "--backend-dir")?;
    if root != std::env::current_dir()? {
        return Err("来源已有数据后端目录必须是当前工作目录".into());
    }
    let execution = common::path(&args, "--configuration-root")?;
    let application_root = application_root(&args, &root, &execution)?;
    let run = common::path(&args, "--run-dir")?;
    validate_local_test_path(&run, &root, LocalTestPathKind::ExistingDirectory)?;
    validate_verification_mode(&run, None)?;
    let operation = args["--operation-id"].as_str();
    let generation = args["--source-generation-sha256"].as_str();
    if !digest(operation, 32) || !digest(generation, 64) {
        return Err("来源已有数据运行身份摘要无效".into());
    }
    let lineage_path = common::path(&args, "--lineage")?;
    if lineage_path
        != run
            .parent()
            .ok_or("verification目录缺少代次父目录")?
            .join("dataset-lineage.json")
    {
        return Err("来源已有数据血缘不属于同代verification目录".into());
    }
    let (lineage_snapshot, lineage) =
        common::Snapshot::read(&root, &lineage_path, 16 * 1024 * 1024, "派生数据血缘")?;
    let candidate = lineage["kind"] == "restore-candidate-direct-dataset-lineage";
    let candidate_inputs = || {
        crate::recovery::source::evidence::candidate_lineage::authorize_child(
            &root,
            &execution,
            &run,
            generation,
            &lineage,
            &common::path(&args, "--configuration")?,
        )
    };
    let warm = if candidate {
        candidate_inputs()?;
        true
    } else {
        validate_lineage(&lineage)?;
        warm_sessions(&root, &run, generation, &lineage_path, &lineage)?
    };
    validate_verification_mode(&run, Some(warm))?;
    let contract_path = common::path(&args, "--contract")?;
    let (contract_snapshot, contract) =
        common::Snapshot::read(&root, &contract_path, 16 * 1024 * 1024, "来源OpenAPI契约")?;
    let manifest_path = common::path(&args, "--staging-manifest")?;
    let (manifest_snapshot, manifest) =
        common::Snapshot::read(&root, &manifest_path, 1024 * 1024, "来源原生staging清单")?;
    let runtime_files_sha256 = validate_staging(&manifest, &contract_path, &contract_snapshot)?;
    let catalog = common::catalog(&contract)?;
    if catalog
        .get("get_system_posts_by_id")
        .is_none_or(|value| value["method"] != "GET")
    {
        return Err("旧岗位验收必须使用只读查询契约".into());
    }
    let mut snapshots = vec![lineage_snapshot, contract_snapshot, manifest_snapshot];
    let mut configuration_snapshots = Vec::new();
    let reference = common::reference_dataset(
        &execution,
        &lineage["reference_plan"],
        &mut configuration_snapshots,
    )?;
    let password = common::password(
        &root,
        &application_root,
        &execution,
        &common::path(&args, "--configuration")?,
        &reference,
        &mut snapshots,
        &mut configuration_snapshots,
    )?;
    let ready = json!({
        "format_version":1,
        "kind":"restore-source-producer-ready",
        "operation_id":operation,
        "source_generation_sha256":generation,
        "staging_manifest_sha256":snapshots[2].sha256(),
        "runtime_files_sha256":runtime_files_sha256,
        "contract_file_sha256":snapshots[1].sha256(),
        "lineage_file_sha256":snapshots[0].sha256(),
    });
    common::write_result(&ready)?;
    common::wait_start(&json!({
        "operation":"start",
        "run_dir":run,
        "operation_id":operation,
        "source_generation_sha256":generation,
    }))?;
    let counts = runtime(&lineage, &catalog, &password, warm, || {
        common::unchanged(&root, &snapshots, &configuration_snapshots)
    })?;
    common::unchanged(&root, &snapshots, &configuration_snapshots)?;
    if candidate {
        candidate_inputs()?;
    } else if warm && !warm_sessions(&root, &run, generation, &lineage_path, &lineage)? {
        return Err("来源会话摘要的正式暖态绑定发生变化".into());
    }
    let mut result = json!({
        "format_version":if warm { 2 } else { 1 },
        "kind":"restore-source-existing-verification",
        "status":"source_existing_data_verified",
        "scope_id":lineage["verification"]["scope_id"],
        "origin_tenant_scope_id":lineage["scopes"]["origin_tenant_scope_id"],
        "lineage_sha256":model::hash(&lineage)?,
        "actions":{"business":"read_only","objects":"read_only","session":"login_logout"},
        "restore_success":false,
        "subjects":counts.subjects,
        "tenants":counts.tenants,
        "posts":counts.posts,
        "files":counts.files,
        "source_generation_sha256":generation,
        "lineage_file_sha256":snapshots[0].sha256(),
    });
    if warm {
        result["session_subjects"] = json!(counts.session_subjects);
    }
    common::write_result(&result)
}

pub(super) fn application_root(
    args: &BTreeMap<String, String>,
    backend: &Path,
    execution: &Path,
) -> Result<PathBuf> {
    if !args.contains_key(APPLICATION_ROOT) {
        return Ok(execution.to_owned());
    }
    let application = common::path(args, APPLICATION_ROOT)?;
    if application != backend
        || application == execution
        || std::fs::canonicalize(&application)? == std::fs::canonicalize(execution)?
    {
        return Err("额外应用配置根必须是协调后端，且与原参考执行根独立".into());
    }
    Ok(application)
}

fn warm_sessions(
    root: &Path,
    verification: &Path,
    generation_sha256: &str,
    lineage_path: &Path,
    lineage: &Value,
) -> Result<bool> {
    let registration = &lineage["source_registration"];
    if registration["sha256"] != H_SOURCE_REGISTRATION {
        return Ok(false);
    }
    let generation = verification.parent().ok_or("暖态核验缺少来源代次")?;
    let run = generation.parent().ok_or("暖态核验缺少源复制账本")?;
    bindings::local_directory(root, run, "暖态核验源复制账本")?;
    let number = generation
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix('g'))
        .and_then(|name| name.parse::<u64>().ok())
        .filter(|number| *number > 0 && generation == run.join(format!("g{number:04}")))
        .ok_or("暖态核验代次目录无效")?;
    let ledger_path = run.join("state.json");
    let ledger = bindings::binding(&ledger_path)?;
    let saved = state::load(run, true)?;
    let attempts = state::attempts(&saved)?;
    let start_path = run.join(format!("results/{number:04}.json"));
    let binding = bindings::binding(&start_path)?;
    if binding["sha256"] != generation_sha256
        || !attempts.iter().any(|row| {
            row["number"] == number
                && row["stage"] == "seed-runtime"
                && row["mode"] == "source-generation-start"
                && row["status"] == "passed"
                && row["result"] == binding
        })
        || bindings::bound_file(root, registration, "暖态核验原来源登记")?
            != run.join("results/0080.json")
    {
        return Err("暖态核验未绑定原复制账本同代已通过的 START".into());
    }
    let start = bindings::read_bound(root, &binding, "暖态核验 START")?;
    documents::exact(
        &start,
        coordinator::receipts::START_FIELDS,
        "暖态核验 START",
    )?;
    let request = bindings::read_bound(root, &start["request"], "暖态核验正式 v2 请求")?;
    coordinator::current_request(&request)?;
    let before = &start["before"];
    let image = bindings::read_bound(root, before, "暖态核验完整前像")?;
    if start["status"] != "seed_source_generation_running"
        || start["generation_id"] != json!(format!("g{number:04}"))
        || start["source_registration"] != *registration
        || start["dataset_lineage"] != bindings::binding(lineage_path)?
        || request["id"] != H_GENERATION_ID
        || request["source_registration"] != *registration
        || documents::read(&generation.join("request.json"))? != request
        || before != &lineage["current_image"]
        || bindings::bound_file(root, before, "暖态核验完整前像")?
            != generation.join("before/image.json")
        || image["format_version"] != 1
        || image["kind"] != "seed-source-generation-image"
        || image["source_registration"] != *registration
        || image["image_sha256"] != digest::plan_hash(&image["image"])?
        || !image["image"]["redis"]["existing"].is_object()
        || bindings::binding(&ledger_path)? != ledger
        || bindings::binding(&start_path)? != binding
    {
        return Err("暖态核验未绑定同代正式请求、血缘或 Redis 完整前像".into());
    }
    Ok(true)
}

fn runtime(
    lineage: &Value,
    catalog: &std::collections::BTreeMap<String, Value>,
    password: &str,
    warm: bool,
    checkpoint: impl FnMut() -> Result<()>,
) -> Result<existing::Counts> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(existing::verify_at_with_sessions(
        &lineage["verification"],
        lineage["tenants"].as_array().ok_or("派生来源租户缺失")?,
        catalog,
        password,
        existing::Options {
            network: if lineage["kind"] == "restore-candidate-direct-dataset-lineage" {
                19
            } else {
                18
            },
            request_interval_ms: lineage["verification"]["request_interval_ms"]
                .as_u64()
                .ok_or("请求节奏缺失")?,
            collect_subjects: true,
        },
        warm,
        checkpoint,
    ))
}

fn validate_staging(
    manifest: &Value,
    contract_path: &std::path::Path,
    contract: &common::Snapshot,
) -> Result<String> {
    documents::exact(
        manifest,
        &[
            "format_version",
            "kind",
            "coordinator_source",
            "execution_sha",
            "entry",
            "contract",
            "runtime_modules",
            "files",
        ],
        "来源原生staging清单",
    )?;
    let modules = manifest["runtime_modules"]
        .as_array()
        .filter(|value| value.len() == 1)
        .ok_or("来源原生staging必须绑定唯一Rust工具")?;
    documents::exact(&modules[0], &["path", "bytes", "sha256"], "来源原生工具")?;
    let files = manifest["files"]
        .as_array()
        .filter(|value| value.len() == 1)
        .ok_or("来源原生staging必须绑定唯一OpenAPI文件")?;
    documents::exact(
        &files[0],
        &["path", "origin", "bytes", "sha256"],
        "来源契约文件",
    )?;
    if manifest["format_version"] != 2
        || manifest["kind"] != "restore-source-native-staging"
        || manifest["entry"] != super::super::existing_native::SOURCE_MARKER
        || manifest["contract"] != contract_path.to_string_lossy().as_ref()
        || files[0]["path"] != contract_path.to_string_lossy().as_ref()
        || files[0]["origin"] != "execution"
        || files[0]["bytes"].as_u64().is_none()
        || files[0]["sha256"] != contract.sha256()
        || !digest(modules[0]["sha256"].as_str().unwrap_or(""), 64)
        || modules[0]["bytes"].as_u64().is_none_or(|value| value == 0)
    {
        return Err("来源原生staging没有绑定Rust工具或OpenAPI契约".into());
    }
    model::hash(&Value::Array(modules.clone()))
}

pub(in crate::recovery) fn validate_lineage(value: &Value) -> Result<()> {
    let mut fields = vec!["format_version", "kind", "status"];
    fields.extend_from_slice(DESCRIPTORS);
    fields.extend_from_slice(&[
        "scopes",
        "scale",
        "tenants",
        "objects",
        "verification",
        "restore_qualified",
    ]);
    documents::exact(value, &fields, "派生数据血缘")?;
    for field in DESCRIPTORS {
        documents::exact(
            &value[*field],
            &["bytes", "path", "sha256"],
            "派生血缘文件绑定",
        )?;
        if value[*field]["bytes"].as_u64().is_none_or(|size| size == 0)
            || value[*field]["path"]
                .as_str()
                .is_none_or(|path| !std::path::Path::new(path).is_absolute())
            || !digest(value[*field]["sha256"].as_str().unwrap_or(""), 64)
        {
            return Err("派生血缘文件绑定无效".into());
        }
    }
    documents::exact(
        &value["scopes"],
        &[
            "origin_tenant_scope_id",
            "current_source_scope_id",
            "current_object_scope_id",
        ],
        "派生血缘scope",
    )?;
    documents::exact(
        &value["scale"],
        &[
            "records",
            "current_post_rows",
            "tenants",
            "post_samples",
            "business_objects",
            "verified_objects",
            "object_bytes",
        ],
        "派生血缘规模",
    )?;
    documents::exact(
        &value["verification"],
        &["scope_id", "api_url", "frontend_url", "request_interval_ms"],
        "派生来源运行参数",
    )?;
    documents::exact(
        &value["objects"],
        &[
            "business_objects",
            "business_bytes",
            "mapping_sha256",
            "probe",
            "verified_objects",
        ],
        "派生对象投影",
    )?;
    if value["format_version"] != 1
        || value["kind"] != "restore-source-derived-dataset-lineage"
        || value["status"] != "derived_dataset_verified"
        || value["restore_qualified"] != false
        || value["scopes"]["current_source_scope_id"] != value["verification"]["scope_id"]
        || value["scopes"]["current_object_scope_id"] != value["verification"]["scope_id"]
        || value["scopes"]["origin_tenant_scope_id"] == value["verification"]["scope_id"]
        || model::integer(&value["scale"]["records"], 100_000, u64::MAX, "派生记录数").is_err()
        || value["scale"]["current_post_rows"].as_u64() < value["scale"]["records"].as_u64()
        || value["scale"]["tenants"] != 11
        || value["scale"]["business_objects"] != 256
        || value["scale"]["object_bytes"]
            .as_u64()
            .is_none_or(|bytes| bytes < 1024 * 1024 * 1024)
    {
        return Err("派生数据血缘没有绑定正式恢复规模或当前来源".into());
    }
    model::endpoint(&value["verification"]["api_url"])?;
    model::endpoint(&value["verification"]["frontend_url"])?;
    model::integer(
        &value["verification"]["request_interval_ms"],
        1000,
        5000,
        "请求节奏",
    )?;
    validate_objects(value)?;
    validate_tenants(value)
}

fn validate_objects(value: &Value) -> Result<()> {
    let scale = &value["scale"];
    let objects = &value["objects"];
    let probe = &objects["probe"];
    let verified = if probe.is_null() { 256 } else { 257 };
    if scale["verified_objects"] != verified
        || objects["verified_objects"] != verified
        || objects["business_objects"] != scale["business_objects"]
        || objects["business_bytes"] != scale["object_bytes"]
    {
        return Err("派生对象投影与已验证规模不同".into());
    }
    let origin = value["scopes"]["origin_tenant_scope_id"]
        .as_str()
        .filter(|scope| !scope.is_empty())
        .ok_or("原对象scope缺失")?;
    let current = value["scopes"]["current_object_scope_id"]
        .as_str()
        .filter(|scope| !scope.is_empty())
        .ok_or("当前对象scope缺失")?;
    if probe.is_null() {
        return Ok(());
    }
    documents::exact(
        probe,
        &[
            "bucket",
            "source_key",
            "target_key",
            "bytes",
            "sha256",
            "metadata",
        ],
        "派生来源唯一探针",
    )?;
    let source = probe["source_key"].as_str().ok_or("探针来源对象键缺失")?;
    let target = probe["target_key"].as_str().ok_or("探针目标对象键缺失")?;
    validate_key(origin, source, false)?;
    validate_key(current, target, false)?;
    if !BUCKETS.contains(&probe["bucket"].as_str().unwrap_or(""))
        || source.strip_prefix(&format!("{origin}/")) != target.strip_prefix(&format!("{current}/"))
        || model::integer(&probe["bytes"], 1, 4 * 1024 * 1024, "探针对象大小").is_err()
        || !digest(probe["sha256"].as_str().unwrap_or(""), 64)
        || !probe["metadata"].is_object()
    {
        return Err("派生来源唯一探针没有绑定原始及当前对象scope".into());
    }
    Ok(())
}

fn validate_tenants(value: &Value) -> Result<()> {
    let tenants = value["tenants"]
        .as_array()
        .filter(|items| items.len() == 11)
        .ok_or("派生来源必须包含十一租户")?;
    let origin = value["scopes"]["origin_tenant_scope_id"]
        .as_str()
        .ok_or("原租户scope缺失")?;
    let mut ids = BTreeSet::new();
    let mut totals = (0u64, 0u64, 0u64, 0u64);
    for (index, identity) in tenants.iter().enumerate() {
        documents::exact(
            identity,
            &[
                "tenant_id",
                "database",
                "username",
                "records",
                "posts",
                "files",
            ],
            "派生来源租户",
        )?;
        let expected = if index == 0 {
            "system".into()
        } else {
            format!("{origin}-{index:02}")
        };
        let id = identity["tenant_id"].as_str().ok_or("派生租户ID缺失")?;
        let posts = identity["posts"]
            .as_array()
            .filter(|items| items.len() >= 3)
            .ok_or("派生岗位样本不足")?;
        let files = identity["files"]
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or("派生对象样本缺失")?;
        if id != expected
            || !ids.insert(id)
            || identity["username"].as_str().is_none_or(str::is_empty)
        {
            return Err("派生来源租户身份或归属无效".into());
        }
        for post in posts {
            documents::exact(post, &["id", "code", "name"], "派生岗位样本")?;
            model::positive_id(&post["id"])?;
        }
        for file in files {
            documents::exact(
                file,
                &[
                    "file_id",
                    "file_name",
                    "file_path",
                    "file_url",
                    "bytes",
                    "sha256",
                ],
                "派生对象样本",
            )?;
            model::positive_id(&file["file_id"])?;
            if file["file_path"]
                .as_str()
                .is_none_or(|path| !path.starts_with(&format!("{id}/")))
                || model::integer(&file["bytes"], 1, 4 * 1024 * 1024, "派生对象大小").is_err()
                || !digest(file["sha256"].as_str().unwrap_or(""), 64)
            {
                return Err("派生来源对象样本无效".into());
            }
            totals.3 = totals
                .3
                .checked_add(file["bytes"].as_u64().unwrap_or(0))
                .ok_or("派生对象字节总数溢出")?;
        }
        totals.0 = totals
            .0
            .checked_add(identity["records"].as_u64().ok_or("派生租户记录数无效")?)
            .ok_or("派生租户记录总数溢出")?;
        totals.1 += posts.len() as u64;
        totals.2 += files.len() as u64;
    }
    if totals
        != (
            value["scale"]["records"].as_u64().unwrap_or(0),
            value["scale"]["post_samples"].as_u64().unwrap_or(0),
            value["scale"]["business_objects"].as_u64().unwrap_or(0),
            value["scale"]["object_bytes"].as_u64().unwrap_or(0),
        )
    {
        return Err("派生来源租户汇总与完整血缘规模不同".into());
    }
    Ok(())
}

fn digest(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(super) use common::validate_verification_mode;
