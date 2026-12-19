use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardId, TaskId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: CardId,
    pub task_id: TaskId,
    pub title: String,
    pub body_html: String,
    pub shape: CardShape,
    pub purpose: CardPurpose,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CardPurpose {
    Decision,
    Note,
    Permission,
    PullRequestMerge,
    LocalMerge,
}

impl CardPurpose {
    #[must_use]
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Note => "note",
            Self::Permission => "permission",
            Self::PullRequestMerge => "pull_request_merge",
            Self::LocalMerge => "local_merge",
        }
    }

    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "decision" => Some(Self::Decision),
            "note" => Some(Self::Note),
            "permission" => Some(Self::Permission),
            "pull_request_merge" => Some(Self::PullRequestMerge),
            "local_merge" => Some(Self::LocalMerge),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CardShape {
    Decision {
        options: Vec<DecisionOption>,
        answer: Option<String>,
        expired_at_ms: Option<i64>,
    },
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub recommended: bool,
}
