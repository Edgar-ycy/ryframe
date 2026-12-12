use std::time::Duration;

use ryframe_adapters::redis_login_protection;
use ryframe_kernel::AppError;

use super::{GENERAL, connect_client, finish_with_cleanup, integration_enabled, redis_error};

const TENANT: &str = "tenant-a";
const USERNAME: &str = "Alice";
const ADDRESS: &str = "192.0.2.1";
const PRINCIPAL_KEY: &str = "ryframe:v0.5:login_fail:principal:alice";
const ADDRESS_KEY: &str = "ryframe:v0.5:login_fail:ip:192.0.2.1";

fn fixture_digest(parts: &[&str]) -> String {
    assert_eq!(parts[0], TENANT);
    parts[1].to_owned()
}

#[tokio::test]
async fn failed_logins_update_both_counts_and_expirations() {
    if !integration_enabled(GENERAL) {
        super::skip_message();
        return;
    }
    let client = connect_client("login-protection").await;
    let port = redis_login_protection(Some((*client).clone()), fixture_digest);
    let keys = [PRINCIPAL_KEY, ADDRESS_KEY];
    let result = async {
        // 模拟已有计数以及将要到期的滑动窗口。
        for key in keys {
            client.set_ex(key, "1", 15).await.map_err(redis_error)?;
        }
        let (first, second) = tokio::join!(
            port.record_failure(TENANT, USERNAME, ADDRESS, 60),
            port.record_failure(TENANT, USERNAME, ADDRESS, 60)
        );
        first.map_err(|error| error.to_string())?;
        second.map_err(|error| error.to_string())?;
        for key in keys {
            let count = client.get(key).await.map_err(redis_error)?;
            let ttl = client.ttl(key).await.map_err(redis_error)?;
            if count.as_deref() != Some("3") || !(16..=60).contains(&ttl) {
                return Err(format!("并发写入后的计数或有效期不正确：{count:?}、{ttl}"));
            }
        }
        if !matches!(
            port.ensure_allowed(TENANT, USERNAME, ADDRESS, 3).await,
            Err(AppError::Authentication(_))
        ) {
            return Err("达到账号登录失败限制后仍允许登录".into());
        }

        client
            .set_ex(PRINCIPAL_KEY, "01", 60)
            .await
            .map_err(redis_error)?;
        if !matches!(
            port.record_failure(TENANT, USERNAME, ADDRESS, 60).await,
            Err(AppError::ServiceUnavailable(_))
        ) || client
            .get(PRINCIPAL_KEY)
            .await
            .map_err(redis_error)?
            .as_deref()
            != Some("01")
            || client
                .get(ADDRESS_KEY)
                .await
                .map_err(redis_error)?
                .as_deref()
                != Some("3")
        {
            return Err("非法账号计数不应被覆盖，也不应修改 IP 计数".into());
        }

        for key in keys {
            client.set_ex(key, "3", 2).await.map_err(redis_error)?;
        }
        tokio::time::sleep(Duration::from_millis(2_200)).await;
        port.ensure_allowed(TENANT, USERNAME, ADDRESS, 3)
            .await
            .map_err(|error| error.to_string())
    }
    .await;

    finish_with_cleanup(result, &[(&client, keys.map(str::to_owned).to_vec())]).await;
}
