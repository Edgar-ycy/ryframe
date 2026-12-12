#[cfg(feature = "redis-api")]
pub mod application_ports;
#[cfg(feature = "redis-client")]
mod authorization_cache;
pub mod backup;
#[cfg(feature = "redis-api")]
pub mod cache;
#[cfg(feature = "redis-api")]
pub mod distributed_lock;
#[cfg(feature = "spreadsheet")]
pub mod excel;
pub mod file_upload;
pub mod i18n;
#[cfg(feature = "redis-api")]
pub mod idempotency;
#[cfg(feature = "redis-api")]
mod login_protection;
#[cfg(feature = "monitoring")]
pub mod metrics;
#[cfg(feature = "monitoring")]
pub mod monitor;
#[cfg(feature = "redis-api")]
mod online_sessions;
#[cfg(feature = "redis-api")]
pub mod rate_limit;
#[cfg(feature = "redis-client")]
pub mod redis_client;
#[cfg(feature = "redis-api")]
pub mod refresh_session;
pub mod resilience;
pub mod storage;
#[cfg(feature = "otel")]
pub mod telemetry;
#[cfg(feature = "tenant-config-archive")]
mod tenant_config_archive;
#[cfg(feature = "redis-api")]
pub mod token_blacklist;

#[cfg(feature = "redis-client")]
pub use authorization_cache::redis_authorization_cache;
#[cfg(feature = "redis-api")]
pub use login_protection::redis_login_protection;
#[cfg(feature = "redis-api")]
pub use online_sessions::online_session_metadata_store;
#[cfg(feature = "tenant-config-archive")]
pub use tenant_config_archive::tenant_config_archive;

#[cfg(feature = "redis-api")]
pub use cache::{
    BreakdownGuard, Cache, CacheBackend, CacheStrategy, CacheWarmer, LocalMemoryCache, NoopCache,
    RedisCache,
};
#[cfg(feature = "redis-api")]
pub use distributed_lock::{
    DistributedLock, LocalDistributedLock, LockGuard, RedisDistributedLock, create_distributed_lock,
};
#[cfg(feature = "redis-client")]
pub use redis_client::{RedisClient, RedisNamespace, RedisTransactionConnection};
#[cfg(feature = "redis-api")]
pub use refresh_session::{
    RefreshFamily, RefreshRotation, RefreshSessionIdentity, RefreshSessionRevocation,
    RefreshSessionStore, refresh_session_store,
};
#[cfg(feature = "redis-api")]
pub use token_blacklist::TokenBlacklist;
