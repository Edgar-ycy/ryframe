//! 固定将导出后继绑定到原失败尝试和 STOP。当前身份与原始身份分别核对。
use super::*;
use crate::recovery::fixture_control::services::lifecycle::query;
use crate::recovery::monitoring::execution::ProtectedInputs;

pub(in crate::recovery) struct Continuation {
    seed: std::path::PathBuf,
    snapshot: Value,
    incident: Value,
    result: Value,
    lineage: Value,
    held: ProtectedInputs,
    cutoff: (i64, u32),
}

impl Continuation {
    pub(in crate::recovery) fn open(
        backend: &Path,
        root: &Path,
        successor: &Value,
    ) -> Result<Self> {
        let paths = paths(backend, root)?;
        let run = root.join("rustfs-successor");
        let file = common::bound_file(backend, successor, "原导出 RustFS 后继")?;
        if file != state::result_path(&run, 1) || owner_observation(&run)?.is_some() {
            return Err("仅接受已释放控制锁的原导出唯一 RustFS 后继".into());
        }
        let incident = document::read(&run.join("incident.json"))?;
        let review = &incident["observation"]["review"];
        let review_path = common::bound_file(backend, review, "原导出事故审阅")?;
        let held = protect_failure(backend, &paths, Some(&review_path))?;
        let (record, snapshot) = failed_record(backend, &paths)?;
        if record != incident["record"] {
            return Err("后继与原失败证据不同".into());
        }
        let redis = common::binding(&paths.seed.join("redis/runtime.json"))?;
        let event_review = common::read_bound(backend, review, "卷事件")?;
        verify_review(&event_review, &record, &redis)?;
        let evidence = &incident["observation"]["services"];
        let cache = &evidence["redis"];
        require_incident_time(&record, cache)?;
        if cache["before"] != event_review["events"]["before"]
            || cache["after"] != event_review["events"]["after"]
            || evidence["rustfs"]["evidence"]["redis_runtime"] != redis
            || evidence["rustfs"]["status"] != "external-termination-unreconciled"
            || !evidence["rustfs"]
                .get("normal_shutdown_proof")
                .is_some_and(Value::is_null)
        {
            return Err("接续的原卷事件或服务退出记录变化".into());
        }
        let result = common::read_bound(backend, successor, "后继 RustFS 结果")?;
        let lineage =
            query::verify_lineage(backend, &paths.seed, &snapshot, &incident, &result, false)?;
        if lineage["result"] != *successor || lineage["redis"] != *cache {
            return Err("后继结果或 Redis 观察不一致".into());
        }
        let before = paths.output().join("inventory-before.json");
        if common::binding(&before)?["sha256"]
            != incident["observation"]["object_prefix"]["inventory_sha256"]
        {
            return Err("事故原库存摘要变化".into());
        }
        let cutoff = rfc3339_order_key(document::text(
            &document::read(&before)?["captured_at"],
            "原库存采集时间",
        )?)?;
        held.assert_unchanged()?;
        Ok(Self {
            seed: paths.seed,
            snapshot,
            incident,
            result,
            lineage,
            held,
            cutoff,
        })
    }

    pub(in crate::recovery) fn require_stop(
        &self,
        seed: &Path,
        stop: &Value,
        original: &Value,
    ) -> Result<()> {
        if self.seed != seed
            || self.snapshot["stop"] != *stop
            || self.snapshot["storage"] != *original
        {
            return Err("后继不能跨原 seed、STOP 或存储身份使用".into());
        }
        Ok(())
    }

    pub(in crate::recovery) fn live(&self, backend: &Path) -> Result<Value> {
        self.held.assert_unchanged()?;
        window(self.cutoff, now_order_key())?;
        if query::verify_lineage(
            backend,
            &self.seed,
            &self.snapshot,
            &self.incident,
            &self.result,
            true,
        )? != self.lineage
        {
            return Err("受管接续期间存储血缘变化".into());
        }
        self.held.assert_unchanged()?;
        Ok(self.storage())
    }

    #[cfg(windows)]
    pub(in crate::recovery) fn backup_window(&self, backend: &Path) -> Result<query::ExportWindow> {
        self.check_backup_clock()?;
        let held = query::ExportWindow::open(
            backend,
            &self.seed,
            &self.snapshot,
            &self.incident,
            &self.result,
            &self.lineage,
        )?;
        self.check_backup_clock()?;
        Ok(held)
    }

    #[cfg(windows)]
    pub(in crate::recovery) fn check_backup_clock(&self) -> Result<()> {
        self.held.assert_unchanged()?;
        window(self.cutoff, now_order_key())
    }

    pub(in crate::recovery) fn storage(&self) -> Value {
        json!({"rustfs":self.lineage["storage"],"redis":self.snapshot["storage"]["redis"]})
    }

    pub(in crate::recovery) fn prefix(&self) -> &Value {
        &self.incident["observation"]["object_prefix"]
    }
    pub(in crate::recovery) fn binding(&self) -> &Value {
        &self.lineage
    }

    pub(in crate::recovery) fn recheck_prefix(&self, backend: &Path) -> Result<()> {
        let paths = Paths::for_seed(&self.seed);
        let after = stop_images(backend, &self.snapshot)?;
        let record = &self.incident["record"];
        let request = common::read_bound(backend, &record["request"], "原导出请求")?;
        authority::check_frozen_request(backend, &paths, &self.snapshot, &request)?;
        if prefix::inspect(backend, &paths, &self.snapshot, &after, &request, record)?
            != *self.prefix()
        {
            return Err("原事故已确认范围、SQL 或库存变化".into());
        }
        self.held.assert_unchanged()
    }
}
