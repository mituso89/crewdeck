use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ReviewFinding;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeReview {
    pub head: String,
    pub reviewed: bool,
    pub findings: Vec<ReviewFinding>,
}
