//! 签发及核验候选后继的离线关系。旧 STOP 和旧候选关系始终由原直建流程核验。
use super::*;
use crate::{
    cli::SourceCandidateRelationshipOptions,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::target_verify::guard::Inputs,
        fixture_control::environment::SuccessorConfiguration, inputs::document as receipt_io,
        inputs::publish::publish_verified,
    },
};

const KIND: &str = "ryframe-candidate-successor-relationship";

pub(in crate::recovery) fn publish(
    root: &Path,
    options: &SourceCandidateRelationshipOptions,
    original_path: &Path,
    environment_sha256: &str,
) -> Result<Value> {
    input::name(&options.id)?;
    let output = validate_local_test_path(&options.output, root, LocalTestPathKind::OutputFile)?;
    let original = common::binding(&common::common_file(root, original_path, "原直建关系")?)?;
    let export = common::binding(&common::common_file(
        root,
        &options.source_export_result,
        "原正式导出",
    )?)?;
    let receipt = common::common_file(root, &options.environment, "已签收后继配置")?;
    let environment = common::binding(&receipt)?;
    if environment["sha256"] != environment_sha256 {
        return Err("指定配置与已签收的文件摘要不符".into());
    }
    let receipt = common::bound_file(root, &environment, "已签收后继配置")?;
    let configuration = SuccessorConfiguration::read(root, &options.review, &receipt)
        .map_err(|_| "后继候选审阅、配置内容、私有权限或来源核验失败")?;
    configuration.protect_output(&output)?;
    if configuration.original_relationship_binding() != &original
        || configuration.binding() != environment
    {
        return Err("指定关系或配置未绑定原路径、字节数和摘要".into());
    }
    let build = || {
        rebuild(
            root,
            &output,
            &options.id,
            &original,
            &export,
            &configuration,
        )
    };
    let expected = build()?;
    let mut first = true;
    publish_verified(&output, &expected, || {
        configuration
            .check(root)
            .map_err(|_| "后继审阅、配置或原证据已变化")?;
        if std::mem::take(&mut first) {
            return Ok(true);
        }
        // 复验原导出、STOP 与旧配置，不借用任何活动恢复窗口。
        let rebuilt = build()?;
        verify_receipt(&rebuilt, &expected)?;
        configuration
            .finish(root)
            .map_err(|_| "后继来源、配置或维护构建终检失败")?;
        Ok(true)
    })?;
    let binding = common::binding(&output)?;
    let saved = common::read_bound(root, &binding, "已封口候选后继关系")?;
    verify_receipt(&saved, &expected)?;
    Ok(
        json!({"status":"candidate_successor_relationship_published","result":binding,
        "ready_for_execution":false,"remote_writes":0,"restore_qualified":false}),
    )
}

fn rebuild(
    root: &Path,
    output: &Path,
    id: &str,
    original: &Value,
    export: &Value,
    configuration: &SuccessorConfiguration,
) -> Result<Value> {
    let receipt = configuration.binding();
    let receipt_path = Path::new(document::text(&receipt["path"], "已签收配置路径")?);
    let previous = direct(root, original)?;
    if previous["source_export"]["result"] != *export || previous["id"] == id {
        return Err("后继须绑定原唯一正式导出并使用独立关系 ID".into());
    }
    let measurement =
        require_direct_measurement_disjoint(root, &previous, configuration.measurement())?;
    let projection = configuration.projection();
    let candidate = candidate_projection(projection, receipt_path)?;
    let collision = collisions(&previous["collision_projection"], &measurement, &candidate)?;
    for side in ["seed", "previous_candidate", "measurement", "candidate"] {
        for item in document::array(&collision[side]["paths"], "后继保护路径")? {
            if paths_overlap(
                document::text(&item["identity"], "受保护路径")?,
                &output.to_string_lossy(),
            ) {
                return Err("后继关系输出与受保护路径重叠".into());
            }
        }
    }
    project(
        id,
        original,
        &previous,
        &configuration.review()?,
        &receipt,
        projection,
        &collision,
    )
}

