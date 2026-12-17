//! 从原直建 seed 正式导出派生同一审阅下的隔离候选关系。
use super::*;
use crate::recovery::{
    clone::native::export::candidate_direct::{Published, read_published},
    fixture_control::request::{CandidateConfiguration, candidate_configuration},
};

pub(in crate::recovery) const DIRECT_KIND: &str = "ryframe-candidate-direct-relationship";

pub(in crate::recovery) fn is_direct(value: &Value) -> bool {
    value["kind"] == DIRECT_KIND
}

pub(in crate::recovery) fn publish(
    backend: &Path,
    review: &Path,
    environment: &Path,
    result: &Path,
    id: &str,
    output: &Path,
) -> Result<Value> {
    use crate::local_test_path::{LocalTestPathKind, validate_local_test_path};
    validate_local_test_path(output, backend, LocalTestPathKind::OutputFile)?;
    let review = common::common_file(backend, review, "候选直建审阅")?;
    let mut review_binding = common::binding(&review)?;
    review_binding["canonical_sha256"] = json!(digest::plan_hash(&document::read(&review)?)?);
    let configured = candidate_configuration(backend, environment, &review_binding)?;
    let source = read_published(backend, &common::binding(result)?)?;
    let value = build(
        backend,
        &json!({"id":id,"review":review_binding,"candidate_environment":configured.binding}),
        &source,
    )?;
    let output_text = output.to_string_lossy();
    for side in ["seed", "candidate"] {
        for entry in document::array(&value["collision_projection"][side]["paths"], "原碰撞路径")?
        {
            let identity = document::text(&entry["identity"], "原碰撞路径")?;
            if paths_overlap(identity, &output_text) {
                return Err("候选直建关系输出与现场归属路径重叠".into());
            }
        }
    }
    document::write_new(output, &value)?;
    let saved = common::binding(output)?;
    direct_bound(backend, &saved, &source)?;
    Ok(json!({"status":"candidate_direct_relationship_published","result":saved,"remote_writes":0}))
}

pub(in crate::recovery) fn direct(backend: &Path, descriptor: &Value) -> Result<Value> {
    let original = read_relation(backend, descriptor)?;
    #[cfg(windows)]
    let export = super::export_window::read(backend, &original["source_export"])?;
    #[cfg(not(windows))]
    let export = read_published(backend, &original["source_export"]["result"])?;
    check_bound(backend, descriptor, &original, &export)
}

pub(in crate::recovery) fn direct_bound(
    backend: &Path,
    descriptor: &Value,
    export: &Published,
) -> Result<Value> {
    let original = read_relation(backend, descriptor)?;
    check_bound(backend, descriptor, &original, export)
}

fn check_bound(
    backend: &Path,
    descriptor: &Value,
    original: &Value,
    export: &Published,
) -> Result<Value> {
    let expected = build(backend, original, export)?;
    if *original != expected
        || common::read_bound(backend, descriptor, "原候选直建关系")? != expected
    {
        return Err("原候选直建关系与正式导出、审阅和初始化前配置不同".into());
    }
    Ok(expected)
}

fn read_relation(backend: &Path, descriptor: &Value) -> Result<Value> {
    let original = common::read_bound(backend, descriptor, "原候选直建关系")?;
    document::exact(
        &original,
        &[
            "format_version",
            "kind",
            "id",
            "review",
            "candidate_environment",
            "candidate_target_sha256",
            "source_export",
            "collision_projection",
            "build_bridges",
            "relationship_sha256",
            "remote_writes",
            "restore_qualified",
        ],
        "原候选直建关系",
    )?;
    if !is_direct(&original) || original["format_version"] != 1 {
        return Err("候选直建关系需要明确的版本和用途".into());
    }
    Ok(original)
}

