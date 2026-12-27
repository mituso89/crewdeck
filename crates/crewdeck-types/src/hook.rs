use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardPurpose, UnknownVariant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum HookEventName {
    #[serde(rename = "task.started")]
    TaskStarted,
    #[serde(rename = "card.waiting")]
    CardWaiting,
    #[serde(rename = "pull_request.opened")]
    PullRequestOpened,
    #[serde(rename = "check.failed")]
    CheckFailed,
    #[serde(rename = "task.finished")]
    TaskFinished,
    #[serde(rename = "crewmate.stopped")]
    CrewmateStopped,
}

impl HookEventName {
    pub const ALL: [Self; 6] = [
        Self::TaskStarted,
        Self::CardWaiting,
        Self::PullRequestOpened,
        Self::CheckFailed,
        Self::TaskFinished,
        Self::CrewmateStopped,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TaskStarted => "task.started",
            Self::CardWaiting => "card.waiting",
            Self::PullRequestOpened => "pull_request.opened",
            Self::CheckFailed => "check.failed",
            Self::TaskFinished => "task.finished",
            Self::CrewmateStopped => "crewmate.stopped",
        }
    }
}

impl fmt::Display for HookEventName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HookEventName {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|name| name.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type")]
pub enum HookMessage {
    #[serde(rename = "task.started")]
    TaskStarted { timestamp: String, data: HookTask },
    #[serde(rename = "card.waiting")]
    CardWaiting {
        timestamp: String,
        data: HookWaitingCard,
    },
    #[serde(rename = "pull_request.opened")]
    PullRequestOpened {
        timestamp: String,
        data: HookPullRequest,
    },
    #[serde(rename = "check.failed")]
    CheckFailed {
        timestamp: String,
        data: HookFailedCheck,
    },
    #[serde(rename = "task.finished")]
    TaskFinished {
        timestamp: String,
        data: HookFinishedTask,
    },
    #[serde(rename = "crewmate.stopped")]
    CrewmateStopped { timestamp: String, data: HookTask },
}

impl HookMessage {
    #[must_use]
    pub const fn event(&self) -> HookEventName {
        match self {
            Self::TaskStarted { .. } => HookEventName::TaskStarted,
            Self::CardWaiting { .. } => HookEventName::CardWaiting,
            Self::PullRequestOpened { .. } => HookEventName::PullRequestOpened,
            Self::CheckFailed { .. } => HookEventName::CheckFailed,
            Self::TaskFinished { .. } => HookEventName::TaskFinished,
            Self::CrewmateStopped { .. } => HookEventName::CrewmateStopped,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookTask {
    pub project: String,
    pub task: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookWaitingCard {
    #[serde(flatten)]
    pub task: HookTask,
    pub card: HookCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookCard {
    pub kind: CardPurpose,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookPullRequest {
    #[serde(flatten)]
    pub task: HookTask,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookFailedCheck {
    #[serde(flatten)]
    pub task: HookTask,
    pub check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookFinishedTask {
    #[serde(flatten)]
    pub task: HookTask,
    pub result: HookResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HookResult {
    Landed,
    Merged,
    Discarded,
    Closed,
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::HookEventName;

    #[test]
    fn the_six_event_names_are_the_public_ones() {
        assert_eq!(
            HookEventName::ALL.map(HookEventName::as_str),
            [
                "task.started",
                "card.waiting",
                "pull_request.opened",
                "check.failed",
                "task.finished",
                "crewmate.stopped",
            ]
        );
    }

    #[test]
    fn an_event_name_reads_the_same_as_text_and_as_json() {
        for name in HookEventName::ALL {
            assert_eq!(serde_json::to_string(&name).unwrap(), format!("\"{name}\""));
            assert_eq!(name.as_str().parse::<HookEventName>(), Ok(name));
        }
        assert!("task.paused".parse::<HookEventName>().is_err());
    }
}
