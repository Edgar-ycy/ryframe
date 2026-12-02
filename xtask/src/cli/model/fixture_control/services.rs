use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureServiceOperation {
    Rustfs,
    Redis,
    Buckets,
    Status,
    Close,
    HandoffRustfs,
    Reconcile,
    Recover,
    Restart,
    RestartRedis,
    RetainedRedisStatus,
    RestartRedisAfterHandoff,
}

impl FixtureServiceOperation {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Rustfs => "rustfs",
            Self::Redis => "redis",
            Self::Buckets => "buckets",
            Self::Status => "status",
            Self::Close => "close",
            Self::HandoffRustfs => "handoff-rustfs",
            Self::Reconcile => "reconcile",
            Self::Recover => "recover",
            Self::Restart => "restart",
            Self::RestartRedis => "restart-redis",
            Self::RetainedRedisStatus => "retained-redis-status",
            Self::RestartRedisAfterHandoff => "restart-redis-after-handoff",
        }
    }

    pub(crate) const fn is_read_only(self) -> bool {
        matches!(self, Self::Status | Self::RetainedRedisStatus)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureServicesCommand {
    Help,
    Run(FixtureServicesOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureServicesOptions {
    pub(crate) operation: FixtureServiceOperation,
    pub(crate) review: PathBuf,
    pub(crate) environment: PathBuf,
    pub(crate) owner_binding: Option<PathBuf>,
}

impl FixtureServicesCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Run(options) => options.operation.as_str(),
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        matches!(self, Self::Run(options) if !options.operation.is_read_only())
    }
}
