use std::sync::Arc;

use ryframe_adapters::redis_client::redis_message_wakeup_publisher;
use ryframe_application::{JobHandler, MessageDispatchJobHandler, MessageRetentionJobHandler};

use super::super::JobWorkerDependencies;

pub(super) fn handlers(dependencies: &JobWorkerDependencies) -> Vec<Arc<dyn JobHandler>> {
    if !dependencies.messaging_enabled {
        return Vec::new();
    }
    let wakeup = dependencies
        .redis
        .as_ref()
        .map(redis_message_wakeup_publisher);
    vec![
        Arc::new(
            MessageDispatchJobHandler::new(dependencies.message.clone(), wakeup)
                .with_redis_wakeup_failure_observer(Arc::new(|| {
                    ryframe_adapters::metrics::record_redis_degraded("message_dispatch_wakeup");
                })),
        ),
        Arc::new(
            MessageRetentionJobHandler::new(dependencies.message.clone()).with_deleted_observer(
                Arc::new(ryframe_adapters::metrics::record_message_retention_deleted),
            ),
        ),
    ]
}
