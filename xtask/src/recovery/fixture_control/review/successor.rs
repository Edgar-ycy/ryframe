//! 后继候选纯投影。调用者另验 STOP、失败封存证明、真实目录、授权和空前像。
use super::{
    FixtureReviewOptions, Kind, reject_historical_databases, review_ports, scope, validate_review,
};
use crate::{
    Result,
    recovery::clone::native::{input::BUCKETS, json::text, resources::common::endpoint},
};
use ryframe_config::ResourceScopeId;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) fn project(
    original: &Value,
    measurement: &Value,
    id: &str,
    root: &Path,
    ports: [u16; 3],
) -> Result<Value> {
    if Kind::read(original)? != Kind::CandidateRecovery
        || Kind::read(measurement)? != Kind::B1RuntimeMeasurement
    {
        return Err("后继须核对原正式候选和独立测量审阅".into());
    }
    for review in [original, measurement] {
        validate_review(review)?;
        reject_historical_databases(review)?;
    }
    let previous = &original["scopes"]["candidate"];
    let execution = Path::new(text(&previous["backend_dir"], "原执行根")?);
    check_root(execution, root, original, measurement)?;
    let mut reserved = review_ports(original, Kind::CandidateRecovery.sides())?;
    let isolated = review_ports(measurement, Kind::B1RuntimeMeasurement.sides())?;
    if !reserved.is_disjoint(&isolated) {
        return Err("测量与原正式候选端口不独立".into());
    }
    reserved.extend(isolated);
    if ports
        .iter()
        .any(|&port| !(1024..=65533).contains(&port) || !reserved.insert(port))
    {
        return Err("后继业务端口越界、重复或与既有资源冲突".into());
    }
    if !regex::Regex::new(r"^[a-z0-9][a-z0-9-]{2,31}$")?.is_match(id) {
        return Err("后继候选 ID 无效".into());
    }
    let services = &original["services"];
    let redis = text(&services["redis"]["endpoint"], "原 Redis 服务")?;
    let rustfs = &services["rustfs"];
    // 仅向 scope 传递资源参数，不提供文件读写入口。
    let options = FixtureReviewOptions {
        id: id.to_owned(),
        future_root: root.to_owned(),
        api_port: ports[0],
        worker_port: ports[1],
        frontend_port: ports[2],
        rustfs_api_port: endpoint(text(&rustfs["api"], "原 RustFS API")?)?.0,
        rustfs_console_port: endpoint(text(&rustfs["console"], "原 RustFS 控制台")?)?.0,
        redis_port: endpoint(&format!("http://{redis}"))?.0,
        template: PathBuf::new(),
        execution_source: PathBuf::new(),
        output: PathBuf::new(),
    };
    let candidate = scope(original, "candidate", execution, &options, 0)?;
    let scope = ResourceScopeId::parse(text(&candidate["scope_id"], "后继 scope")?)?;
    if candidate["objects"] != previous["objects"]
        || candidate["redis"]["url"] != previous["redis"]["url"]
        || candidate["redis"]["namespace"] != scope.redis_namespace()
        || candidate["redis"]["ownership_value"] != scope.ownership_marker("redis")
    {
        return Err("后继必须保留原对象存储和 Redis 路由并独立登记归属".into());
    }
    check_databases(&candidate, previous, original, measurement)?;
    for review in [original, measurement] {
        for side in Kind::read(review)?.sides() {
            let other = &review["scopes"][*side];
            if redis_overlap(&candidate["redis"], &other["redis"])
                || candidate["scope_id"] == other["scope_id"]
            {
                return Err("后继 scope 或 Redis 范围与已有资源重叠".into());
            }
        }
        for role in ["source", "protected_target"] {
            if review["reference"][role]["scope_id"] == scope.as_str() {
                return Err("后继范围碰到参考资源".into());
            }
        }
    }
    let prefixes = BUCKETS
        .iter()
        .map(|&bucket| (bucket.to_owned(), json!(scope.object_prefix())))
        .collect::<Map<_, _>>();
    Ok(
        json!({"candidate":candidate,"future_root":root,"object_prefixes":prefixes,
        "sentinel_key":format!("ryframe:devex-fresh:{scope}:sentinel")}),
    )
}

