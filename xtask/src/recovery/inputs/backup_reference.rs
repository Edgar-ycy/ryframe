//! 用同一代次的正式导出与停止证据生成备份参考计划，不读取目标运行状态。
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    backup, document,
    domain::{identifier, validate_plan},
    inventory,
    reference::{
        canonical_path_from_parent, new_independent_work_dir, reference_value,
        validate_publication_path,
    },
    reference_configuration::SourceProjection,
};
use crate::{
    Result,
    cli::{CandidateBackupReferenceOptions, RestoreInputSide},
    recovery::{
        clone::native::{cache::binding::source::relationship, target_verify::guard::Inputs},
        runtime::dataset_authority::reads::{self, Window},
        source::evidence::comparison::published::{self, Verified},
    },
};

pub(super) fn build(backend: &Path, options: &CandidateBackupReferenceOptions) -> Result<Value> {
    let window = Window::direct()?;
    window.finish(project(backend, options))
}

fn project(backend: &Path, options: &CandidateBackupReferenceOptions) -> Result<Value> {
    identifier(&options.id)?;
    let work = new_independent_work_dir(backend, &options.work_dir)?;
    reads::optional(&work)?;
    let export = document::read(&options.source_export_result, backend, "正式候选导出发布")?;
    let stop = document::read(&options.source_generation, backend, "正式候选来源停止")?;
    let original = document::read(&options.inventory, backend, "正式候选原始库存")?;
    let guard = Inputs::open([
        export.path.clone(),
        stop.path.clone(),
        original.path.clone(),
    ])?;
    if backup::direct::is_direct(&export.value) {
        let relationship = options
            .candidate_relationship
            .as_deref()
            .ok_or("直建备份参考缺少同一候选关系")?;
        let result = project_direct(
            backend,
            options,
            &work,
            relationship,
            [&export, &stop, &original],
        );
        guard.check()?;
        for input in [&export, &stop, &original] {
            input.assert_unchanged()?;
        }
        return result;
    }
    if options.candidate_relationship.is_some() {
        return Err("候选直建关系不能替代历史共享导出关系".into());
    }
    let publication = published::verified(backend, &document::binding(&export), None)?;
    let relation = &publication.source["review_successor"];
    require_candidate_stop(&publication, &document::binding(&stop))?;
    require_original_inventory(&publication, &original.path)?;
    let candidate = relationship::candidate_environment(backend, relation)?;
    let (_, request) = document::bound_file(
        backend,
        &publication.identity["source_request"],
        "正式候选原来源请求",
    )?;
    if request.value != publication.source["request"] {
        return Err("正式候选备份计划与已发布导出的原来源请求不同".into());
    }
    let source = SourceProjection::load(backend, &request)?;
    let value = reference_value(
        &options.id,
        RestoreInputSide::Candidate,
        &work,
        &source,
        candidate.target.clone(),
    );
    validate_plan(&value, backend)?;
    let protected = protected_paths(&publication, &value, [&export, &stop, &original, &request])?;
    require_safe_publication(options, &work, &protected)?;
    let inventory = with_backup_id(&original.value, &value["id"])?;
    inventory::validate(&value, &inventory)?;
    backup::verify_published_source(
        backend,
        &value,
        &inventory,
        &document::binding(&stop),
        &publication,
        false,
    )?;
    source.assert_unchanged(backend, &request)?;
    candidate.check()?;
    guard.check()?;
    for input in [export, stop, original, request] {
        input.assert_unchanged()?;
    }
    Ok(value)
}

fn project_direct(
    backend: &Path,
    options: &CandidateBackupReferenceOptions,
    work: &Path,
    relation_path: &Path,
    [export, stop, original]: [&document::Document; 3],
) -> Result<Value> {
    let publication =
        crate::recovery::clone::native::export::candidate_direct::read_published_with_payloads(
            backend,
            &document::binding(export),
            None,
        )?;
    let stopper = document::binding(stop);
    backup::direct::require_inputs(&publication, stop, original)?;
    let relation_file = document::read(relation_path, backend, "同源候选备份参考关系")?;
    let relation =
        relationship::direct_bound(backend, &document::binding(&relation_file), &publication)?;
    if relation != relation_file.value {
        return Err("直建候选备份参考的原关系与已核验文件不同".into());
    }
    let candidate = relationship::direct_candidate_environment(backend, &relation)?;
    let request = super::source::load_candidate(backend, &publication.identity["source_request"])?;
    if request.value != publication.request {
        return Err("直建备份参考使用了不同的原来源请求".into());
    }
    let source = SourceProjection::load(backend, &request)?;
    let value = reference_value(
        &options.id,
        RestoreInputSide::Candidate,
        work,
        &source,
        candidate.target.clone(),
    );
    validate_plan(&value, backend)?;
    let protected = direct_paths(
        &value,
        &relation,
        [export, stop, original, &request, &relation_file],
    )?;
    require_safe_publication(options, work, &protected)?;
    let inventory = with_backup_id(&original.value, &value["id"])?;
    inventory::validate(&value, &inventory)?;
    backup::direct::verify_published(backend, &value, &inventory, &stopper, &publication)?;
    source.assert_unchanged(backend, &request)?;
    candidate.check()?;
    request.assert_unchanged()?;
    relation_file.assert_unchanged()?;
    Ok(value)
}

