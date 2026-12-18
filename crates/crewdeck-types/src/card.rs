use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardId, TaskId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CardPoster {
    App,
    FirstMate,
    Crewmate,
    Permission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: CardId,
    pub task_id: TaskId,
    pub title: String,
    pub body_html: String,
    pub shape: CardShape,
    pub posted_by: CardPoster,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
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
