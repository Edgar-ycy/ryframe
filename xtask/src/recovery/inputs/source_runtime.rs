//! 来源运行收据的纯字段与接续路径契约，不读取文件或运行状态。

pub(crate) const RETRY_DIRECTORY: &str = "verification-retry";
pub(crate) const RETRY_INTENT: &str = "audit/source-verification-retry-intent.json";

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
