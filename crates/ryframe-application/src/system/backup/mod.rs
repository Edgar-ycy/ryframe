//! 外部备份与恢复演练用例。恢复计时从登记开始，包含外部恢复及业务验收。

use crate::ports::backup::*;
use crate::ports::utc_timestamp::UtcTimestamp;
use ryframe_kernel::{AppError, AppResult};
use std::sync::Arc;
use time::Duration;

mod validation;
pub use validation::{
    validate_backup_manifest, validate_backup_record, validate_restore_plan, validate_restore_proof,
};

pub const BACKUP_OBJECT_BUCKETS: &[&str] = &[
    crate::system::content::UPLOAD_BUCKET,
    crate::system::content::AVATAR_BUCKET,
    crate::system::operations::EXPORT_BUCKET,
    crate::system::content::IMPORT_BUCKET,
    crate::system::content::CONFIG_PACKAGE_BUCKET,
];

pub struct BackupService {
    repository: Arc<dyn BackupRepository>,
    artifacts: Arc<dyn BackupArtifactVerifier>,
    databases: Arc<dyn BackupDatabaseVerifier>,
    objects: Arc<dyn BackupObjectVerifier>,
    runtime: Arc<dyn BackupRuntimeVerifier>,
}

impl BackupService {
    pub fn new(
        repository: Arc<dyn BackupRepository>,
        artifacts: Arc<dyn BackupArtifactVerifier>,
        databases: Arc<dyn BackupDatabaseVerifier>,
        objects: Arc<dyn BackupObjectVerifier>,
        runtime: Arc<dyn BackupRuntimeVerifier>,
    ) -> Self {
        Self {
            repository,
            artifacts,
            databases,
            objects,
            runtime,
        }
    }

    pub async fn register(
        &self,
        manifest: BackupManifest,
        required: &[String],
    ) -> AppResult<BackupRecord> {
        let now = self.repository.database_now().await?;
        validate_backup_manifest(&manifest, required, now)?;
        let manifest_hash = backup_content_hash(&manifest)?;
        let verification = self.artifacts.artifacts(&manifest).await;
        let record = BackupRecord {
            manifest,
            manifest_hash,
            valid: verification.is_ok(),
            checked_at: self.repository.database_now().await?,
            failure: verification.as_ref().err().map(failure_detail),
        };
        validate_backup_manifest(&record.manifest, required, record.checked_at)?;
        validate_backup_record(&record)?;
        let transaction = self.repository.begin().await?;
        let authoritative = transaction.save_backup(&record).await?;
        transaction.commit().await?;
        verification?;
        if authoritative.valid {
            Ok(authoritative)
        } else {
            Err(AppError::Validation(
                authoritative
                    .failure
                    .unwrap_or_else(|| "备份校验未通过".into()),
            ))
        }
    }

    pub async fn begin_restore(
        &self,
        plan: RestorePlan,
        preimage: &RestoreTargetPreimage,
    ) -> AppResult<RestoreRecord> {
        let now = self.repository.database_now().await?;
        let backup = self.require_backup(&plan.backup_id).await?;
        validate_restore_plan(&backup, &plan, now)?;
        let plan_hash = backup_content_hash(&plan)?;
        preimage.validate(&plan, &plan_hash)?;
        self.databases
            .validate_restore_targets(&backup.manifest, &plan, preimage)
            .await?;
        self.objects.validate_restore_targets(&plan).await?;
        let record = RestoreRecord {
            plan,
            plan_hash,
            status: RestoreStatus::Running,
            started_at: now,
            data_verified_at: None,
            completed_at: None,
            recovered_at: backup.manifest.captured_at,
            failure: None,
        };
        let transaction = self.repository.begin().await?;
        let record = transaction.create_restore(&record).await?;
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn verify_data(&self, id: &str) -> AppResult<RestoreRecord> {
        let record = self.require_restore(id).await?;
        if record.status != RestoreStatus::Running {
            return Err(AppError::Conflict("仅运行中的演练可以验证恢复数据".into()));
        }
        let backup = self.require_backup(&record.plan.backup_id).await?;
        let result = self.artifacts.artifacts(&backup.manifest).await;
        let result = match result {
            Ok(()) => {
                self.databases
                    .restored_databases(&backup.manifest, &record.plan)
                    .await
            }
            Err(error) => Err(error),
        };
        let result = match result {
            Ok(()) => {
                self.objects
                    .restored_objects(&backup.manifest, &record.plan)
                    .await
            }
            Err(error) => Err(error),
        };
        self.advance_restore(record, RestoreStatus::DataVerified, result)
            .await
    }

    pub async fn finish_restore(
        &self,
        id: &str,
        proof: &RestoreBusinessProof,
    ) -> AppResult<RestoreRecord> {
        let record = self.require_restore(id).await?;
        if record.status != RestoreStatus::DataVerified {
            return Err(AppError::Conflict(
                "恢复数据验证通过后才能进行运行与业务验收".into(),
            ));
        }
        let backup = self.require_backup(&record.plan.backup_id).await?;
        let now = self.repository.database_now().await?;
        let result = match validate_restore_proof(&backup, &record, proof, now) {
            Ok(()) => self.runtime.restored_runtime(&record, proof).await,
            Err(error) => Err(error),
        };
        self.advance_restore(record, RestoreStatus::Succeeded, result)
            .await
    }

    async fn advance_restore(
        &self,
        previous: RestoreRecord,
        next: RestoreStatus,
        result: AppResult<()>,
    ) -> AppResult<RestoreRecord> {
        let now = self.repository.database_now().await?;
        let timestamp = UtcTimestamp::from(now);
        let earliest_completion = previous
            .data_verified_at
            .unwrap_or_else(|| UtcTimestamp::from(previous.started_at));
        let timing =
            if timestamp < earliest_completion || now - previous.started_at > Duration::hours(1) {
                Err(AppError::Validation(
                    "恢复演练超过 60 分钟或时钟发生回退".into(),
                ))
            } else {
                Ok(())
            };
        let result = timing.and(result);
        let mut record = previous.clone();
        record.status = if result.is_ok() {
            next
        } else {
            RestoreStatus::Failed
        };
        record.failure = result.as_ref().err().map(failure_detail);
        if record.status == RestoreStatus::DataVerified {
            record.data_verified_at = Some(timestamp);
        } else {
            record.completed_at = Some(
                timestamp
                    .max(earliest_completion)
                    .as_offset_date_time()
                    .ok_or_else(|| {
                        AppError::Database("备份与恢复记录时间无法精确表示为 UTC".into())
                    })?,
            );
        }
        let transaction = self.repository.begin().await?;
        let record = transaction.advance_restore(&previous, &record).await?;
        transaction.commit().await?;
        result?;
        Ok(record)
    }

    async fn require_backup(&self, id: &str) -> AppResult<BackupRecord> {
        self.repository
            .backup(id)
            .await?
            .filter(|record| record.valid)
            .ok_or_else(|| AppError::NotFound("未找到有效备份集".into()))
    }

    async fn require_restore(&self, id: &str) -> AppResult<RestoreRecord> {
        let record = self
            .repository
            .restore(id)
            .await?
            .ok_or_else(|| AppError::NotFound("恢复演练不存在".into()))?;
        validate_restore_record(&record)?;
        Ok(record)
    }
}

fn failure_detail(error: &AppError) -> String {
    error.to_string().chars().take(1000).collect()
}
