use std::fmt;

use serde::Deserialize;

/// 认证配置
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    /// JWT 签名密钥（生产环境务必修改）
    pub jwt_secret: String,
    /// 访问令牌过期时间（如 "1h", "30m"）
    pub access_token_expire: String,
    /// 刷新令牌过期时间（如 "168h" 即 7 天）
    pub refresh_token_expire: String,
    /// 最大登录失败次数（连续失败后锁定，默认 5）
    #[serde(default = "default_max_login_attempts")]
    pub max_login_attempts: u32,
    /// 登录锁定时间（分钟，默认 30）
    #[serde(default = "default_lockout_duration_minutes")]
    pub lockout_duration_minutes: u32,
    /// 新密码复杂度策略；默认只要求 6～72 个可见 ASCII 字符。
    #[serde(default)]
    pub password_policy: PasswordPolicyConfig,
}

/// 可通过 `[auth.password_policy]` 调整的密码规则。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PasswordPolicyConfig {
    pub min_length: usize,
    pub max_length: usize,
    pub require_uppercase: bool,
    pub require_lowercase: bool,
    pub require_digit: bool,
    pub require_symbol: bool,
}

impl Default for PasswordPolicyConfig {
    fn default() -> Self {
        Self {
            min_length: 6,
            max_length: 72,
            require_uppercase: false,
            require_lowercase: false,
            require_digit: false,
            require_symbol: false,
        }
    }
}

impl fmt::Debug for AuthConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthConfig")
            .field("jwt_secret", &"<redacted>")
            .field("access_token_expire", &self.access_token_expire)
            .field("refresh_token_expire", &self.refresh_token_expire)
            .field("max_login_attempts", &self.max_login_attempts)
            .field("lockout_duration_minutes", &self.lockout_duration_minutes)
            .field("password_policy", &self.password_policy)
            .finish()
    }
}

fn default_max_login_attempts() -> u32 {
    5
}

fn default_lockout_duration_minutes() -> u32 {
    30
}

// #[derive(Default)] 不能用于 AuthConfig，因为 serde 的 default 函数
// 语义不同（expire 需非空字符串），必须手动维护对应关系。
impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            jwt_secret: "development-secret-do-not-use-in-production".into(),
            access_token_expire: "1h".into(),
            refresh_token_expire: "168h".into(),
            max_login_attempts: default_max_login_attempts(),
            lockout_duration_minutes: default_lockout_duration_minutes(),
            password_policy: PasswordPolicyConfig::default(),
        }
    }
}
