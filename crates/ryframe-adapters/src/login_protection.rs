use std::sync::Arc;

use redis::AsyncCommands;
use ryframe_application::ports::auth::LoginProtectionPort;
use ryframe_kernel::{AppError, AppResult};

use crate::RedisClient;

type ScopeDigest = fn(&[&str]) -> String;

struct RedisLoginProtection {
    redis: Option<RedisClient>,
    scope_digest: ScopeDigest,
}

#[async_trait::async_trait]
impl LoginProtectionPort for RedisLoginProtection {
    async fn ensure_allowed(
        &self,
        tenant_id: &str,
        username: &str,
        ip: &str,
        max_attempts: u32,
    ) -> AppResult<()> {
        let Some(redis) = self.redis.as_ref() else {
            return Ok(());
        };
        check_counter(
            redis,
            &principal_key(self.scope_digest, tenant_id, username),
            max_attempts,
            "账户",
        )
        .await?;
        check_counter(
            redis,
            &ip_key(self.scope_digest, tenant_id, ip),
            max_attempts.saturating_mul(2),
            "IP",
        )
        .await
    }

    async fn record_failure(
        &self,
        tenant_id: &str,
        username: &str,
        ip: &str,
        lockout_seconds: u64,
    ) -> AppResult<()> {
        let Some(redis) = self.redis.clone() else {
            return Ok(());
        };
        let principal = principal_key(self.scope_digest, tenant_id, username);
        let address = ip_key(self.scope_digest, tenant_id, ip);
        increment(redis.clone(), principal, lockout_seconds).await?;
        increment(redis, address, lockout_seconds).await
    }

    async fn clear(&self, tenant_id: &str, username: &str, ip: &str) -> AppResult<()> {
        let Some(redis) = self.redis.as_ref() else {
            return Ok(());
        };
        redis
            .del(&principal_key(self.scope_digest, tenant_id, username))
            .await
            .map_err(redis_unavailable)?;
        redis
            .del(&ip_key(self.scope_digest, tenant_id, ip))
            .await
            .map_err(redis_unavailable)?;
        Ok(())
    }
}

/// 构造登录保护端口，使用认证模块提供的作用域摘要。
pub fn redis_login_protection(
    redis: Option<RedisClient>,
    scope_digest: ScopeDigest,
) -> Arc<dyn LoginProtectionPort> {
    Arc::new(RedisLoginProtection {
        redis,
        scope_digest,
    })
}

async fn check_counter(redis: &RedisClient, key: &str, limit: u32, subject: &str) -> AppResult<()> {
    let Some(count) = redis.get(key).await.map_err(redis_unavailable)? else {
        return Ok(());
    };
    let count = count
        .parse::<u32>()
        .map_err(|_| AppError::ServiceUnavailable("登录保护状态无效".into()))?;
    if count < limit {
        return Ok(());
    }
    let ttl = redis.ttl(key).await.map_err(redis_unavailable)?;
    if ttl <= 0 {
        return Ok(());
    }
    Err(AppError::Authentication(format!(
        "{subject}已被临时限制，请 {ttl} 秒后再试"
    )))
}

fn increment(
    redis: RedisClient,
    key: String,
    ttl_seconds: u64,
) -> impl Future<Output = AppResult<()>> + Send + 'static {
    async move {
        let key = redis.scoped_key(&key);
        let watched = [key.clone()];
        redis
            .transaction(&watched, async move |mut connection, mut transaction| {
                let key = key.clone();
                let current: Option<String> = connection.get(&key).await?;
                let next = next_count(current.as_deref())?;
                // 一次 Redis 写入同时更新计数和过期时间。失联时由事务连接报告错误。
                if ttl_seconds == 0 {
                    transaction.del(&key).ignore();
                } else {
                    transaction.set_ex(&key, next, ttl_seconds).ignore();
                }
                transaction.query_async(&mut connection).await
            })
            .await
            .map_err(redis_unavailable)
    }
}

fn next_count(current: Option<&str>) -> redis::RedisResult<i64> {
    let current = match current {
        Some(value) => value
            .parse::<i64>()
            .ok()
            .filter(|count| count.to_string() == value),
        None => Some(0),
    };
    current
        .and_then(|count| count.checked_add(1))
        .ok_or_else(|| {
            redis::RedisError::from((
                redis::ErrorKind::UnexpectedReturnType,
                "登录失败计数不是可递增整数",
            ))
        })
}

fn redis_unavailable(error: impl std::fmt::Display) -> AppError {
    tracing::error!(%error, "登录保护 Redis 操作失败");
    AppError::ServiceUnavailable("登录保护服务暂不可用".into())
}

fn principal_key(scope_digest: ScopeDigest, tenant_id: &str, username: &str) -> String {
    let normalized_username = username.trim().to_lowercase();
    let digest = scope_digest(&[tenant_id, &normalized_username]);
    format!("ryframe:v0.5:login_fail:principal:{digest}")
}

fn ip_key(scope_digest: ScopeDigest, tenant_id: &str, ip: &str) -> String {
    let digest = scope_digest(&[tenant_id, ip.trim()]);
    format!("ryframe:v0.5:login_fail:ip:{digest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(parts: &[&str]) -> String {
        assert_eq!(parts[0], "tenant-a");
        match parts[1] {
            "alice" => "account".into(),
            "192.0.2.1" => "address".into(),
            _ => panic!("登录保护未规范化作用域"),
        }
    }

    #[test]
    fn keys_normalize_principal_and_hide_raw_values() {
        assert_eq!(
            principal_key(digest, "tenant-a", " Alice "),
            principal_key(digest, "tenant-a", "alice")
        );
        assert!(!ip_key(digest, "tenant-a", " 192.0.2.1 ").contains("192.0.2.1"));
    }

    #[tokio::test]
    async fn missing_redis_disables_login_protection_without_error() {
        let store = redis_login_protection(None, digest);
        store
            .ensure_allowed("tenant-a", "alice", "192.0.2.1", 5)
            .await
            .expect("未配置 Redis 时不应阻止登录");
        store
            .record_failure("tenant-a", "alice", "192.0.2.1", 60)
            .await
            .expect("未配置 Redis 时记录失败应为空操作");
        store
            .clear("tenant-a", "alice", "192.0.2.1")
            .await
            .expect("未配置 Redis 时清理应为空操作");
    }

    #[test]
    fn counts_keep_redis_integer_semantics() {
        assert_eq!(next_count(None).expect("新计数"), 1);
        assert_eq!(next_count(Some("-1")).expect("已登记计数"), 0);
        for value in ["01", "-0", "+1", " 1", "9223372036854775807"] {
            assert!(next_count(Some(value)).is_err());
        }
    }
}
