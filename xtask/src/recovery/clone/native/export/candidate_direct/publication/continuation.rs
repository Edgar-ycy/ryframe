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

#[cfg(windows)]
#[path = "restore_history.rs"]
mod restore_history;
#[cfg(windows)]
pub(in crate::recovery) use restore_history::{RestoreHistory, RestoreWindow};

impl Continuation {
    // 只有历史读取允许复用，现场观察始终单独执行。
    pub(in crate::recovery) fn historical<T>(
        backend: &Path,
        root: &Path,
        successor: &Value,
        read: impl FnOnce(&Self, Option<&Value>) -> Result<T>,
    ) -> Result<T> {
        #[cfg(windows)]
        {
            restore_history::current(backend, root, successor, read)
        }
        #[cfg(not(windows))]
        {
            read(&Self::open(backend, root, successor)?, None)
        }
    }

    pub(in crate::recovery) fn open(
        backend: &Path,
        root: &Path,
        successor: &Value,
    ) -> Result<Self> {
        Self::open_history(backend, root, successor, None)
    }

    pub(in crate::recovery) fn open_history(
        backend: &Path,
        root: &Path,
        successor: &Value,
        retired: Option<
            &crate::recovery::fixture_control::services::lifecycle::readonly::RetiredMembers,
        >,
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
        let lineage = query::verify_history(
            backend,
            &paths.seed,
            &snapshot,
            &incident,
            &result,
            false,
            retired,
        )?;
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
        self.verify_live(backend)?;
        self.held.assert_unchanged()?;
        Ok(self.storage())
    }

    fn verify_live(&self, backend: &Path) -> Result<()> {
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
        Ok(())
    }

    // 备份已按原库存时间封口。目标阶段只核对其血缘及所需的现场身份。
    pub(in crate::recovery) fn target_runtime(
        &self,
        backend: &Path,
        seed: &Path,
        stop: &Value,
        original: &Value,
        live: bool,
    ) -> Result<Value> {
        self.require_stop(seed, stop, original)?;
        self.held.assert_unchanged()?;
        self.held.finish(self.read_runtime(backend, live))
    }

    fn read_runtime(&self, backend: &Path, live: bool) -> Result<Value> {
        let run = Paths::for_seed(&self.seed).root.join("rustfs-successor");
        let state_path = run.join("state.json");
        let request_path = run.join("rustfs").join("request.json");
        let held = ProtectedInputs::open([state_path.clone(), request_path.clone()])?;
        let runtime = (|| {
            if live {
                #[cfg(windows)]
                query::restore_lineage(
                    backend,
                    &self.seed,
                    &self.snapshot,
                    &self.incident,
                    &self.result,
                    &self.lineage,
                )?;
                #[cfg(not(windows))]
                self.verify_live(backend)?;
            }
            if common::bound_file(backend, &self.lineage["state"], "已验后继阶段")? != state_path
            {
                return Err("后继阶段记录与已验血缘不一致".into());
            }
            let current = document::read(&state_path)?;
            let [attempt] = state::attempts(&current)? else {
                return Err("后继需要唯一的原启动记录".into());
            };
            if common::bound_file(backend, &attempt["sources"]["request"], "已验后继请求")?
                != request_path
            {
                return Err("后继请求与已验启动来源不一致".into());
            }
            let request = document::read(&request_path)?;
            Ok(json!({
                "kind":"candidate-export-successor",
                "storage":self.lineage["storage"],
                "data_directory":request["data_directory"],
                "api_url":request["api_url"],
                "console_url":request["console_url"],
                "lineage":self.binding(),
            }))
        })();
        held.finish(runtime)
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
            false,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_keeps_successor_request_and_stop_without_reopening_export_window() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let backend = temp.path().to_owned();
        let seed = backend.join(".local-tests").join("seed");
        let run = Paths::for_seed(&seed).root.join("rustfs-successor");
        let output = run.join("rustfs");
        std::fs::create_dir_all(&output)?;
        let path = output.join("request.json");
        let request = json!({"data_directory":{"path":"volume","device":3,"inode":4},
            "api_url":"http://127.0.0.1:50101","console_url":"http://127.0.0.1:50102"});
        document::write_new(&path, &request)?;
        let state = run.join("state.json");
        document::write_new(
            &state,
            &json!({"attempts":[{"sources":{"request":common::binding(&path)?}}]}),
        )?;
        let stop = json!({"id":1});
        let original = json!({"rustfs":"original","redis":"retained"});
        let proof = Continuation {
            seed: seed.clone(),
            snapshot: json!({"stop":stop,"storage":original}),
            incident: Value::Null,
            result: Value::Null,
            lineage: json!({"state":common::binding(&state)?,"storage":"successor"}),
            held: ProtectedInputs::open([])?,
            cutoff: (0, 0),
        };
        let read = |live| proof.target_runtime(&backend, &seed, &stop, &original, live);
        assert_eq!(
            read(false)?,
            json!({"kind":"candidate-export-successor","storage":"successor",
            "data_directory":request["data_directory"],"api_url":request["api_url"],
            "console_url":request["console_url"],"lineage":proof.binding()})
        );
        assert!(
            proof
                .live(&backend)
                .unwrap_err()
                .to_string()
                .contains("24 小时")
        );
        assert!(read(true).is_err());
        assert!(
            proof
                .target_runtime(&backend, &seed, &json!({"id":2}), &original, false)
                .is_err()
        );
        assert!(
            proof
                .target_runtime(&backend, &seed, &stop, &proof.storage(), false)
                .is_err()
        );
        std::fs::write(&path, b"{}")?;
        assert!(read(false).is_err());
        Ok(())
    }
}
