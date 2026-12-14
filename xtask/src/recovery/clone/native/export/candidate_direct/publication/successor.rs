//! 仅在原失败导出下创建一次 RustFS 后继，不改旧服务状态或原导出结果。
use super::*;
use crate::recovery::{
    clone::native::lifecycle::{
        lock::{ProcessGuard, RunLock},
        stage::failure_type,
    },
    fixture_control::services::lifecycle::query,
    monitoring::execution::ProtectedInputs,
};
use std::fs;

const MODE_SUCCESSOR: &str = "export-successor";
const STORAGE: &str = "storage-target";

fn locked<T>(dir: &Path, action: impl FnOnce(&RunLock) -> Result<T>) -> Result<T> {
    let lock = RunLock::claim(dir)?;
    match (action(&lock), lock.release()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(a), Ok(())) | (Ok(_), Err(a)) => Err(a),
        (Err(a), Err(b)) => Err(format!("后继失败：{a}；释放控制锁失败：{b}").into()),
    }
}

pub(in crate::recovery) fn restart_rustfs(
    backend: &Path,
    root: &Path,
    review: &Path,
) -> Result<Value> {
    let paths = paths(backend, root)?;
    let child = root.join("rustfs-successor");
    if child.try_exists()? {
        return Err("已登记 RustFS 后继或未闭合意图，禁止重放".into());
    }
    let service = ProcessGuard::acquire_existing(&paths.seed)?;
    let held = protect_failure(backend, &paths, Some(review))?;
    let result = (|| {
        if owner_observation(&paths.seed)?.is_some() {
            return Err("原服务有未闭合控制锁".into());
        }
        let inspected = verify_failed_record(backend, &paths, Some(review))?;
        let incident = json!({"record":inspected["record"],"observation":inspected["observation"]});
        let before = paths.output().join("inventory-before.json");
        let frozen = ProtectedInputs::open([before.clone()])?;
        let inventory = document::read(&before)?;
        let prefix = &incident["observation"]["object_prefix"];
        if prefix["inventory_sha256"] != common::binding(&before)?["sha256"]
            || prefix["verified"] != 170
            || prefix["unverified"] != 86
            || prefix["incomplete_directory"] != true
            || prefix["observed_dumps"]
                .as_object()
                .is_none_or(|m| m.len() != 4)
        {
            return Err("后继只接受已核对的四库及原 170 项完整前缀和一个未封口目录".into());
        }
        let captured = rfc3339_order_key(document::text(&inventory["captured_at"], "原库存时间")?)?;
        let intent = common::read_bound(backend, &incident["record"]["intent"], "原导出意图")?;
        let snapshot = &intent["snapshot"];
        let manifest = common::read_bound(backend, &snapshot["seed_manifest"], "原服务清单")?;
        let request = document::read(&paths.seed.join("rustfs/request.json"))?;
        locked(root, |outer| {
            let guard = || {
                service.check()?;
                outer.verify()?;
                frozen.assert_unchanged()?;
                held.assert_unchanged()?;
                if owner_observation(&paths.seed)?.is_some() {
                    return Err("原服务控制权变化".into());
                }
                window(captured, now_order_key())
            };
            guard()?;
            fs::create_dir(&child)?;
            common::local_directory(backend, &child, "RustFS 后继目录")?;
            document::write_new(&child.join("incident.json"), &incident)?;
            let proof = common::binding(&child.join("incident.json"))?;
            let descriptor = json!({"format_version":1,"kind":"candidate-export-rustfs-successor",
                "service_manifest":snapshot["seed_manifest"],"incident":proof,
                "scope_id":manifest["scope_id"],"review":manifest["review"],"bootstrap":manifest["bootstrap"]});
            document::write_new(&child.join("manifest.json"), &descriptor)?;
            state::initialize(&child)?;
            let output = child.join("rustfs");
            fs::create_dir(&output)?;
            document::write_new(&output.join("request.json"), &request)?;
            let sources = json!({"request":common::binding(&output.join("request.json"))?,"incident":proof,
                "service_manifest":snapshot["seed_manifest"],"review":manifest["review"],"bootstrap":manifest["bootstrap"]});
            let binding = state::manifest_binding(&child)?;
            locked(&child, |inner| {
                let (number, attempt) = state::begin(&child, STORAGE, MODE_SUCCESSOR, &sources)?;
                let (_, owner) = owner_observation(&child)?.ok_or("后继锁缺失")?;
                state::bind_controller(&child, number, &owner, &attempt)?;
                let controller = common::binding(&state::controller_path(&child, number))?;
                let checkpoint = || {
                    inner.verify()?;
                    guard()?;
                    if number != 1
                        || state::manifest_binding(&child)? != binding
                        || document::read(&child.join("manifest.json"))? != descriptor
                        || document::read(&child.join("incident.json"))? != incident
                        || common::binding(&child.join("incident.json"))? != proof
                        || document::read(&output.join("request.json"))? != request
                    {
                        return Err("后继唯一阶段或输入发生变化".into());
                    }
                    Ok(())
                };
                let start = query::start_export_storage(
                    backend,
                    &paths.seed,
                    &child,
                    snapshot,
                    &incident,
                    &controller,
                    &checkpoint,
                );
                match start {
                    Ok(result) => {
                        checkpoint()?;
                        state::finish(&child, number, Some(&result), None)?;
                        let receipt = common::binding(&state::result_path(&child, number))?;
                        query::verify_export_storage(backend, &child, &result)?;
                        guard()?;
                        Ok(
                            json!({"status":"rustfs_successor_registered","receipt":receipt,"export_complete":false}),
                        )
                    }
                    Err(error) => {
                        let class = failure_type(error.as_ref());
                        inner.verify()?;
                        state::record_failure(&child, number, STORAGE, MODE_SUCCESSOR, &class)?;
                        state::finish(&child, number, None, Some(&class))?;
                        Err(error)
                    }
                }
            })
        })
    })();
    held.finish(result)
}

fn window(captured: (i64, u32), now: (i64, u32)) -> Result<()> {
    let limit = (
        captured.0.checked_add(86400).ok_or("事故窗口溢出")?,
        captured.1,
    );
    if now < captured || now > limit {
        return Err("当前时间已超出原库存的 24 小时 RPO 窗口".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_successor_preserves_original_clock_boundary() {
        assert!(window((2, 100), (86_402, 100)).is_ok());
        assert!(window((2, 100), (86_402, 101)).is_err());
        assert!(window((2, 100), (2, 99)).is_err());
    }
}
