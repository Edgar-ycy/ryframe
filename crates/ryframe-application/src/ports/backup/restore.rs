use crate::ports::utc_timestamp::{UtcTimestamp, contract_offset};
use ryframe_kernel::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use time::{Duration, OffsetDateTime};

use super::{BackupTableDigest, backup_content_hash, has_storage_timestamp_precision};

/// 恢复演练只绑定显式登记的隔离目标。连接凭据由进程外的配置提供。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestorePlan {
    pub id: String,
    pub backup_id: String,
    pub scope_id: String,
    pub fault_at: UtcTimestamp,
    pub databases: Vec<RestoreDatabase>,
    pub object_endpoint: String,
    pub object_prefix: String,
    pub api_ready_url: String,
    pub worker_ready_url: String,
    pub frontend_sha: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreDatabase {
    pub source_key: String,
    pub target_key: String,
    pub server_uuid: String,
    pub database: String,
}

/// 控制器核验的初始化前像，供恢复登记前和完整实时库清单比较。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreTargetPreimage {
    pub format_version: u32,
    pub plan_hash: String,
    pub target_plan_sha256: String,
    pub initialized_sha256: String,
    pub resource_image_sha256: String,
    pub databases: Vec<RestoreDatabasePreimage>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreDatabasePreimage {
    pub target_key: String,
    pub tables: Vec<BackupTableDigest>,
}

impl RestoreTargetPreimage {
    pub(crate) fn validate(&self, plan: &RestorePlan, plan_hash: &str) -> AppResult<()> {
        if self.format_version != 1 || self.plan_hash != plan_hash {
            return Err(AppError::Validation(
                "恢复初始化前像的版本或产品计划摘要不同".into(),
            ));
        }
        if ![
            &self.target_plan_sha256,
            &self.initialized_sha256,
            &self.resource_image_sha256,
        ]
        .iter()
        .all(|value| sha256(value))
        {
            return Err(AppError::Validation("恢复初始化前像摘要格式无效".into()));
        }
        let expected = plan
            .databases
            .iter()
            .map(|database| database.target_key.as_str())
            .collect::<BTreeSet<_>>();
        let provided = self
            .databases
            .iter()
            .map(|database| database.target_key.as_str())
            .collect::<BTreeSet<_>>();
        if expected != provided || provided.len() != self.databases.len() {
            return Err(AppError::Validation(
                "恢复初始化前像必须精确覆盖全部目标库且不能重复".into(),
            ));
        }
        for database in &self.databases {
            let mut tables = BTreeSet::new();
            if database.tables.is_empty()
                || database.tables.iter().any(|table| {
                    table.table.trim().is_empty()
                        || !tables.insert(table.table.as_str())
                        || !sha256(&table.sha256)
                })
            {
                return Err(AppError::Validation("恢复初始化前像的表清单无效".into()));
            }
        }
        Ok(())
    }
}

