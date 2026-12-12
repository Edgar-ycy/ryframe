//! 正式候选关系先登记真实 seed 和本地候选配置，初始化后重新核对同一目标。
use super::*;
use crate::recovery::fixture_control::request::{CandidateConfiguration, candidate_configuration};
use request_review::Kind;

const KIND: &str = "ryframe-candidate-recovery-review-successor";

pub(in crate::recovery) fn is_candidate(value: &Value) -> bool {
    value["kind"] == KIND
}

pub(super) fn load(backend: &Path, value: &Value) -> Result<Value> {
    document::exact(
        value,
        &[
            "format_version",
            "kind",
            "id",
            "source_result",
            "source_registration",
            "predecessor_review",
            "predecessor_request",
            "successor_review",
            "candidate_environment",
            "candidate_target_sha256",
            "collision_projection",
            "relationship_sha256",
            "remote_writes",
            "restore_qualified",
        ],
        "正式候选审阅关系",
    )?;
    let rebuilt = build_candidate(backend, value)?;
    if rebuilt != *value {
        return Err("正式候选审阅关系与原来源、目标配置或碰撞投影不同".into());
    }
    Ok(rebuilt)
}

pub(in crate::recovery) fn build_candidate(backend: &Path, inputs: &Value) -> Result<Value> {
    input::name(document::text(&inputs["id"], "正式候选关系 ID")?)?;
    let source = registered_source(backend, &inputs["source_result"])?;
    let previous = read_canonical(backend, &inputs["predecessor_review"])?;
    let previous_kind = Kind::read(&previous)?;
    if previous_kind == Kind::B1RuntimeMeasurement {
        return Err("正式候选前驱必须绑定真实 seed 审阅".into());
    }
    predecessor(backend, &previous)?;
    let seed = read_canonical(backend, &inputs["predecessor_request"])?;
    if seed["side"] != "seed" {
        return Err("正式候选关系前驱请求必须是原 seed".into());
    }
    target_verify::binding_request::validate(backend, &seed, &inputs["predecessor_review"])?;
    let current = read_canonical(backend, &inputs["successor_review"])?;
    if Kind::read(&current)? != Kind::CandidateRecovery {
        return Err("正式候选关系需要正式候选双侧审阅".into());
    }
    ready(backend, &current, true)?;
    let configured = prepared(backend, inputs)?;
    let bootstrap = Path::new(document::text(
        &configured.binding["path"],
        "正式候选环境收据",
    )?);
    let environment = bootstrap.parent().ok_or("正式候选环境缺少父目录")?;
    let collision = collision(&previous, previous_kind, &current, environment)?;
    for field in [
        "predecessor_review",
        "predecessor_request",
        "successor_review",
    ] {
        read_canonical(backend, &inputs[field])?;
    }
    configured.check()?;
    common::bound_file(backend, &inputs["source_result"], "正式候选来源结果")?;
    common::bound_file(backend, &source["registration"], "正式候选来源登记")?;
    let mut value = json!({
        "format_version":1, "kind":KIND, "id":inputs["id"], "source_result":inputs["source_result"],
        "source_registration":source["registration"], "predecessor_review":inputs["predecessor_review"],
        "predecessor_request":inputs["predecessor_request"], "successor_review":inputs["successor_review"],
        "candidate_environment":configured.binding, "candidate_target_sha256":digest::plan_hash(&configured.target)?,
        "collision_projection":collision, "remote_writes":0, "restore_qualified":false,
    });
    value["relationship_sha256"] = json!(digest::plan_hash(&value)?);
    Ok(value)
}

fn collision(
    previous: &Value,
    previous_kind: Kind,
    current: &Value,
    environment: &Path,
) -> Result<Value> {
    let mut predecessor = side_projection(previous, "predecessor", previous_kind.sides())?;
    let mut successor = side_projection(current, "successor", Kind::CandidateRecovery.sides())?;
    add_path(
        &mut successor,
        "successor.candidate-environment",
        &json!(environment),
    )?;
    for projection in [&mut predecessor, &mut successor] {
        normalize_databases(projection)?;
        sort_projection(projection)?;
    }
    require_disjoint(&predecessor, &successor)?;
    Ok(json!({"predecessor":predecessor,"successor":successor}))
}

pub(super) fn normalize_databases(projection: &mut Value) -> Result<()> {
    let databases = projection["databases"]
        .as_array_mut()
        .ok_or("正式候选碰撞投影缺少数据库")?;
    for entry in databases {
        let identity = document::text(&entry["identity"], "正式候选物理数据库")?;
        let (uuid, name) = identity
            .split_once(':')
            .ok_or("正式候选物理数据库缺少服务器身份")?;
        entry["identity"] = json!(format!("{}:{name}", uuid::Uuid::parse_str(uuid)?));
    }
    Ok(())
}

fn prepared(backend: &Path, relation: &Value) -> Result<CandidateConfiguration> {
    let descriptor = &relation["candidate_environment"];
    let path = bound(backend, descriptor, "正式候选私有环境")?;
    let configured = candidate_configuration(backend, &path, &relation["successor_review"])?;
    if configured.binding != *descriptor {
        return Err("正式候选环境不是关系绑定的原准备收据".into());
    }
    Ok(configured)
}

pub(in crate::recovery) fn candidate_environment(
    backend: &Path,
    relation: &Value,
) -> Result<CandidateConfiguration> {
    if !is_candidate(relation) {
        return Err("正式候选操作只能使用正式候选审阅关系".into());
    }
    let configured = prepared(backend, relation)?;
    if relation["candidate_target_sha256"] != digest::plan_hash(&configured.target)? {
        return Err("正式候选配置投影与审阅关系不同".into());
    }
    Ok(configured)
}

pub(in crate::recovery) fn admit_target(
    backend: &Path,
    request: &Value,
    environment: &Value,
) -> Result<()> {
    let original = super::super::load(backend, &request["candidate_relationship"])?;
    let configured = candidate_environment(backend, &original["review_successor"])?;
    configured.check_request(request, environment)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_physical_database_collision_detects_uuid_aliases() {
        let mut old = json!({"scopes":[],"redis":[],"objects":[],"paths":[],"sockets":[],
            "databases":[{"identity":"A17865E0D5BB4FDB9242B84585E72871:old_seed"}]});
        let mut candidate = old.clone();
        candidate["databases"][0]["identity"] = json!("a17865e0-d5bb-4fdb-9242-b84585e72871:other");
        normalize_databases(&mut old).unwrap();
        normalize_databases(&mut candidate).unwrap();
        assert!(require_disjoint(&old, &candidate).is_ok());
        candidate["databases"][0]["identity"] =
            json!("a17865e0-d5bb-4fdb-9242-b84585e72871:old_seed");
        assert!(require_disjoint(&old, &candidate).is_err());
    }

    #[test]
    fn candidate_relationship_rejects_a_legacy_request_set() {
        let value = json!({"format_version":1,"kind":KIND,"id":"candidate-v1",
            "source_result":null,"source_registration":null,"predecessor_review":null,
            "predecessor_request":null,"successor_review":null,"candidate_environment":null,
            "candidate_target_sha256":null,"collision_projection":null,"relationship_sha256":null,
            "remote_writes":0,"restore_qualified":false,"requests":{"base":null}});
        assert!(
            super::load(Path::new("."), &value)
                .unwrap_err()
                .to_string()
                .contains("正式候选审阅关系")
        );
    }
}
