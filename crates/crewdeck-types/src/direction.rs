use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DirectionId, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Direction {
    pub id: DirectionId,
    pub project_id: Option<ProjectId>,
    pub text: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddDirection {
    pub project_id: Option<ProjectId>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDirection {
    pub direction_id: DirectionId,
    pub project_id: Option<ProjectId>,
    pub text: String,
}
