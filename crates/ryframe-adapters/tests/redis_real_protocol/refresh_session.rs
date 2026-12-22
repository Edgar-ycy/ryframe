use ryframe_adapters::{RedisClient, refresh_session_store};
use ryframe_application::ports::auth::{RefreshSessionFamily, RefreshSessionRotation};
use time::OffsetDateTime;
use tokio::sync::Barrier;

use super::{GENERAL, finish_with_cleanup, integration_enabled, redis_config, redis_error};

#[path = "../../src/refresh_session/keyspace.rs"]
mod keyspace;

const TENANT: &str = "tenant-a";
const USER: i64 = 42;
const SID: &str = "s-843a6209-12c6-4aa0-b616-1590380c12bb";
const ORIGINAL: &str = "initial";
const PROPOSALS: [&str; 2] = ["left", "right"];

#[tokio::test]
async fn concurrent_refresh_commits_one_successor_across_two_redis_clients() {
    if !integration_enabled(GENERAL) {
        super::skip_message();
        return;
    }
    for attempts in [["a", "b"], ["a", "a"]] {
        // 每组一个隔离范围。两个实例独立连接，不能共享进程内的事务连接池。
        let (config, _snapshot) = redis_config("refresh-race");
        let first = RedisClient::connect(&config)
            .await
            .expect("连接第一个客户端");
        let second = RedisClient::connect(&config)
            .await
            .expect("连接第二个客户端");
        assert_eq!(first.namespace(), second.namespace());
        assert_ne!(connection_id(&first).await, connection_id(&second).await);
        let keys = vec![
            keyspace::family(SID),
            keyspace::tenant_index(TENANT),
            keyspace::tenant_user_index(TENANT, USER),
        ];
        for key in &keys {
            assert!(!first.exists(key).await.expect("核对独立测试范围"));
        }
        let result = exercise(&first, &second, attempts).await;
        finish_with_cleanup(result, &[(&first, keys)]).await;
    }
}

async fn connection_id(client: &RedisClient) -> i64 {
    redis::cmd("CLIENT")
        .arg("ID")
        .query_async(&mut client.conn().clone())
        .await
        .expect("读取独立连接标识")
}

async fn exercise(
    first: &RedisClient,
    second: &RedisClient,
    attempts: [&str; 2],
) -> Result<(), String> {
    let ports = [
        refresh_session_store(Some(first.clone())),
        refresh_session_store(Some(second.clone())),
    ];
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let expiry = now + 300;
    ports[0]
        .register(RefreshSessionFamily {
            sid: SID.into(),
            tenant_id: TENANT.into(),
            user_id: USER,
            current_jti: ORIGINAL.into(),
            previous_jti: None,
            last_attempt_id: None,
            rotated_at: now,
            absolute_exp: expiry,
            revoked: false,
        })
        .await
        .map_err(|error| error.to_string())?;

    let ready = Barrier::new(2);
    let rotate = async |index: usize| {
        ready.wait().await;
        ports[index]
            .rotate(SID, ORIGINAL, PROPOSALS[index], now, attempts[index])
            .await
            .map_err(|error| error.to_string())
    };
    let (left, right) = tokio::join!(rotate(0), rotate(1));
    let winner = committed(&[left?, right?], attempts, now)?;
    let current = PROPOSALS[winner];
    let image = second
        .hgetall(keyspace::family(SID))
        .await
        .map_err(redis_error)?;
    let expiry = expiry.to_string();
    let rotated_at = now.to_string();
    let fields = [
        ("current_jti", current),
        ("previous_jti", ORIGINAL),
        ("last_attempt_id", attempts[winner]),
        ("revoked", "0"),
        ("rotated_at", rotated_at.as_str()),
        ("absolute_exp", expiry.as_str()),
    ];
    if fields
        .iter()
        .any(|(key, expected)| image.get(*key).map(String::as_str) != Some(*expected))
    {
        return Err("真实 Redis 会话族与唯一成功结果不一致".into());
    }
    let peer = &ports[1 - winner];
    let next = peer
        .rotate(SID, current, "next", now + 1, "next-attempt")
        .await
        .map_err(|error| error.to_string())?;
    if !matches!(next, RefreshSessionRotation::Rotated { current_jti, issued_at }
        if current_jti == "next" && issued_at == now + 1)
    {
        return Err("另一个实例无法使用已提交的后继继续轮换".into());
    }

    // 用显式时间越过五秒宽限，不等待墙钟。过期重放撤销整族，两边都必须看见。
    let replay = ports[winner]
        .rotate(SID, current, "unused", now + 7, "other-attempt")
        .await
        .map_err(|error| error.to_string())?;
    let after = peer
        .rotate(SID, "next", "unused", now + 7, "after-revocation")
        .await
        .map_err(|error| error.to_string())?;
    if replay != RefreshSessionRotation::Replayed
        || after != RefreshSessionRotation::MissingOrRevoked
    {
        return Err("宽限期后重放未在两个实例间撤销同一会话族".into());
    }
    Ok(())
}

fn committed(
    outcomes: &[RefreshSessionRotation; 2],
    attempts: [&str; 2],
    now: i64,
) -> Result<usize, String> {
    let winner = match outcomes {
        [
            RefreshSessionRotation::Rotated { .. },
            RefreshSessionRotation::Rotated { .. },
        ] => {
            return Err("同一原始令牌产生了两个已提交的后继".into());
        }
        [RefreshSessionRotation::Rotated { .. }, _] => 0,
        [_, RefreshSessionRotation::Rotated { .. }] => 1,
        _ => return Err("同一原始令牌没有成功轮换".into()),
    };
    let current = PROPOSALS[winner];
    let rotated = RefreshSessionRotation::Rotated {
        current_jti: current.into(),
        issued_at: now,
    };
    let other = if attempts[0] == attempts[1] {
        RefreshSessionRotation::Recovered {
            current_jti: current.into(),
            issued_at: now,
        }
    } else {
        RefreshSessionRotation::Concurrent
    };
    if outcomes[winner] != rotated || outcomes[1 - winner] != other {
        return Err("同次重试应返回已提交的后继，异次竞争只应报告并发".into());
    }
    Ok(winner)
}
