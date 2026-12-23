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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FileNote {
    NowExecutable,
    NoLongerExecutable,
    SymbolicLink,
    Submodule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeFile {
    pub index: u32,
    pub path: String,
    pub old_path: Option<String>,
    pub change: FileChange,
    pub note: Option<FileNote>,
    pub binary: bool,
    pub added: u64,
    pub removed: u64,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeFiles {
    pub total: u32,
    pub added: u64,
    pub removed: u64,
    pub secrets: u32,
    pub files: Vec<MergeFile>,
}