fn direct_paths(
    plan: &Value,
    relation: &Value,
    [publication, stop, inventory, request, relation_file]: [&document::Document; 5],
) -> Result<Vec<PathBuf>> {
    let root = publication
        .path
        .parent()
        .and_then(Path::parent)
        .ok_or("直建导出缺少固定账本根")?;
    let mut paths = vec![
        publication.path.clone(),
        stop.path.clone(),
        inventory.path.clone(),
        request.path.clone(),
        relation_file.path.clone(),
        root.to_owned(),
    ];
    let stop_root = stop
        .path
        .parent()
        .and_then(Path::parent)
        .ok_or("直建来源缺少原停止账本")?;
    paths.push(stop_root.to_owned());
    let environment =
        document::binding_shape(&relation["candidate_environment"], "冻结候选私有环境")?;
    let env = environment
        .path
        .parent()
        .ok_or("冻结候选私有环境缺少目录")?;
    paths.push(env.to_owned());
    append_collisions(
        &mut paths,
        &relation["collision_projection"],
        &["seed", "candidate"],
    )?;
    append_side_paths(&mut paths, plan)?;
    Ok(paths)
}

fn require_safe_publication(
    options: &CandidateBackupReferenceOptions,
    work: &Path,
    protected: &[PathBuf],
) -> Result<()> {
    deny_overlap(work, protected)?;
    if let Some(output) = &options.publication {
        validate_publication_path(work, &output.output)?;
        let output = canonical_path_from_parent(&output.output, "备份参考计划输出")?;
        deny_overlap(&output, protected)?;
        deny_overlap(&output, &[work.to_owned()])?;
    }
    Ok(())
}

fn require_candidate_stop(publication: &Verified, stop: &Value) -> Result<()> {
    if !relationship::is_candidate(&publication.source["review_successor"]) {
        return Err("正式候选备份参考计划只接受正式候选关系的发布结果".into());
    }
    if publication.identity["source_generation"].is_null()
        || publication.identity["source_generation"] != *stop
        || publication.source["source_generation"] != *stop
    {
        return Err("正式候选备份参考计划必须绑定已发布导出的同一代停止结果".into());
    }
    Ok(())
}

fn require_original_inventory(publication: &Verified, actual: &Path) -> Result<()> {
    let export = document::binding_shape(&publication.identity["export"], "正式候选冻结导出")?;
    let expected = export
        .path
        .parent()
        .ok_or("正式候选导出缺少固定库存目录")?
        .join("inventory-before.json");
    if expected != actual {
        return Err("正式候选备份必须读取原导出目录固定的 inventory-before.json".into());
    }
    Ok(())
}

fn with_backup_id(raw: &Value, id: &Value) -> Result<Value> {
    let mut inventory = document::object(raw, "正式候选原始库存")?.clone();
    if inventory.insert("id".into(), id.clone()).is_some() {
        return Err("正式候选备份参考计划只接受未写入备份 ID 的原始库存".into());
    }
    Ok(Value::Object(inventory))
}

fn protected_paths(
    publication: &Verified,
    plan: &Value,
    inputs: [&document::Document; 4],
) -> Result<Vec<PathBuf>> {
    let mut protected = inputs
        .into_iter()
        .map(|paper| paper.path.clone())
        .collect::<Vec<_>>();
    protected.push(protected_path(&publication.source["directory"])?);
    protected.push(protected_path(
        &publication.identity["review_successor"]["path"],
    )?);
    let collision = &publication.source["review_successor"]["collision_projection"];
    append_collisions(&mut protected, collision, &["predecessor", "successor"])?;
    append_side_paths(&mut protected, plan)?;
    Ok(protected)
}

fn protected_path(value: &Value) -> Result<PathBuf> {
    Ok(PathBuf::from(document::text(
        value,
        "正式候选备份受保护路径",
    )?))
}

fn append_collisions(paths: &mut Vec<PathBuf>, collision: &Value, roles: &[&str]) -> Result<()> {
    for role in roles {
        for resource in document::array(&collision[*role]["paths"], "正式候选碰撞路径")? {
            paths.push(protected_path(&resource["identity"])?);
        }
    }
    Ok(())
}

