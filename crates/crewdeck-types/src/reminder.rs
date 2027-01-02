use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ProjectId, ReminderId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: ReminderId,
    pub project_id: ProjectId,
    pub text: String,
    pub remind_at_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateReminder {
    pub project_id: ProjectId,
    pub text: String,
    pub remind_at_ms: i64,
}
