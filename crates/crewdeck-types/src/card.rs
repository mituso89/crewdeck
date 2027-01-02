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
    pub remember_command: Option<String>,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub together: Vec<TaskId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CardPurpose {
    Decision,
    Note,
    Permission,
    Merge,
}

impl CardPurpose {
    #[must_use]
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Note => "note",
            Self::Permission => "permission",
            Self::Merge => "merge",
        }
    }

    #[must_use]
    pub fn can_be_shared(self) -> bool {
        matches!(self, Self::Decision | Self::Note)
    }

    #[must_use]
    pub fn needs_proof(self) -> bool {
        matches!(self, Self::Permission | Self::Merge)
    }

    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "decision" => Some(Self::Decision),
            "note" => Some(Self::Note),
            "permission" => Some(Self::Permission),
            "merge" => Some(Self::Merge),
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

impl Card {
    #[must_use]
    pub fn offers(&self, option_id: &str) -> bool {
        matches!(
            &self.shape,
            CardShape::Decision { options, .. } if options.iter().any(|option| option.id == option_id)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub recommended: bool,
}

#[cfg(test)]
mod tests {
    use super::CardPurpose;

    #[test]
    fn only_merges_and_permissions_need_proof_from_a_phone() {
        assert!(CardPurpose::Merge.needs_proof());
        assert!(CardPurpose::Permission.needs_proof());
        assert!(!CardPurpose::Decision.needs_proof());
        assert!(!CardPurpose::Note.needs_proof());
    }
}
