use std::path::Path;

use ryframe_kernel::{AppError, AppResult};

use super::{
    defaults::apply_job_mode_default,
    diagnostics::{configuration_error, read_table, redact_values},
    security::reject_removed_secret_encoding,
    validation::reject_removed_database_fields,
};
use crate::{AppConfig, Environment};

mod connections;

impl AppConfig {
    /// 读取唯一配置文件，并核验文件声明的运行模式与调用方要求一致。
    pub fn read_document(
        config_dir: impl AsRef<Path>,
        environment: Environment,
    ) -> AppResult<toml::Table> {
        let directory = config_dir.as_ref();
        let table = read_single(directory)?;
        let declared = declared_environment(&table, &directory.join("app.toml"))?;
        if declared != environment {
            return Err(AppError::Config(format!(
                "配置文件 {} 的 environment 与所选运行模式不一致",
                directory.join("app.toml").display()
            )));
        }
        Ok(table)
    }

    /// 日常启动入口：只读取固定位置 `config/app.toml`，运行模式来自文件根字段。
    pub fn load_default(config_dir: impl AsRef<Path>) -> AppResult<Self> {
        let directory = config_dir.as_ref();
        let table = read_single(directory)?;
        let environment = declared_environment(&table, &directory.join("app.toml"))?;
        Self::from_document(directory, table, environment)
    }

    /// 隔离验收可显式绑定临时配置目录和运行模式；不会读取环境变量。
    pub fn load(config_dir: impl AsRef<Path>, environment: Environment) -> AppResult<Self> {
        let directory = config_dir.as_ref();
        let table = Self::read_document(directory, environment)?;
        Self::from_document(directory, table, environment)
    }

    fn from_document(
        directory: &Path,
        mut table: toml::Table,
        environment: Environment,
    ) -> AppResult<Self> {
        let context = directory.join("app.toml").display().to_string();
        let job_mode_was_explicit = table
            .get("jobs")
            .and_then(toml::Value::as_table)
            .is_some_and(|jobs| jobs.contains_key("mode"));
        apply_job_mode_default(&mut table, environment);

        let mut config: AppConfig = table.clone().try_into().map_err(|mut error: toml::de::Error| {
            error.set_input(None);
            let rendered = error.to_string();
            let field_path = rendered.strip_prefix(error.message()).unwrap_or_default();
            AppError::Config(format!(
                "配置文件 {context} 字段反序列化失败：{}{field_path}；请按字段类型、必填项和允许值修正 TOML",
                redact_values(&table, error.message())
            ))
        })?;
        config.environment = environment;
        if let Some(redis) = &mut config.redis {
            redis.set_scope_id(config.scope_id.clone());
        }
        config
            .validate()
            .map_err(|error| configuration_error(&context, &table, error))?;
        if environment.is_production()
            && job_mode_was_explicit
            && config.jobs.mode != crate::JobWorkerMode::External
        {
            return Err(AppError::Config(format!(
                "配置文件 {context} 的 jobs.mode 必须为 \"external\"；请使用独立的 ryframe-worker 进程消费任务"
            )));
        }
        Ok(config)
    }
}

fn read_single(directory: &Path) -> AppResult<toml::Table> {
    let path = directory.join("app.toml");
    let table = read_table(&path)?;
    validate_document(&table, &path.display().to_string())?;
    Ok(table)
}

fn declared_environment(table: &toml::Table, path: &Path) -> AppResult<Environment> {
    table
        .get("environment")
        .cloned()
        .ok_or_else(|| {
            AppError::Config(format!(
                "配置文件 {} 缺少根字段 environment",
                path.display()
            ))
        })?
        .try_into::<Environment>()
        .map_err(|_| {
            AppError::Config(format!(
                "配置文件 {} 的 environment 必须是 dev、test 或 prod",
                path.display()
            ))
        })
}

fn validate_document(table: &toml::Table, context: &str) -> AppResult<()> {
    let checked = || -> AppResult<()> {
        reject_removed_secret_encoding(table)?;
        reject_removed_database_fields(table)?;
        connections::validate(table)
    };
    checked().map_err(|error| configuration_error(context, table, error))
}
