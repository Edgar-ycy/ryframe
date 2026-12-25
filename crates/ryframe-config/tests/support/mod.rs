use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use ryframe_config::{AppConfig, Environment};
use ryframe_kernel::AppError;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub const PRODUCTION: &str = r#"
scope_id = "production-file-contract"
snowflake_worker_id = 8
[auth]
jwt_secret = "production-jwt-secret-must-remain-private-123456789"
[monitor]
metrics_bearer_token = "production-metrics-token-must-remain-private-123456789"
[api_docs]
enabled = false
[redis]
mode = "required"
password = "production-redis-private"
[cors]
allow_origins = ["https://example.com"]
[object_storage]
backend = "s3"
endpoint = "https://storage.example.com"
access_key = "production-access-private"
secret_key = "production-storage-private"
use_ssl = true
"#;

pub struct Fixture {
    pub directory: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local-tests/config-file-contracts")
            .join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("app.toml"),
            include_str!("../../../../config/app.toml"),
        )
        .unwrap();
        Self { directory }
    }

    pub fn write(&self, environment: Environment, text: &str) {
        let mut base: toml::Table =
            toml::from_str(include_str!("../../../../config/app.toml")).unwrap();
        if let Ok(overlay) = toml::from_str::<toml::Table>(text) {
            merge(&mut base, &overlay);
            base.insert(
                "environment".into(),
                toml::Value::String(environment.as_str().into()),
            );
            fs::write(
                self.directory.join("app.toml"),
                toml::to_string(&base).unwrap(),
            )
            .unwrap();
        } else {
            fs::write(self.directory.join("app.toml"), text).unwrap();
        }
    }

    pub fn load(&self, environment: Environment) -> AppConfig {
        let _ = environment;
        AppConfig::load_default(&self.directory).expect("文件配置应有效")
    }

    pub fn error(&self, environment: Environment) -> String {
        let _ = environment;
        match AppConfig::load_default(&self.directory).unwrap_err() {
            AppError::Config(message) => message,
            other => panic!("应为配置错误：{other:?}"),
        }
    }
}

fn merge(base: &mut toml::Table, overlay: &toml::Table) {
    for (key, value) in overlay {
        match (base.get_mut(key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(overlay)) => merge(base, overlay),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}