fn redis_overlap(left: &Value, right: &Value) -> bool {
    left["url"] == right["url"] && left["namespace"] == right["namespace"]
}

fn database_key(database: &Value) -> Result<(Uuid, String)> {
    let server = Uuid::parse_str(text(&database["expected_server_uuid"], "数据库 UUID")?)?;
    let name = text(&database["database"], "数据库名称")?;
    if server.is_nil() || name.len() > 64 {
        return Err("数据库 UUID 无效或名称过长".into());
    }
    Ok((server, name.to_ascii_lowercase()))
}

fn databases(selected: &Value) -> Result<&[Value]> {
    Ok(selected["databases"].as_array().ok_or("缺少已登记四库")?)
}

fn check_databases(
    candidate: &Value,
    previous: &Value,
    original: &Value,
    measurement: &Value,
) -> Result<()> {
    let mut reserved = BTreeSet::new();
    for side in [
        &original["scopes"]["seed"],
        previous,
        &measurement["scopes"]["candidate"],
    ] {
        for database in databases(side)? {
            reserved.insert(database_key(database)?);
        }
    }
    for database in databases(candidate)? {
        let old = databases(previous)?
            .iter()
            .find(|item| item["key"] == database["key"])
            .ok_or("缺少对应原候选数据库")?;
        if [
            "expected_server_uuid",
            "host",
            "port",
            "connection_file",
            "mode",
        ]
        .iter()
        .any(|&field| database[field] != old[field])
            || !reserved.insert(database_key(database)?)
        {
            return Err("后继数据库与原路由不同或名称在同一实例重叠".into());
        }
    }
    Ok(())
}

fn comparison_path(path: &Path) -> Result<PathBuf> {
    let path = super::portable_path(path);
    let value = path
        .to_str()
        .ok_or("运行根不是 UTF-8")?
        .replace('\\', "/")
        .to_lowercase();
    if value
        .split('/')
        .any(|part| part.ends_with(['.', ' ']) || part.contains('~'))
    {
        return Err("运行根含有 Windows 路径别名".into());
    }
    Ok(PathBuf::from(value))
}

pub(in crate::recovery::fixture_control) fn check_root(
    execution: &Path,
    root: &Path,
    original: &Value,
    measurement: &Value,
) -> Result<()> {
    let leaf = root
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("后继根名称无效")?;
    let parent = execution.join(".local-tests/reference-fixture");
    let device = leaf
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let expected = parent.join(leaf);
    if !root.is_absolute()
        || root.parent() != Some(parent.as_path())
        || root
            .to_str()
            .ok_or("后继运行根不是 UTF-8")?
            .replace('\\', "/")
            != expected
                .to_str()
                .ok_or("原执行根不是 UTF-8")?
                .replace('\\', "/")
        || !leaf
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || matches!(device.as_str(), "con" | "aux" | "prn" | "nul" | "secrets")
        || (device.len() == 4
            && (device.starts_with("com") || device.starts_with("lpt"))
            && device.as_bytes()[3].is_ascii_digit())
    {
        return Err("后继必须是原参考夹具下无别名的独立直接子目录".into());
    }
    let new = comparison_path(root)?;
    for review in [original, measurement] {
        let old = comparison_path(Path::new(text(&review["future_root"], "已登记根")?))?;
        if old.starts_with(&new) || new.starts_with(old) {
            return Err("后继根与既有运行根重叠".into());
        }
    }
    Ok(())
}

