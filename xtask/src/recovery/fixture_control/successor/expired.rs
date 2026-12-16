//! 封存已经闭合外部复制、但仍处在超时 Running 状态的正式候选。
use std::path::Path;

use serde_json::{Value, json};

use super::expired_registry;
use crate::{
    Result,
    cli::FixtureSuccessorCloseExpired,
    recovery::{
        clone::native::cache::{
            binding::source::relationship::paths_overlap, handoff::locks::registered_target,
        },
        inputs::{document, publish::publish_verified},
        runtime::restore_guard::with_completed_candidate,
    },
};

pub(in crate::recovery::fixture_control) fn run(
    backend: &Path,
    options: &FixtureSuccessorCloseExpired,
) -> Result<Value> {
    super::output_value(&options.output, backend, "超时封存收据")?;
    let mut published = with_completed_candidate(
        backend,
        &options.registration,
        |evidence, completed, check| {
            let plan = evidence.reference_plan();
            let work = document::text(&plan["work_dir"], "原恢复工作目录")?;
            let output = options
                .output
                .to_str()
                .ok_or("超时封存输出路径不是 UTF-8")?;
            let target = evidence.arm.observed_target();
            let storage = registered_target(backend, &target.registration, &target.generation)?;
            let storage = storage.to_str().ok_or("原共享存储路径不是 UTF-8")?;
            if paths_overlap(output, work) || paths_overlap(output, storage) {
                return Err("超时封存输出必须与原恢复或共享存储目录分离".into());
            }
            let running = &completed.running().value;
            let finished = completed.completion_observation()?;
            let product_now = expired_registry::observe(backend, plan, running, check)?;
            completed.check_product_timeout(running, &product_now)?;
            check()?;
            Ok(json!({
                "format_version":1,
                "kind":"candidate-recovery-expired-copy-closure",
                "restore_id":running["plan"]["id"],
                "original_fault_at":running["plan"]["fault_at"],
                "product_observed_at":product_now,
                "runtime_registration":document::binding(completed.registration()),
                "copy":finished,
                "source_export":evidence.backup.result["source_export"],
                "remote_writes":0,
                "restore_qualified":false,
            }))
        },
    )?;
    published["status"] = json!("candidate_expired_copy_closed");
    // 只有原共享存储与运行控制锁均正常释放后才公布封存收据。
    publish_verified(&options.output, &published, || {
        let bound = document::read(&options.registration, backend, "原恢复运行登记")?;
        Ok(document::binding(&bound) == published["runtime_registration"])
    })?;
    Ok(published)
}
