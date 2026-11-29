use std::path::Path;

use serde_json::{Value, json};

pub(crate) const UUID: &str = "11111111-1111-1111-1111-111111111111";

pub(crate) fn review(local: &Path, keys: [&str; 4], mysql: Value, rustfs: Value) -> Value {
    let mut scopes = serde_json::Map::new();
    for side in ["seed", "base", "candidate"] {
        let scope = format!("{side}-scope");
        let namespace = format!("ryframe:{{{scope}}}:");
        let databases = keys
            .into_iter()
            .map(|key| {
                json!({
                    "key": key,
                    "database": database_name(side, key),
                    "expected_server_uuid": UUID,
                    "connection_file": local.join("mysql.cnf"),
                    "host": "127.0.0.1",
                    "port": 3306,
                })
            })
            .collect::<Vec<_>>();
        scopes.insert(
            side.into(),
            json!({
                "scope_id": scope,
                "runtime_dir": local.join(format!("{side}-runtime")),
                "identity_ledger": local.join(format!("{side}-identities")),
                "api_url": "http://127.0.0.1:28080",
                "worker_ready_url": "http://127.0.0.1:28081/readyz",
                "frontend_url": "http://127.0.0.1:28082",
                "objects": {"endpoint": "http://127.0.0.1:29000", "region": "test-region"},
                "redis": {
                    "url": "redis://127.0.0.1:26379/0",
                    "namespace": namespace,
                    "ownership_key": format!("{namespace}.ryframe-owner"),
                    "ownership_value": format!("ryframe-owner:v1:{scope}:redis"),
                },
                "databases": databases,
            }),
        );
    }
    json!({
        "kind": "review-only-perf-resource-plan-with-readonly-preflight",
        "ready_for_execution": true,
        "scopes": scopes,
        "tools": {
            "mysql": mysql,
            "mysqldump": mysql,
            "rustfs": rustfs,
            "redis_server": {"distribution": "fixture", "resolved_path": "/usr/bin/redis-server", "sha256": "a".repeat(64)},
        },
        "services": {
            "rustfs": {"api": "http://127.0.0.1:29000", "console": "http://127.0.0.1:29001", "data_dir": local.join("objects")},
            "redis": {"directory": local.join("redis")},
        },
        "reference": {
            "source": {"databases": [{"server_uuid": UUID, "database": "protected_source"}]},
            "protected_target": {"databases": [{"server_uuid": UUID, "database": "protected_target"}]},
        },
    })
}

pub(crate) fn database_name(side: &str, key: &str) -> String {
    format!("{side}_{}", key.replace('-', "_"))
}
