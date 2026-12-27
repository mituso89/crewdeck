use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::CardPurpose;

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
}
