use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use ryframe_kernel::{AppError, AppResult};

lazy_static::lazy_static! {
    /// 用户查询未命中时使用的进程内 Argon2 哈希。保留有效哈希可使未知用户和
    /// 密码错误两种尝试执行相同的高开销验证，避免账户是否存在成为时序预言机。
    static ref DUMMY_PASSWORD_HASH: String = hash("ryframe-invalid-login-secret")
        .expect("the built-in dummy password must satisfy the Argon2 limits");
}

/// 默认密码策略最小长度。
pub const MIN_PASSWORD_LENGTH: usize = 6;
/// 普通新用户首次登录的初始密码；只能用于带强制改密标志的账号。
pub const INITIAL_USER_PASSWORD: &str = "123456";
/// Argon2 接受的新密码最大长度。
pub const MAX_PASSWORD_LENGTH: usize = 72;
/// OpenAPI/浏览器端使用的默认密码表达式；部署可通过 `[auth.password_policy]` 调整。
pub const COMPLEXITY_PATTERN: &str = r"^[!-~]{6,72}$";

/// 可配置的新密码策略。长度始终受 Argon2 的 72 字节上限约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordPolicy {
    pub min_length: usize,
    pub max_length: usize,
    pub require_uppercase: bool,
    pub require_lowercase: bool,
    pub require_digit: bool,
    pub require_symbol: bool,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min_length: MIN_PASSWORD_LENGTH,
            max_length: MAX_PASSWORD_LENGTH,
            require_uppercase: false,
            require_lowercase: false,
            require_digit: false,
            require_symbol: false,
        }
    }
}

/// 对密码进行 argon2 哈希
///
/// # 错误
/// 密码为空或超出 argon2 长度限制时返回验证失败错误
pub fn hash(password: &str) -> AppResult<String> {
    if password.is_empty() || password.len() > MAX_PASSWORD_LENGTH {
        return Err(AppError::Validation(format!(
            "密码长度必须在 1-{} 之间",
            MAX_PASSWORD_LENGTH
        )));
    }
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(format!("密码哈希失败: {}", e)))
}

/// 验证密码是否匹配哈希值
pub fn verify(password: &str, hash: &str) -> AppResult<bool> {
    let parsed_hash = PasswordHash::new(hash)
        .map_err(|e| AppError::Internal(format!("密码哈希解析失败: {}", e)))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed_hash)
        .is_ok())
}

/// 使用持久化哈希验证给定密码；账户不存在时改用进程内虚拟哈希。
pub fn verify_or_dummy(password: &str, hash: Option<&str>) -> AppResult<bool> {
    verify(password, hash.unwrap_or(DUMMY_PASSWORD_HASH.as_str()))
}

/// 在服务启动时初始化虚拟哈希，避免首个未知账户请求具有可区分的冷路径开销。
pub fn warm_dummy_hash() {
    let _ = DUMMY_PASSWORD_HASH.as_str();
}

/// 只检查 Argon2 能接受的密码长度；用于系统生成的初始密码和 bootstrap 管理员密码。
pub fn validate_length(password: &str) -> AppResult<()> {
    if password.is_empty() || password.len() > MAX_PASSWORD_LENGTH {
        return Err(AppError::Validation(format!(
            "密码长度必须在 1-{MAX_PASSWORD_LENGTH} 之间"
        )));
    }
    Ok(())
}

/// 按部署配置校验新密码。
pub fn validate_with_policy(password: &str, policy: &PasswordPolicy) -> AppResult<()> {
    if password.len() < policy.min_length {
        return Err(AppError::Validation(format!(
            "密码长度不能少于 {} 个字符",
            policy.min_length
        )));
    }
    if password.len() > policy.max_length {
        return Err(AppError::Validation(format!(
            "密码长度不能超过 {} 个字符",
            policy.max_length
        )));
    }
    if !password.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(AppError::Validation(
            "密码只能包含可见 ASCII 字符且不能包含空格".into(),
        ));
    }

    if policy.require_uppercase && !password.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(AppError::Validation("密码必须包含至少一个大写字母".into()));
    }
    if policy.require_lowercase && !password.chars().any(|c| c.is_ascii_lowercase()) {
        return Err(AppError::Validation("密码必须包含至少一个小写字母".into()));
    }
    if policy.require_digit && !password.chars().any(|c| c.is_ascii_digit()) {
        return Err(AppError::Validation("密码必须包含至少一个数字".into()));
    }
    if policy.require_symbol && password.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(AppError::Validation("密码必须包含至少一个特殊字符".into()));
    }

    Ok(())
}

/// 保持旧调用点的默认基线校验；HTTP 入口会使用部署配置的完整策略。
pub fn validate_complexity(password: &str) -> AppResult<()> {
    validate_with_policy(password, &PasswordPolicy::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_accepts_simple_initial_passwords() {
        for value in ["admin123", "123456", "abcdef"] {
            assert!(validate_with_policy(value, &PasswordPolicy::default()).is_ok());
            assert!(validate_length(value).is_ok());
        }
        assert!(validate_length("x").is_ok());
        assert!(validate_length("").is_err());
        assert!(validate_length(&"x".repeat(73)).is_err());
    }

    #[test]
    fn strict_policy_is_configurable() {
        let strict = PasswordPolicy {
            min_length: 8,
            require_uppercase: true,
            require_lowercase: true,
            require_digit: true,
            require_symbol: true,
            ..PasswordPolicy::default()
        };
        assert!(validate_with_policy("Admin123!", &strict).is_ok());
        assert!(validate_with_policy("admin123", &strict).is_err());
    }
}
