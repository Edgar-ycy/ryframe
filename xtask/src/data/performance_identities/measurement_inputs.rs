//! 只生成独立副本的第一轮观察材料。无业务登录、SQL 观察或身份写入。
use super::{evidence, inspection, measurement_capture as capture, measurement_plan, plan};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind as Kind, validate_local_test_path},
    recovery::inputs::document::{self, Document},
    session_pacing::artifact,
};
use serde_json::{Value, json};
use std::{fs::OpenOptions, io::Write, path::Path};

#[path = "measurement_inputs/refine.rs"]
pub(super) mod refine;
#[path = "measurement_inputs/source.rs"]
mod source;
pub(super) use source::template_source;

#[cfg(test)]
#[path = "../../../tests/unit/data/performance_identities/measurement_inputs.rs"]
mod tests;

fn decode(request: &Value) -> Result<&Path> {
    let mut fields = vec![
        "format_version",
        "plan_id",
        "restore_receipt",
        "dataset",
        "original_root",
        "reserve_plan",
        "environment_document",
        "pacing",
        "output",
    ];
    match request["format_version"].as_u64() {
        Some(1) => {}
        Some(2) => {
            fields.push("import_workload");
            measurement_plan::workload_root(&request["import_workload"])?;
        }
        _ => return Err("首轮测量输入请求版本无效".into()),
    }
    document::exact(request, &fields, "首轮测量输入请求")?;
    for field in ["restore_receipt", "dataset", "reserve_plan"] {
        document::binding_shape(&request[field], field)?;
    }
    document::exact(
        &request["pacing"],
        &[
            "request_interval_ms",
            "operation_intervals_ms",
            "sample_prepare_wait_ms",
        ],
        "测量节奏参数",
    )?;
    document::exact(
        &request["environment_document"],
        &["path", "sha256"],
        "环境说明",
    )?;
    document::digest(&request["environment_document"]["sha256"], "环境说明摘要")?;
    Ok(Path::new(plan::text(request, "output")?))
}

fn pacing(root: &Path, config: &Path, output: &Path, parameters: &Value) -> Result<Value> {
    let authority = crate::rate_limit::authority(root, Some(config), "test")
        .map_err(|_| "无法读取独立副本限流配置")?;
    let authority = serde_json::to_value(authority)?;
    let mut contract = parameters.clone();
    contract["authority_sha256"] =
        json!(artifact::digest(&authority).map_err(|_| "无法计算限流摘要")?);
    let catalog = artifact::catalog(root).map_err(|_| "无法读取操作目录")?;
    crate::devex::runtime_pacing::validate_authority(&contract, &authority, &catalog)?;
    Ok(
        json!({"contract":contract,"bindings":{"login_budget_state":output.join("login-budget.json")}}),
    )
}

fn password() -> Result<String> {
    let mut bytes = [0u8; 32];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| "生成独立普通身份密码失败")?;
    Ok(format!("Aa1!{}", hex::encode(bytes)))
}

fn private_file(root: &Path, path: &Path, value: &Value) -> Result<Document> {
    validate_local_test_path(path, root, Kind::OutputFile)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    capture::private(path)?;
    let bytes = evidence::encode(value)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    capture::private(path)?;
    let saved = document::read(path, root, "独立测量输入")?;
    if saved.raw != bytes || saved.value != *value {
        return Err("私有测量输入发布后回读不同".into());
    }
    Ok(saved)
}

pub(super) fn generate(root: &Path, path: &Path) -> Result<Value> {
    if std::env::var("APP_ENV").as_deref() != Ok("test") {
        return Err("独立测量输入仅允许 APP_ENV=test".into());
    }
    capture::private(path)?;
    let request = document::read(path, root, "独立测量输入请求")?;
    let guard =
        crate::recovery::monitoring::execution::ProtectedInputs::open([request.path.clone()])?;
    request.assert_unchanged()?;
    let output = decode(&request.value)?;
    if output
        .parent()
        .is_none_or(|parent| parent != root.join(".local-tests"))
    {
        return Err("首轮观察必须使用协调根 .local-tests 下全新直接子目录".into());
    }
    validate_local_test_path(output, root, Kind::NewDirectory)?;
    capture::create_directory(output)?;
    let started = capture::record(
        root,
        &output.join("started.json"),
        &json!({"format_version":1,
        "kind":"measurement-inputs","request":document::binding(&request)}),
    )?;
    let result = publish(root, &request, output, &started, &guard);
    if result.is_err() {
        capture::record(
            root,
            &output.join("failed.json"),
            &json!({"format_version":1,
            "status":"failed","started":document::binding(&started)}),
        )?;
    }
    result
}

fn publish(
    root: &Path,
    request: &Document,
    output: &Path,
    started: &Document,
    guard: &crate::recovery::monitoring::execution::ProtectedInputs,
) -> Result<Value> {
    let passwords = json!({"system":password()?,"tenant":password()?});
    if passwords["system"] == passwords["tenant"] {
        return Err("两种身份密码不可相同".into());
    }
    let input = &request.value;
    let env = source::project(root, input, output, &passwords)?;
    let private = private_file(root, &output.join("environment.json"), &env)
        .map_err(|_| "私有环境创建、权限或回读失败")?;
    let path = output.join("plan.json");
    plan::write(&private.path, &path, root)
        .map_err(|_| "身份计划生成失败，请检查环境说明、运行来源及身份约束")?;
    let plan = document::read(&path, root, "首轮观察身份计划")?;
    let files = crate::recovery::monitoring::execution::ProtectedInputs::open([
        private.path.clone(),
        plan.path.clone(),
        started.path.clone(),
    ])?;
    capture::single_file(&path)?;
    if plan::load(&plan.value, root).map_err(|_| "测量计划来源复验失败")? != env
        || source::project(root, input, output, &passwords)? != env
    {
        return Err("测量输入生成期间原件、授权或配置变化".into());
    }
    let observation = json!({"format_version":1,"driver":root,"identity_plan":document::binding(&plan),
        "original_root":input["original_root"],"reserve_plan":input["reserve_plan"]});
    measurement_plan::decode(&observation)?;
    for file in [request, &private] {
        capture::private(&file.path)?;
    }
    for file in [request, started, &private, &plan] {
        capture::single_file(&file.path)?;
        file.assert_unchanged()?;
    }
    guard.assert_unchanged()?;
    files.assert_unchanged()?;
    let saved = private_file(root, &output.join("observe.json"), &observation)?;
    saved.assert_unchanged()?;
    guard.assert_unchanged()?;
    files.assert_unchanged()?;
    let summary = json!({"format_version":1,"status":"inputs_ready","started":document::binding(started),
        "environment":document::binding(&private),"identity_plan":document::binding(&plan),
        "observation_request":document::binding(&saved),"quota":env["quota"]});
    capture::record(root, &output.join("completed.json"), &summary)?;
    Ok(summary)
}
