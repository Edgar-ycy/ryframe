use std::sync::Arc;

use crate::RedisClient;
use ryframe_application::system::operations::OnlineSessionMetadataStore;

mod keyspace;
mod redis_store;
mod session_codec;

/// 构造 Redis 在线会话索引及元数据端口。
pub fn online_session_metadata_store(client: RedisClient) -> Arc<dyn OnlineSessionMetadataStore> {
    Arc::new(redis_store::RedisOnlineSessionMetadata::new(client))
}
