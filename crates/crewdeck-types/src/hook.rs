use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service_key::send_optional_secret;
use crate::{CardPurpose, HookId, HookMessageId, KeyLink, ProjectId, SecretText, UnknownVariant};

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
    Done,
    Failed,
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum HookEvent {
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

impl HookEvent {
    pub const ALL: [Self; 6] = [
        Self::TaskStarted,
        Self::CardWaiting,
        Self::PullRequestOpened,
        Self::CheckFailed,
        Self::TaskFinished,
        Self::CrewmateStopped,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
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

impl fmt::Display for HookEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HookEvent {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|event| event.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum HookKind {
    Webhook,
    Slack,
    Teams,
    Script,
    BeforeStart,
}

impl HookKind {
    pub const ALL: [Self; 5] = [
        Self::Webhook,
        Self::Slack,
        Self::Teams,
        Self::Script,
        Self::BeforeStart,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Slack => "slack",
            Self::Teams => "teams",
            Self::Script => "script",
            Self::BeforeStart => "beforeStart",
        }
    }

    #[must_use]
    pub fn runs_a_program(self) -> bool {
        matches!(self, Self::Script | Self::BeforeStart)
    }
}

impl fmt::Display for HookKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HookKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hook {
    pub id: HookId,
    pub name: String,
    pub project_id: Option<ProjectId>,
    pub kind: HookKind,
    pub events: Vec<HookEvent>,
    pub command: Option<Vec<String>>,
    pub key: Option<KeyLink>,
    pub key_problem: Option<String>,
    pub enabled: bool,
    pub paused_reason: Option<String>,
    pub created_at_ms: i64,
    pub runs: Vec<HookRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookRun {
    pub id: HookMessageId,
    pub task: String,
    pub event: HookEvent,
    pub tries: u32,
    pub succeeded: Option<bool>,
    pub detail: Option<String>,
    pub next_try_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddHook {
    pub name: String,
    pub project_id: Option<ProjectId>,
    pub kind: HookKind,
    #[serde(default)]
    pub events: Vec<HookEvent>,
    #[serde(serialize_with = "send_optional_secret")]
    pub address: Option<SecretText>,
    pub command: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddedHook {
    pub hook_id: HookId,
    pub signing_key: Option<String>,
    pub hooks: Vec<Hook>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetHookEnabled {
    pub hook_id: HookId,
    pub on: bool,
}

#[cfg(test)]
mod tests {
    use super::{HookEvent, HookKind};

    #[test]
    fn string_forms_match_serde() {
        for event in HookEvent::ALL {
            assert_eq!(
                serde_json::to_string(&event).unwrap(),
                format!("\"{event}\"")
            );
            assert_eq!(event.as_str().parse::<HookEvent>(), Ok(event));
        }
        for kind in HookKind::ALL {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{kind}\""));
            assert_eq!(kind.as_str().parse::<HookKind>(), Ok(kind));
        }
    }
}
