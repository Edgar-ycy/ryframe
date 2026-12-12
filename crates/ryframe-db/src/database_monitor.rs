use std::{sync::Arc, time::Duration};

use ryframe_application::ports::health::{
    DatabaseMonitor, DatabaseNodeHealth, DatabaseTopologyHealth,
};
use sea_orm::{DatabaseBackend, FromQueryResult, Statement};

use crate::ControlDatabaseCluster;

#[derive(Debug, FromQueryResult)]
struct ActiveConnectionRow {
    value: i64,
}

struct SeaOrmDatabaseMonitor {
    database: ControlDatabaseCluster,
}

pub fn database_monitor(database: ControlDatabaseCluster) -> Arc<dyn DatabaseMonitor> {
    Arc::new(SeaOrmDatabaseMonitor { database })
}

#[async_trait::async_trait]
impl DatabaseMonitor for SeaOrmDatabaseMonitor {
    async fn ping(&self) -> bool {
        // 就绪探针只保障写路径；副本与业务数据源的状态由运行时拓扑端点读取快照。
        matches!(
            tokio::time::timeout(
                Duration::from_secs(2),
                crate::connection::ping(self.database.write()),
            )
            .await,
            Ok(Ok(()))
        )
    }

    async fn active_connections(&self) -> Option<i64> {
        let db = self.database.write();
        let backend = db.get_database_backend();
        if backend != DatabaseBackend::MySql {
            return None;
        }
        let sql = "SELECT CAST(VARIABLE_VALUE AS SIGNED) AS value \
                   FROM performance_schema.global_status \
                   WHERE VARIABLE_NAME = 'THREADS_CONNECTED'";

        ActiveConnectionRow::find_by_statement(Statement::from_sql_and_values(backend, sql, []))
            .one(db)
            .await
            .ok()
            .flatten()
            .map(|row| row.value)
    }

    async fn topology_health(&self) -> DatabaseTopologyHealth {
        let health = self.database.health().await;
        DatabaseTopologyHealth {
            primary_healthy: health.primary_healthy,
            replicas: health.replicas.into_iter().map(map_node_health).collect(),
            sources: health.sources.into_iter().map(map_node_health).collect(),
        }
    }
}

fn map_node_health(health: crate::DatabaseNodeHealth) -> DatabaseNodeHealth {
    DatabaseNodeHealth {
        name: health.name,
        healthy: health.healthy,
        consecutive_failures: health.consecutive_failures,
        consecutive_successes: health.consecutive_successes,
    }
}