fn sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreStatus {
    Running,
    DataVerified,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRecord {
    pub plan: RestorePlan,
    pub plan_hash: String,
    pub status: RestoreStatus,
    #[serde(with = "contract_offset")]
    pub started_at: OffsetDateTime,
    pub data_verified_at: Option<UtcTimestamp>,
    #[serde(default, with = "contract_offset::option")]
    pub completed_at: Option<OffsetDateTime>,
    #[serde(with = "contract_offset")]
    pub recovered_at: OffsetDateTime,
    pub failure: Option<String>,
}

/// 校验首次持久化的恢复演练记录。
pub fn validate_restore_creation(record: &RestoreRecord) -> AppResult<()> {
    validate_restore_record(record)?;
    if record.status != RestoreStatus::Running {
        return Err(AppError::Validation("恢复演练初始状态必须为运行中".into()));
    }
    Ok(())
}

/// 校验恢复演练的一次原子状态推进。
pub fn validate_restore_advance(expected: &RestoreRecord, next: &RestoreRecord) -> AppResult<()> {
    validate_restore_record(expected)?;
    if expected.plan != next.plan
        || expected.plan_hash != next.plan_hash
        || expected.started_at != next.started_at
        || expected.recovered_at != next.recovered_at
        || expected.data_verified_at.is_some() && expected.data_verified_at != next.data_verified_at
    {
        return Err(AppError::Conflict("恢复演练不可变信息已变化".into()));
    }
    if !matches!(
        (expected.status, next.status),
        (RestoreStatus::Running, RestoreStatus::DataVerified)
            | (RestoreStatus::Running, RestoreStatus::Failed)
            | (RestoreStatus::DataVerified, RestoreStatus::Succeeded)
            | (RestoreStatus::DataVerified, RestoreStatus::Failed)
    ) {
        return Err(AppError::Conflict("恢复演练状态转换无效".into()));
    }
    validate_restore_record(next)?;
    if expected.status == RestoreStatus::Running
        && next.status == RestoreStatus::Failed
        && next.data_verified_at.is_some()
    {
        return Err(AppError::Validation(
            "未完成数据验证的失败演练不能登记验证时间".into(),
        ));
    }
    Ok(())
}

/// 校验任意已持久化恢复记录的摘要、状态与时间投影。
pub fn validate_restore_record(record: &RestoreRecord) -> AppResult<()> {
    let started = UtcTimestamp::from(record.started_at);
    let timestamps = [
        Some(record.plan.fault_at),
        Some(started),
        record.data_verified_at,
        record.completed_at.map(UtcTimestamp::from),
        Some(UtcTimestamp::from(record.recovered_at)),
    ];
    if timestamps
        .into_iter()
        .flatten()
        .any(|timestamp| !has_storage_timestamp_precision(timestamp))
        || backup_content_hash(&record.plan)? != record.plan_hash
        || record.recovered_at > record.started_at
    {
        return Err(AppError::Validation(
            "恢复演练计划摘要、时间精度或恢复点时间无效".into(),
        ));
    }
    let verified = record.data_verified_at.is_some_and(|verified| {
        verified >= started && verified.signed_duration_since(started) <= Duration::hours(1)
    });
    let verified_or_absent = record.data_verified_at.is_none() || verified;
    let completed_after = |minimum| {
        record
            .completed_at
            .is_some_and(|completed| UtcTimestamp::from(completed) >= minimum)
    };
    let failure = record
        .failure
        .as_deref()
        .is_some_and(|message| !message.trim().is_empty() && message.chars().count() <= 1000);
    let valid = match record.status {
        RestoreStatus::Running => {
            record.data_verified_at.is_none()
                && record.completed_at.is_none()
                && record.failure.is_none()
        }
        RestoreStatus::DataVerified => {
            verified && record.completed_at.is_none() && record.failure.is_none()
        }
        RestoreStatus::Succeeded => {
            verified
                && record.data_verified_at.is_some_and(&completed_after)
                && record
                    .completed_at
                    .is_some_and(|completed| completed - record.started_at <= Duration::hours(1))
                && record.failure.is_none()
        }
        RestoreStatus::Failed => {
            verified_or_absent
                && completed_after(record.data_verified_at.unwrap_or(started))
                && failure
        }
    };
    if !valid {
        return Err(AppError::Validation(
            "恢复演练状态、时间或失败信息无效".into(),
        ));
    }
    Ok(())
}

/// 由真实服务浏览器验收入口写出的结果；必须绑定当前演练与精确源码。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreBusinessProof {
    pub restore_id: String,
    pub plan_hash: String,
    pub backup_source_sha: String,
    pub backend_product_sha: String,
    pub backend_execution_sha: String,
    pub backend_adapter_contract: Option<String>,
    pub frontend_sha: String,
    pub runner_sha: String,
    pub verifier_sha: String,
    pub scope_id: String,
    pub frontend_url: String,
    pub runtime_receipt_sha256: String,
    pub tests_receipt_sha256: String,
    pub target_plan_sha256: String,
    pub source_generation_sha256: String,
    pub dataset_lineage_sha256: String,
    pub started_at: UtcTimestamp,
    pub completed_at: UtcTimestamp,
    pub scenarios: Vec<RestoreScenarioResult>,
    pub unexpected_console_messages: u64,
    pub unexpected_network_failures: u64,
    pub axe_serious_or_critical: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreScenarioResult {
    pub name: String,
    pub succeeded: bool,
}
