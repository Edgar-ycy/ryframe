use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{
    Result,
    cli::{FixtureRelationshipMode, FixtureSuccessorRelationship},
    recovery::clone::native::{
        cache::binding::source::relationship, json as document, resources::common,
    },
};

use super::output_value;
#[cfg(windows)]
#[path = "successor/dual_restart.rs"]
pub(in crate::recovery) mod dual_restart;
#[cfg(windows)]
#[path = "successor/dual_terminal.rs"]
pub(in crate::recovery) mod dual_terminal;
#[path = "successor/expired.rs"]
pub(super) mod expired;
#[path = "successor/expired_product.rs"]
mod expired_product;
#[path = "successor/expired_registry.rs"]
mod expired_registry;
#[path = "successor/measurement.rs"]
pub(crate) mod measurement;
#[cfg(windows)]
#[path = "successor/measurement_restart.rs"]
pub(in crate::recovery) mod measurement_restart;
#[cfg(windows)]
#[path = "successor/reboot_start.rs"]
pub(in crate::recovery) mod reboot_start;
#[cfg(windows)]
#[path = "successor/reboot_terminal.rs"]
pub(in crate::recovery) mod reboot_terminal;

#[path = "successor/arm.rs"]
pub(super) mod arm;
#[path = "successor/arm_input.rs"]
pub(in crate::recovery) mod arm_input;
#[path = "successor/arm_target.rs"]
pub(crate) mod arm_target;

pub(super) fn publish_relationship(
    root: &Path,
    options: &FixtureSuccessorRelationship,
) -> Result<Value> {
    output_value(&options.output, root, "successor relationship 输出")?;
    let output = options.output.components().collect::<PathBuf>();
    let source = common::common_file(root, &options.source_result, "successor 来源结果")?
        .components()
        .collect::<PathBuf>();
    let bind = |path: &Path| relationship::canonical_binding(root, path);
    let mut inputs = json!({
        "id": options.id, "source_result": common::binding(&source)?,
        "predecessor_review": bind(&options.predecessor_review)?,
        "predecessor_request": bind(&options.predecessor_request)?,
        "successor_review": bind(&options.successor_review)?,
    });
    let value = match &options.mode {
        FixtureRelationshipMode::Historical {
            seed,
            base,
            candidate,
        } => {
            inputs["requests"] =
                json!({"seed":bind(seed)?,"base":bind(base)?,"candidate":bind(candidate)?});
            relationship::build(root, &inputs)?
        }
        FixtureRelationshipMode::CandidateRecovery { environment } => {
            let observed = crate::recovery::clone::native::cache::binding::source::published(
                root,
                &inputs["source_result"],
            )?;
            if observed["seed_target"]["review"] != inputs["predecessor_review"]
                || document::read(&options.predecessor_request)? != observed["seed_target"]
            {
                return Err("正式候选关系必须绑定已经登记的原 seed 审阅与请求".into());
            }
            inputs["candidate_environment"] =
                arm::file_binding(root, environment, "正式候选私有环境")?;
            relationship::build_candidate(root, &inputs)?
        }
    };
    document::write_new(&output, &value)?;
    let published = common::binding(&output)?;
    if relationship::load(root, &published)? != value {
        return Err("successor 证据发布后无法重算；保留原输出，禁止重放".into());
    }
    Ok(json!({
        "status":if relationship::is_candidate(&value) {
            "candidate_recovery_relationship_published"
        } else { "seed_review_successor_published" },
        "relationship_sha256":value["relationship_sha256"],
        "remote_writes":0,
    }))
}
pub(in crate::recovery) use expired_product::verify_timeout;
pub(in crate::recovery) use expired_registry::observe_failed;
#[cfg(windows)]
pub(in crate::recovery) use expired_registry::review_timeout;
