//! 对已完整落盘、仅 UTC 表示不同的失败接续做独立正向封口。
use super::*;
use crate::utc_timestamp::now_rfc3339;
use std::path::PathBuf;

pub(super) fn path(root: &Path) -> PathBuf {
    state::result_path(root, ATTEMPT)
}

fn require_same_clock(inventory: &str, export: &str) -> Result<()> {
    if !inventory.ends_with('Z')
        || !export.ends_with("+00:00")
        || rfc3339_order_key(inventory)? != rfc3339_order_key(export)?
        || inventory.strip_suffix('Z') != export.strip_suffix("+00:00")
    {
        return Err("只允许原库存和完整导出使用不同 UTC 后缀表示同一时刻".into());
    }
    Ok(())
}

fn evidence(backend: &Path, paths: &Paths, intent: &Value, entry: &Value) -> Result<Value> {
    let root = &paths.root;
    if !paths.resumed() || owner_observation(root)?.is_some() {
        return Err("仅允许已关闭的接续采集".into());
    }
    common::require_recorded_stopped(&intent["controller"])?;
    let results = common::local_directory(backend, &root.join("results"), "接续结果目录")?;
    for item in std::fs::read_dir(results)? {
        if item?.path() != path(root) {
            return Err("接续账本已有其他结果".into());
        }
    }
    let controller = common::binding(&state::controller_path(root, ATTEMPT))?;
    let failure = common::binding(&root.join("failure-0001.json"))?;
    verify_failure(
        entry,
        &controller,
        &common::read_bound(backend, &failure, "原接续失败")?,
    )?;
    let export = common::binding(&paths.output().join("export.json"))?;
    let inventory = common::binding(&paths.output().join("inventory-before.json"))?;
    let original = common::read_bound(backend, &export, "完整接续导出")?;
    let before = common::read_bound(backend, &inventory, "接续库存")?;
    require_same_clock(
        document::text(&before["quiesced_at"], "库存静止时间")?,
        document::text(&original["quiesced_at"], "导出静止时间")?,
    )?;
    let times = [
        &entry["started_at"],
        &before["quiesced_at"],
        &original["completed_at"],
        &entry["finished_at"],
    ]
    .map(|v| rfc3339_order_key(document::text(v, "接续失败时间链")?));
    let [a, b, c, d] = times;
    if [a?, b?, c?, d?].windows(2).any(|pair| pair[0] > pair[1]) {
        return Err("完整接续导出不在原尝试时间内".into());
    }
    Ok(
        json!({"failure":failure,"controller":controller,"state":common::binding(&root.join("state.json"))?,
        "manifest":common::binding(&root.join("manifest.json"))?,"export":export,"inventory":inventory}),
    )
}

pub(super) fn verify(
    backend: &Path,
    paths: &Paths,
    intent: &Value,
    entry: &Value,
    value: &Value,
) -> Result<Value> {
    let proof = evidence(backend, paths, intent, entry)?;
    let at = rfc3339_order_key(document::text(&value["sealed_at"], "接续封口时间")?)?;
    let identity = common::validate_process_identity(&value["controller"])?;
    if at < rfc3339_order_key(document::text(&entry["finished_at"], "原失败时间")?)?
        || at > now_order_key()
        || identity == intent["controller"]
    {
        return Err("独立封口身份或时间不符".into());
    }
    let tool = &value["tool"];
    document::exact(tool, &["path", "sha256", "bytes"], "封口工具")?;
    let sha = document::text(&tool["sha256"], "封口工具摘要")?;
    if tool["path"] != identity["executable"]
        || sha.len() != 64
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
        || tool["bytes"].as_u64().is_none_or(|n| n == 0)
    {
        return Err("封口工具未绑定控制器".into());
    }
    Ok(
        json!({"kind":"candidate-export-utc-seal","evidence":proof,"sealed_at":value["sealed_at"],
        "controller":identity,"tool":tool,"remote_writes":0}),
    )
}

pub(in crate::recovery) fn check_seal(
    backend: &Path,
    root: &Path,
    published: &Value,
    entry: &Value,
    intent: &Value,
) -> Result<()> {
    let paths = paths(backend, root)?;
    if verify(backend, &paths, intent, entry, &published["seal"])? != published["seal"] {
        return Err("接续独立封口证明不匹配".into());
    }
    Ok(())
}

pub(in crate::recovery) fn seal(backend: &Path, ledger: &Path, successor: &Path) -> Result<Value> {
    let original = paths(backend, ledger)?;
    let paths = original.next();
    let file = path(&paths.root);
    if !cfg!(windows)
        || original.resumed()
        || file.try_exists()?
        || successor != state::result_path(&ledger.join("rustfs-successor"), ATTEMPT)
    {
        return Err("仅允许 Windows 原账本的唯一未发布接续".into());
    }
    let saved = common::binding(&common::common_file(backend, successor, "原后继")?)?;
    let (launch, intent, entry) = history(backend, &paths)?;
    let snapshot = &intent["snapshot"];
    let initial = evidence(backend, &paths, &intent, &entry)?;
    let scope = super::super::Scope::load(backend, &[], &[])?;
    super::super::with_stopped(backend, &snapshot["stop"], Some(&saved), |held| {
        let continuation = held.continuation.as_ref().ok_or("缺少原接续")?;
        if continuation.binding() != &intent["execution_source"]["continuation"]
            || held.runtime().admission.initialized.storage != paths.seed
        {
            return Err("停止锁与接续尝试不符".into());
        }
        let lease = authority::Lease::read(backend, &snapshot["stop"], held)?;
        if lease.snapshot != *snapshot {
            return Err("原接续现场已变化".into());
        }
        lease.boundary()?;
        continuation.recheck_prefix(backend)?;
        let captured = validated_capture(backend, &paths, Some(&initial["export"]), snapshot)?;
        let mut record = result(&paths, &launch, snapshot, &captured)?;
        let controller =
            common::process_identity(std::process::id())?.ok_or("独立封口控制器不存在")?;
        let seal = verify(
            backend,
            &paths,
            &intent,
            &entry,
            &json!({"sealed_at":now_rfc3339(),"controller":controller,"tool":common::binding(Path::new(document::text(&controller["executable"],"控制器文件")?))?}),
        )?;
        if seal["evidence"] != initial
            || record["inventory"] != initial["inventory"]
            || history(backend, &paths)? != (launch.clone(), intent.clone(), entry.clone())
        {
            return Err("接续封口期间原件已变化".into());
        }
        record["seal"] = seal;
        scope.assert_unchanged()?;
        lease.boundary()?;
        #[cfg(windows)]
        continuation.check_backup_clock()?;
        document::publish_new(&file, &record, "接续独立封口")?;
        let binding = common::binding(&file)?;
        read_published_stopped(backend, &binding, held, None)?;
        Ok(binding)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_export_seal_requires_exact_utc_suffix_change() -> Result<()> {
        let inventory = "2026-12-14T10:52:46.772257Z";
        require_same_clock(inventory, "2026-12-14T10:52:46.772257+00:00")?;
        for other in [
            inventory,
            "2026-12-14T10:52:46.772258+00:00",
            "2026-12-14T11:52:46.772257+01:00",
            "bad",
        ] {
            assert!(require_same_clock(inventory, other).is_err());
        }
        assert!(require_same_clock("badZ", "bad+00:00").is_err());
        Ok(())
    }
}