fn append_side_paths(paths: &mut Vec<PathBuf>, plan: &Value) -> Result<()> {
    for role in ["source", "target"] {
        paths.push(protected_path(&plan[role]["runtime_dir"])?);
        paths.push(protected_path(
            &plan[role]["s3"]["configuration"]["directory"],
        )?);
        for database in document::array(&plan[role]["databases"], "正式候选四库")? {
            paths.push(protected_path(&database["defaults_file"])?);
        }
    }
    Ok(())
}

fn deny_overlap(path: &Path, protected: &[PathBuf]) -> Result<()> {
    if protected.iter().any(|input| {
        let input = input
            .canonicalize()
            .map(|path| crate::recovery::fixture_control::portable_path(&path))
            .unwrap_or_else(|_| input.clone());
        relationship::paths_overlap(&path.to_string_lossy(), &input.to_string_lossy())
    }) {
        return Err("备份参考计划输出或工作目录与已登记资源、配置或原件重叠".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recovery::inputs::{arm, reference_configuration::TargetProjection};
    use serde_json::json;

    #[test]
    fn candidate_backup_requires_candidate_export_and_same_stop_binding() {
        let stop = json!({"path":"original-stop","bytes":20,"sha256":"a".repeat(64)});
        let mut publication = Verified {
            identity: json!({"source_generation":stop}),
            source: json!({"source_generation":stop,"review_successor":{"kind":"devex-clone-seed-review-successor"}}),
            state: Value::Null,
        };
        assert!(require_candidate_stop(&publication, &stop).is_err());
        publication.source["review_successor"]["kind"] =
            json!("ryframe-candidate-recovery-review-successor");
        assert!(require_candidate_stop(&publication, &stop).is_ok());
        let mut same_bytes_at_another_path = stop.clone();
        same_bytes_at_another_path["path"] = json!("replacement-stop");
        assert!(require_candidate_stop(&publication, &same_bytes_at_another_path).is_err());
        publication.source["source_generation"] = Value::Null;
        assert!(require_candidate_stop(&publication, &stop).is_err());
        assert!(with_backup_id(&json!({"id":"supplied"}), &json!("formal")).is_err());
        let directory = crate::workspace::root_dir().join(".local-tests/candidate-export");
        publication.identity["export"] = json!({"path":directory.join("export.json"),
            "bytes":20,"sha256":"b".repeat(64)});
        assert!(
            require_original_inventory(&publication, &directory.join("inventory-before.json"))
                .is_ok()
        );
        assert!(
            require_original_inventory(&publication, &directory.join("inventory-copy.json"))
                .is_err()
        );
    }

    #[test]
    fn plain_backup_reference_has_the_same_source_and_target_as_a_later_candidate_plan()
    -> Result<()> {
        let fixture = crate::recovery_inputs_fixture::Fixture::new();
        let (reference_plan, target_plan) = fixture.candidate_plans();
        let existing = document::read(&reference_plan, &fixture.backend, "正常候选计划")?.value;
        let target = document::read(&target_plan, &fixture.backend, "正常候选目标")?.value;
        let arm_file = Path::new(target["arm_input"]["path"].as_str().unwrap());
        let fresh = Path::new(target["fresh_target"]["verify"]["path"].as_str().unwrap());
        let (arm, _) = arm::load(&fixture.backend, arm_file, fresh, "candidate")?;
        let source = SourceProjection::load(&fixture.backend, &arm.source_request)?;
        let configured = TargetProjection::load(&arm.target)?;
        let selected = &arm.target.selected;
        let prior_target = json!({
            "scope_id":selected["scope_id"], "runtime_dir":selected["runtime_dir"],
            "api_url":selected["api_url"], "worker_ready_url":selected["worker_ready_url"],
            "frontend_url":selected["frontend_url"], "s3":configured.target["s3"],
            "databases":arm.target.document.value["target"]["databases"],
        });
        let work = fixture.root.join("different-backup-work");
        let prior = reference_value(
            existing["id"].as_str().unwrap(),
            RestoreInputSide::Candidate,
            &work,
            &source,
            prior_target,
        );
        validate_plan(&prior, &fixture.backend)?;
        assert_eq!(prior["work_dir"], json!(work));
        assert_ne!(prior["work_dir"], existing["work_dir"]);
        for field in [
            "format_version",
            "id",
            "source",
            "tools",
            "target",
            "target_side",
        ] {
            assert_eq!(prior[field], existing[field], "{field}");
        }
        assert!(!work.exists());
        Ok(())
    }
}
