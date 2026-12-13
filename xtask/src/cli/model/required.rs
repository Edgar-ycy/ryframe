use super::{BTreeMap, CliError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiredEvent {
    WorkflowDispatch,
    Push,
    PullRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiredAction {
    Opened,
    Synchronize,
    Reopened,
    Edited,
}

impl RequiredAction {
    pub(in crate::cli) fn parse(
        event: RequiredEvent,
        value: Option<&str>,
    ) -> Result<Option<Self>, CliError> {
        match (event, value.unwrap_or_default()) {
            (RequiredEvent::Push | RequiredEvent::WorkflowDispatch, "") => Ok(None),
            (RequiredEvent::WorkflowDispatch, _) => {
                Err(CliError::new("手动全量事件不得提供 --action"))
            }
            (RequiredEvent::Push, _) => Err(CliError::new("push 事件不得提供 --action")),
            (RequiredEvent::PullRequest, "opened") => Ok(Some(Self::Opened)),
            (RequiredEvent::PullRequest, "synchronize") => Ok(Some(Self::Synchronize)),
            (RequiredEvent::PullRequest, "reopened") => Ok(Some(Self::Reopened)),
            (RequiredEvent::PullRequest, "edited") => Ok(Some(Self::Edited)),
            (RequiredEvent::PullRequest, "") => {
                Err(CliError::new("pull_request 事件必须提供 --action"))
            }
            (RequiredEvent::PullRequest, _) => Err(CliError::new(
                "pull_request --action 只允许 opened、synchronize、reopened 或 edited",
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Synchronize => "synchronize",
            Self::Reopened => "reopened",
            Self::Edited => "edited",
        }
    }
}

impl RequiredEvent {
    pub(in crate::cli) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "push" => Ok(Self::Push),
            "pull_request" => Ok(Self::PullRequest),
            "workflow_dispatch" => Ok(Self::WorkflowDispatch),
            _ => Err(CliError::new(
                "--event 只允许 push、pull_request 或 workflow_dispatch",
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::WorkflowDispatch => "workflow_dispatch",
            Self::PullRequest => "pull_request",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiredJobResult {
    Success,
    Failure,
    Cancelled,
    Skipped,
}

impl RequiredJobResult {
    pub(in crate::cli) fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "success" => Ok(Self::Success),
            "failure" => Ok(Self::Failure),
            "cancelled" => Ok(Self::Cancelled),
            "skipped" => Ok(Self::Skipped),
            _ => Err(CliError::new(format!(
                "required job 结果只允许 success、failure、cancelled 或 skipped，实际为 {value}"
            ))),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequiredNeed {
    pub(crate) result: RequiredJobResult,
    pub(crate) outputs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequiredOptions {
    pub(crate) event: RequiredEvent,
    pub(crate) action: Option<RequiredAction>,
    pub(crate) needs: BTreeMap<String, RequiredNeed>,
}
