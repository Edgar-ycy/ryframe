use std::{fmt, str::FromStr};

use ryframe_kernel::AppError;
use serde::Deserialize;

/// 应用运行环境。
///
/// 运行模式只由 `config/app.toml` 的 `environment` 字段选择。
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    /// 本地开发环境。
    #[default]
    Dev,
    /// 隔离运行环境。
    Test,
    /// 生产环境。
    Prod,
}

impl Environment {
    /// 返回日志使用的稳定运行模式标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Test => "test",
            Self::Prod => "prod",
        }
    }

    /// 当前是否为生产环境。
    pub const fn is_production(self) -> bool {
        matches!(self, Self::Prod)
    }

    /// 当前是否为隔离运行环境。
    pub const fn is_test(self) -> bool {
        matches!(self, Self::Test)
    }
}

impl FromStr for Environment {
    type Err = AppError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "dev" => Ok(Self::Dev),
            "test" => Ok(Self::Test),
            "prod" => Ok(Self::Prod),
            other => Err(AppError::Config(format!(
                "environment 必须精确设置为 dev、test 或 prod，当前值: {other}"
            ))),
        }
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
