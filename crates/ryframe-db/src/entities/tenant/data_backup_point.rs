//! 租户数据备份点实体。

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// 由数据库平台生成、RyFrame 仅登记引用的备份恢复点。
#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "sys_tenant_data_backup_point")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    pub scope: String,
    pub tenant_id: Option<String>,
    pub target_key: String,
    pub placement_generation: Option<i64>,
    pub schema_fingerprint: String,
    pub provider_ref: String,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub captured_at: OffsetDateTime,
    pub checksum: Option<String>,
    pub validation_status: String,
    pub validation_detail: Option<String>,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub retention_until: OffsetDateTime,
    #[serde(
        default,
        serialize_with = "ryframe_application::ports::utc_timestamp::serialize_optional",
        deserialize_with = "ryframe_application::ports::utc_timestamp::deserialize_optional"
    )]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(
        default,
        serialize_with = "ryframe_application::ports::utc_timestamp::serialize_optional",
        deserialize_with = "ryframe_application::ports::utc_timestamp::deserialize_optional"
    )]
    pub last_restore_drill_at: Option<OffsetDateTime>,
    pub created_by: Option<i64>,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub created_at: OffsetDateTime,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub updated_at: OffsetDateTime,
}

impl Model {
    pub const SCOPE_TENANT: &str = "tenant";
    pub const SCOPE_SHARD: &str = "shard";
    pub const VALIDATION_PENDING: &str = "pending";
    pub const VALIDATION_VALID: &str = "valid";
    pub const VALIDATION_INVALID: &str = "invalid";
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
