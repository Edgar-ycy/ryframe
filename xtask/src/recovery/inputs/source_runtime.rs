//! 来源运行收据的纯字段与接续路径契约，不读取文件或运行状态。

use std::path::Path;

pub(crate) const VERIFICATION_DIRECTORY: &str = "verification";

pub(crate) const RETRY_DIRECTORY: &str = "verification-retry";
pub(crate) const RESUME_DIRECTORY: &str = "verification-retry-resume";
pub(crate) const RETRY_INTENT: &str = "audit/source-verification-retry-intent.json";
pub(crate) const RETRY_KIND: &str = "restore-source-verification-retry-intent";
pub(crate) const RESUME_KIND: &str = "restore-source-verification-resume-intent";

pub(crate) fn retry_intent_kind(path: &Path) -> Option<&'static str> {
    match path.file_name().and_then(|name| name.to_str()) {
        Some(RETRY_DIRECTORY) => Some(RETRY_KIND),
        Some(RESUME_DIRECTORY) => Some(RESUME_KIND),
        _ => None,
    }
}

pub(crate) fn is_retry_directory(path: &Path) -> bool {
    retry_intent_kind(path).is_some()
}

pub(crate) fn is_verification_directory(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == VERIFICATION_DIRECTORY)
        || is_retry_directory(path)
}

const FIELDS: &[&str] = &[
    "format_version",
    "kind",
    "status",
    "source_generation",
    "dataset_lineage",
    "before",
    "after",
    "producer",
    "verification",
    "login_audit",
    "cache_cleanup",
    "evidence",
    "write_effects",
    "started_at",
    "verified_at",
    "remote_writes",
    "restore_qualified",
];

pub(crate) fn fields(recovery: bool, retry: bool) -> Vec<&'static str> {
    let mut fields = FIELDS.to_vec();
    if recovery {
        fields.push("recovery");
    }
    if retry {
        fields.push("retry");
    }
    fields
}
