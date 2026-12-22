use ryframe_application::ports::jobs::{
    ExecutionTenantScope, JobFailureOutcome, TenantConfigJobKind,
};
use ryframe_db::{
    ControlDatabaseCluster, application_ports,
    entities::{
        background_job, background_job_attempt,
        tenant::{config_bundle, config_transfer},
    },
    migration,
};
use sea_orm::{DatabaseConnection, EntityTrait, QueryOrder};
use time::Duration;

use super::seed_config_artifact_retention;
use crate::{bootstrap_hashes, db_error, execute, run_mysql_test};

const BUNDLE: i64 = 55103;
const TRANSFER: i64 = 55204;
const REPLACED_JOB: i64 = 55501;
const CURRENT_JOB: i64 = 55502;

// 重试资格由迁移记录的当前指针和申请人共同决定，旧死信仍指向同一迁移。
async fn seed_preview_jobs(database: &DatabaseConnection) -> Result<(), String> {
    execute(
        database,
        "INSERT INTO sys_tenant (id, tenant_id, name) VALUES (55500, 'other', '另一租户')",
    )
    .await?;
    execute(
        database,
        "INSERT INTO sys_background_job
         (id, tenant_id, job_type, payload, status, available_at, attempts, claim_sequence,
          max_attempts, created_at, updated_at, completed_at)
         VALUES
         (55501, 'system', 'system.tenant_config.preview', JSON_OBJECT('transfer_id', '55204'),
          'dead', UTC_TIMESTAMP(6), 1, 1, 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6), UTC_TIMESTAMP(6)),
         (55502, 'system', 'system.tenant_config.preview', JSON_OBJECT('transfer_id', '55204'),
          'pending', UTC_TIMESTAMP(6), 0, 0, 1, UTC_TIMESTAMP(6), UTC_TIMESTAMP(6), NULL)",
    )
    .await?;
    execute(
        database,
        "UPDATE sys_tenant_config_transfer SET preview_background_job_id = 55502
         WHERE tenant_id = 'system' AND id = 55204 AND status = 'preview_pending'",
    )
    .await
}

async fn verify_tenant_boundary(database: &DatabaseConnection) -> Result<(), String> {
    let port = application_ports::tenant_config::transfer(ControlDatabaseCluster::single(
        database.clone(),
    ));
    for (tenant, visible) in [("other", false), ("system", true)] {
        let bundle = port
            .find_bundle(tenant, BUNDLE)
            .await
            .map_err(|error| error.to_string())?;
        let transfer = port
            .find_transfer(tenant, TRANSFER)
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(bundle.map(|row| row.id), visible.then_some(BUNDLE));
        assert_eq!(transfer.map(|row| row.id), visible.then_some(TRANSFER));

        let transaction = port.begin().await.map_err(|error| error.to_string())?;
        let locked_bundle = transaction
            .lock_bundle(tenant, BUNDLE)
            .await
            .map_err(|error| error.to_string())?;
        let locked_transfer = transaction
            .lock_transfer(tenant, TRANSFER)
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(locked_bundle.map(|row| row.id), visible.then_some(BUNDLE));
        assert_eq!(
            locked_transfer.map(|row| row.id),
            visible.then_some(TRANSFER)
        );
        transaction
            .rollback()
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
struct PreviewImage {
    bundles: Vec<config_bundle::Model>,
    transfers: Vec<config_transfer::Model>,
    jobs: Vec<background_job::Model>,
    attempts: Vec<background_job_attempt::Model>,
}

async fn image(database: &DatabaseConnection) -> Result<PreviewImage, String> {
    Ok(PreviewImage {
        bundles: config_bundle::Entity::find()
            .order_by_asc(config_bundle::Column::Id)
            .all(database)
            .await
            .map_err(db_error)?,
        transfers: config_transfer::Entity::find()
            .order_by_asc(config_transfer::Column::Id)
            .all(database)
            .await
            .map_err(db_error)?,
        jobs: background_job::Entity::find()
            .order_by_asc(background_job::Column::Id)
            .all(database)
            .await
            .map_err(db_error)?,
        attempts: background_job_attempt::Entity::find()
            .order_by_asc(background_job_attempt::Column::JobId)
            .order_by_asc(background_job_attempt::Column::Sequence)
            .all(database)
            .await
            .map_err(db_error)?,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_current_requester_can_retry_failed_config_preview() {
    run_mysql_test("config-retry", |database| async move {
        migration::up(&database, Some(&bootstrap_hashes()))
            .await
            .map_err(db_error)?;
        seed_config_artifact_retention(&database).await?;
        seed_preview_jobs(&database).await?;
        let initial = image(&database).await?;
        verify_tenant_boundary(&database).await?;
        assert_eq!(image(&database).await?, initial);

        let queue =
            application_ports::jobs::queue(ControlDatabaseCluster::single(database.clone()));
        let now = queue
            .database_now()
            .await
            .map_err(|error| error.to_string())?;
        let claim = queue
            .claim_next(
                "preview-worker",
                Duration::seconds(60),
                now,
                &ExecutionTenantScope::all(),
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or("未领取配置预览任务")?;
        assert_eq!((claim.id, claim.claim_sequence), (CURRENT_JOB, 1));
        let failed = queue
            .dead_letter(
                claim.id,
                claim.claim_sequence,
                "preview-worker",
                "preview failed",
                now,
            )
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(failed, JobFailureOutcome::Dead);
        let mut expected = image(&database).await?;
        let retry_at = now + Duration::SECOND;
        for (tenant, job, requester, expected_owner) in [
            ("other", CURRENT_JOB, 1, None),
            ("system", REPLACED_JOB, 1, None),
            ("system", CURRENT_JOB, 2, Some(1)),
        ] {
            let owner = queue
                .tenant_config_job_owner(tenant, job, TenantConfigJobKind::Preview)
                .await
                .map_err(|error| error.to_string())?;
            assert_eq!(owner, expected_owner);
            let outcome = queue
                .retry_dead(tenant, tenant == "system", job, requester, retry_at)
                .await
                .map_err(|error| error.to_string())?;
            assert_eq!(outcome, JobFailureOutcome::LeaseLost);
            assert_eq!(image(&database).await?, expected);
        }

        let transfer = expected
            .transfers
            .iter_mut()
            .find(|row| row.id == TRANSFER)
            .ok_or("缺少配置迁移")?;
        assert_eq!(transfer.status, "failed");
        assert_eq!(transfer.preview_background_job_id, Some(CURRENT_JOB));
        assert!(transfer.error_summary.is_some());
        transfer.status = "preview_pending".into();
        transfer.error_summary = None;
        transfer.updated_at = retry_at;
        let job = expected
            .jobs
            .iter_mut()
            .find(|row| row.id == CURRENT_JOB)
            .ok_or("缺少预览任务")?;
        assert_eq!(job.status, "dead");
        assert_eq!((job.attempts, job.claim_sequence), (1, 1));
        job.status = "pending".into();
        job.attempts = 0;
        job.available_at = retry_at;
        job.completed_at = None;
        job.updated_at = retry_at;

        let outcome = queue
            .retry_dead("system", true, CURRENT_JOB, 1, retry_at)
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(
            outcome,
            JobFailureOutcome::Retried {
                available_at: retry_at
            }
        );
        assert_eq!(image(&database).await?, expected);
        let replay = queue
            .retry_dead("system", true, CURRENT_JOB, 1, retry_at + Duration::SECOND)
            .await
            .map_err(|error| error.to_string())?;
        assert_eq!(replay, JobFailureOutcome::LeaseLost);
        assert_eq!(image(&database).await?, expected);
        Ok(())
    })
    .await;
}