pub(in crate::recovery) fn build(
    backend: &Path,
    inputs: &Value,
    export: &Published,
) -> Result<Value> {
    input::name(document::text(&inputs["id"], "候选直建关系 ID")?)?;
    let review = request_review::read(backend, &inputs["review"])?;
    let admission = common::read_bound(
        backend,
        &export.stop["candidate_admission"],
        "原候选直建来源准入意图",
    )?;
    if request_review::Kind::read(&review)? != request_review::Kind::CandidateRecovery
        || review["workspace"] != json!(backend)
        || admission["admission"]["review"] != inputs["review"]
        || export.request["source"]["scope_id"] != review["scopes"]["seed"]["scope_id"]
        || admission["admission"]["scope_id"] != review["scopes"]["seed"]["scope_id"]
    {
        return Err("候选直建关系只接受同一审阅、同代 STOP 和原 seed 正式导出".into());
    }
    let configured = read_configuration(backend, inputs)?;
    let projection = projections(&review, &configured.binding)?;
    let mut value = json!({
        "format_version":1,"kind":DIRECT_KIND,"id":inputs["id"],"review":inputs["review"],
        "candidate_environment":configured.binding,"candidate_target_sha256":digest::plan_hash(&configured.target)?,
        "source_export":export.identity,"collision_projection":projection,"build_bridges":[],
        "remote_writes":0,"restore_qualified":false,
    });
    value["relationship_sha256"] = json!(digest::plan_hash(&value)?);
    configured.check()?;
    common::bound_file(backend, &export.identity["result"], "原候选直建导出")?;
    Ok(value)
}

fn projections(review: &Value, environment: &Value) -> Result<Value> {
    let mut seed = scope_projection(review, "direct-seed", &["seed"])?;
    let mut candidate = scope_projection(review, "direct-candidate", &["candidate"])?;
    let path = Path::new(document::text(&environment["path"], "候选私有环境")?);
    let root = path.parent().ok_or("候选私有环境缺少父目录")?;
    add_path(&mut candidate, "direct-candidate.environment", &json!(root))?;
    candidate::normalize_databases(&mut seed)?;
    candidate::normalize_databases(&mut candidate)?;
    require_disjoint(&seed, &candidate)?;
    // 同一次审阅的底层服务由两个隔离 scope 共用一次，测量副本另行核对服务边界。
    add_services(&mut seed, review, "direct-seed")?;
    sort_projection(&mut seed)?;
    sort_projection(&mut candidate)?;
    Ok(json!({"seed":seed,"candidate":candidate}))
}

fn read_configuration(backend: &Path, value: &Value) -> Result<CandidateConfiguration> {
    let descriptor = &value["candidate_environment"];
    let file = bound(backend, descriptor, "候选直建私有环境")?;
    let configured = candidate_configuration(backend, &file, &value["review"])?;
    if configured.binding != *descriptor {
        return Err("候选直建关系未使用原私有配置收据".into());
    }
    Ok(configured)
}

pub(in crate::recovery) fn direct_candidate_environment(
    backend: &Path,
    relation: &Value,
) -> Result<CandidateConfiguration> {
    if !is_direct(relation) {
        return Err("目标操作需要同一正式候选直建关系".into());
    }
    let configured = read_configuration(backend, relation)?;
    if relation["candidate_target_sha256"] != digest::plan_hash(&configured.target)? {
        return Err("正式候选直建目标与初始化前配置不同".into());
    }
    Ok(configured)
}

pub(in crate::recovery) fn require_direct_measurement_disjoint(
    backend: &Path,
    relation: &Value,
    review: &Value,
) -> Result<Value> {
    if !is_direct(relation)
        || request_review::Kind::read(review)? != request_review::Kind::B1RuntimeMeasurement
        || review["workspace"] != json!(backend)
    {
        return Err("候选性能测量需要单侧审阅和同一原直建关系".into());
    }
    request_review::validate(review)?;
    let mut measurement = side_projection(review, "measurement", &["candidate"])?;
    candidate::normalize_databases(&mut measurement)?;
    for side in ["seed", "candidate"] {
        require_disjoint(&relation["collision_projection"][side], &measurement)?;
    }
    Ok(measurement)
}
