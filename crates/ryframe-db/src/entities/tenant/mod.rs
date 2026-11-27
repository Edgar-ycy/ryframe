//! 租户核心记录及其控制面附属实体。

pub mod capability_override;
pub mod config_bundle;
pub mod config_transfer;
pub mod config_transfer_item;
pub mod data_backup_point;
pub mod data_migration;
pub mod data_migration_item;
pub mod data_placement;
pub mod operation_lease;
pub mod product_plan;
pub mod provision_request;

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "sys_tenant")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    pub tenant_id: String,
    pub name: String,
    pub domain: Option<String>,
    pub status: String,
    #[serde(
        default,
        serialize_with = "ryframe_application::ports::utc_timestamp::serialize_optional",
        deserialize_with = "ryframe_application::ports::utc_timestamp::deserialize_optional"
    )]
    pub expire_at: Option<OffsetDateTime>,
    pub max_users: i32,
    pub max_roles: i32,
    pub max_storage_mb: i64,
    pub max_requests_per_min: i32,
    /// 每当必须使租户会话失效时递增。
    pub session_version: i32,
    /// 租户级授权规则版本，角色权限、菜单权限或部门层级变化时递增。
    pub authorization_epoch: i32,
    /// 用户所属部门与部门树投影的权威版本；独立于权限缓存纪元。
    pub data_scope_version: i64,
    /// 套餐版本或能力覆盖变化时递增；HTTP 契约以十进制字符串传输。
    pub runtime_epoch: i64,
    /// 部门、岗位、字典、可迁移参数、权限、菜单或角色关系变化时递增。
    pub configuration_version: i64,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub created_at: OffsetDateTime,
    #[serde(with = "ryframe_application::ports::utc_timestamp")]
    pub updated_at: OffsetDateTime,
}

impl Model {
    pub const STATUS_PROVISIONING: &str = "provisioning";
    pub const STATUS_ENABLED: &str = "enabled";
    pub const STATUS_PROVISIONING_FAILED: &str = "provisioning_failed";
    pub const STATUS_DISABLED: &str = "disabled";
    pub const STATUS_NORMAL: &str = Self::STATUS_ENABLED;

    pub fn is_available(&self, now: OffsetDateTime) -> bool {
        self.status == Self::STATUS_NORMAL && self.expire_at.is_none_or(|expire_at| expire_at > now)
    }
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
