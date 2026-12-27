use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CardId, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharedCard {
    pub card_id: CardId,
    pub title: String,
    pub project_name: String,
    pub account: String,
    pub url: Option<String>,
    pub shared_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SharePreview {
    pub account: String,
    pub file_name: String,
    pub description: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CardSharing {
    Preview { preview: SharePreview },
    Shared { shared: SharedCard },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareCard {
    pub card_id: CardId,
    pub preview: SharePreview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetShareCards {
    pub project_id: ProjectId,
    pub on: bool,
}