/// 只在调用方持有的原签收描述符上重新核验，不产生 fresh 准入或执行授权。
pub(in crate::recovery) fn read(root: &Path, descriptor: &Value) -> Result<Value> {
    let binding = receipt_io::binding_shape(descriptor, "原候选后继关系")?;
    let path = validate_local_test_path(&binding.path, root, LocalTestPathKind::ExistingFile)?;
    let normalized = path.components().collect::<PathBuf>();
    if descriptor["path"] != manifest::path_text(&normalized, "后继关系")?
        || binding.bytes > receipt_io::MAX_JSON_BYTES
        || std::fs::symlink_metadata(&path)?.len() != binding.bytes
    {
        return Err("后继关系路径拼写或原件长度不符".into());
    }
    let held = Inputs::open([path.clone()])?;
    let saved = sealed(root, descriptor)?;
    let value = &saved.value;
    let id = document::text(&value["id"], "后继关系 ID")?;
    input::name(id)?;
    let environment = &value["candidate_environment"];
    let receipt = common::bound_file(root, environment, "已签收后继配置")?;
    let review = Path::new(document::text(&value["review"]["path"], "后继审阅路径")?);
    let configuration = SuccessorConfiguration::read(root, review, &receipt)
        .map_err(|_| "后继候选审阅、配置内容、私有权限或来源核验失败")?;
    configuration.protect_output(&path)?;
    if configuration.binding() != *environment
        || configuration.review()? != value["review"]
        || configuration.original_relationship_binding() != &value["original_relationship"]
    {
        return Err("后继关系的原始关系、配置或审阅绑定不符".into());
    }
    let expected = rebuild(
        root,
        &path,
        id,
        configuration.original_relationship_binding(),
        &value["source_export"]["result"],
        &configuration,
    )?;
    verify_receipt(value, &expected)?;
    configuration
        .finish(root)
        .map_err(|_| "后继来源、配置或维护构建终检失败")?;
    saved.assert_unchanged()?;
    held.check()?;
    Ok(expected)
}

fn sealed(root: &Path, descriptor: &Value) -> Result<receipt_io::Document> {
    let (_, saved) = receipt_io::bound_file(root, descriptor, "已封口候选后继关系")?;
    if common::link_count_for(&saved.path, &std::fs::symlink_metadata(&saved.path)?)? != 1
        || saved.raw != receipt_io::canonical_bytes(&saved.value)?
        || saved.value["kind"] != KIND
        || saved.value["format_version"] != 2
        || saved.value["ready_for_execution"] != false
        || saved.value["remote_writes"] != 0
        || saved.value["restore_qualified"] != false
    {
        return Err("候选后继关系不是已封口的第二版非执行原件".into());
    }
    let mut body = saved.value.clone();
    let hash = body
        .as_object_mut()
        .and_then(|v| v.remove("relationship_sha256"))
        .ok_or("缺少后继关系规范摘要")?;
    if hash != digest::plan_hash(&body)? {
        return Err("后继关系规范摘要不符".into());
    }
    Ok(saved)
}

fn candidate_projection(projection: &Value, receipt: &Path) -> Result<Value> {
    let review = json!({"scopes":{"candidate":projection["candidate"]}});
    let mut selected = scope_projection(&review, "successor", &["candidate"])?;
    candidate::normalize_databases(&mut selected)?;
    add_path(&mut selected, "successor.root", &projection["future_root"])?;
    add_path(
        &mut selected,
        "successor.environment",
        &json!(receipt.parent().ok_or("后继配置目录缺失")?),
    )?;
    sort_projection(&mut selected)?;
    Ok(selected)
}

fn collisions(previous: &Value, measurement: &Value, selected: &Value) -> Result<Value> {
    for existing in [&previous["seed"], &previous["candidate"], measurement] {
        require_disjoint(existing, selected)?;
    }
    Ok(
        json!({"seed":previous["seed"],"previous_candidate":previous["candidate"],
        "measurement":measurement,"candidate":selected}),
    )
}

fn project(
    id: &str,
    original: &Value,
    previous: &Value,
    review: &Value,
    environment: &Value,
    projection: &Value,
    collision: &Value,
) -> Result<Value> {
    let selected = &projection["candidate"];
    let mut value = json!({
        "format_version":2,"kind":KIND,"id":id,
        "original_relationship":original,"original_review":previous["review"],
        "review":review,"candidate_environment":environment,
        "source_export":previous["source_export"],"collision_projection":collision,
        "projection_sha256":digest::plan_hash(projection)?,
        "target":{"scope_id":selected["scope_id"],"runtime_dir":selected["runtime_dir"],
            "identity_ledger":selected["identity_ledger"],"object_prefixes":projection["object_prefixes"],
            "redis_namespace":selected["redis"]["namespace"],"sentinel_key":projection["sentinel_key"]},
        "ready_for_execution":false,"remote_writes":0,"restore_qualified":false
    });
    value["relationship_sha256"] = json!(digest::plan_hash(&value)?);
    Ok(value)
}

fn verify_receipt(saved: &Value, expected: &Value) -> Result<()> {
    // 完整重建值由本次持有的原件产生，不信任收据自报摘要或额外字段。
    if saved != expected {
        return Err("后继关系与原审阅、配置、隔离投影或正式导出不一致".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/relationship_successor.rs"]
mod tests;
