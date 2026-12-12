use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use ryframe_application::{
    JobWakeupStream, JobWakeupTransport, MessageWakeupPublisher,
    system::operations::MESSAGE_DISPATCH_REDIS_CHANNEL,
};

use super::RedisClient;

struct RedisJobWakeupTransport {
    client: RedisClient,
}

pub fn redis_job_wakeup_transport(client: &RedisClient) -> Arc<dyn JobWakeupTransport> {
    Arc::new(RedisJobWakeupTransport {
        client: client.clone(),
    })
}

#[async_trait]
impl JobWakeupTransport for RedisJobWakeupTransport {
    async fn publish(&self, channel: &str, payload: &str) -> Result<(), String> {
        self.client
            .publish(channel, payload)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn subscribe(&self, channel: &str) -> Result<JobWakeupStream, String> {
        let subscription = self
            .client
            .subscribe(channel)
            .await
            .map_err(|error| error.to_string())?;
        let messages = subscription.into_on_message().map(|message| {
            message
                .get_payload::<String>()
                .map_err(|error| error.to_string())
        });
        Ok(Box::pin(messages) as JobWakeupStream)
    }
}

struct RedisMessageWakeupPublisher {
    client: RedisClient,
}

pub fn redis_message_wakeup_publisher(client: &RedisClient) -> Arc<dyn MessageWakeupPublisher> {
    Arc::new(RedisMessageWakeupPublisher {
        client: client.clone(),
    })
}

#[async_trait]
impl MessageWakeupPublisher for RedisMessageWakeupPublisher {
    async fn publish(&self, message_id: i64) -> Result<(), String> {
        self.client
            .publish(MESSAGE_DISPATCH_REDIS_CHANNEL, message_id.to_string())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}