pub(in crate::recovery::fixture_control) fn disjoint_output(
    output: &Path,
    old_work: &Path,
    original: &Value,
    measurement: &Value,
    candidate_root: &Path,
) -> Result<()> {
    let output = comparison_path(output)?;
    let candidate = comparison_path(candidate_root)?;
    let overlap = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
    if overlap(&output, &candidate) {
        return Err("后继审阅输出与新运行根重叠".into());
    }
    for path in [
        old_work,
        Path::new(text(&original["future_root"], "原运行根")?),
        Path::new(text(&measurement["future_root"], "测量运行根")?),
    ] {
        let reserved = comparison_path(path)?;
        if overlap(&output, &reserved) || overlap(&candidate, &reserved) {
            return Err("后继审阅输出或新运行根与失败工作、原运行根或测量根重叠".into());
        }
    }
    Ok(())
}

pub(super) fn publish(
    backend: &Path,
    options: &crate::cli::FixtureCandidateSuccessor,
) -> Result<Value> {
    use super::request_review::candidate::{SuccessorInputs, validate_successor};
    use crate::local_test_path::{LocalTestPathKind, validate_local_test_path};
    use crate::recovery::clone::native::{digest, json as document};

    let origin = super::successor_origin::verify(
        backend,
        &options.original_review,
        &options.failed_output,
        &options.measurement_review,
    )?;
    let inputs = SuccessorInputs {
        original: &origin.original,
        measurement: &origin.measurement,
        original_review: &origin.original_review,
        measurement_review: &origin.measurement_review,
        failed_output: &origin.failed_output,
    };
    let output = &options.output;
    let root = &options.candidate_root;
    let validate_paths = || -> Result<()> {
        disjoint_output(
            output,
            &origin.old_work,
            inputs.original,
            inputs.measurement,
            root,
        )?;
        validate_local_test_path(root, backend, LocalTestPathKind::NewDirectory)?;
        super::validate_output(output, backend)?;
        let parent = output.parent().ok_or("后继审阅输出缺少父目录")?;
        super::path_text_canonical(parent, "后继审阅输出父目录")?;
        let name = output
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("后继审阅文件名无效")?;
        if name.contains([':', '\\', '/']) || name.ends_with(['.', ' ']) {
            return Err("后继审阅输出不允许路径别名或备用数据流".into());
        }
        Ok(())
    };
    validate_paths()?;
    let target = project(
        inputs.original,
        inputs.measurement,
        &options.id,
        root,
        options.ports,
    )?;
    let mut draft = inputs.original.clone();
    draft
        .as_object_mut()
        .ok_or("原审阅必须是对象")?
        .remove("preflight");
    draft["format_version"] = json!(2);
    draft["ready_for_execution"] = json!(false);
    draft["scopes"]["candidate"] = target["candidate"].clone();
    draft["successor"] = json!({
        "id":options.id,"candidate_root":root,"ports":options.ports,
        "original_review":inputs.original_review,"measurement_review":inputs.measurement_review,
        "failed_output":inputs.failed_output,
        "previous_candidate_sha256":digest::plan_hash(&inputs.original["scopes"]["candidate"])?,
    });
    if validate_successor(&draft, "candidate", &inputs)? != target
        || serde_json::to_vec_pretty(&draft)?.len() as u64 >= super::MAX_RECEIPT_BYTES
    {
        return Err("后继资源无法重算或审阅超过大小限制".into());
    }
    origin.check()?;
    validate_paths()?;
    let result = (|| -> Result<Value> {
        document::publish_new(output, &draft, "后继候选非执行审阅")?;
        let saved = super::read_controlled_json(output, "后继审阅")?;
        if saved != draft || validate_successor(&saved, "candidate", &inputs)? != target {
            return Err("后继候选审阅发布后不一致；保留现场，禁止覆盖".into());
        }
        validate_local_test_path(root, backend, LocalTestPathKind::NewDirectory)?;
        Ok(
            json!({"status":"projected","ready_for_execution":false,"remote_writes":0,
            "review":super::file_binding(output,"后继候选审阅")?}),
        )
    })();
    match (result, origin.check()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(after)) => Err(format!("后继审阅发布后原件核验失败，禁止采用：{after}").into()),
        (Err(error), Err(after)) => Err(format!("{error}；后验同时失败：{after}").into()),
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/fixture_control/successor_scope.rs"]
mod tests;
