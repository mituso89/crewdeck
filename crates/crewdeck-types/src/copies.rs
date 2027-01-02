use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DeviceId, ProjectId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopiesView {
    pub holders: Vec<CopyHolder>,
    pub nothing_leaves: Option<String>,
    pub taken_over: Option<TakenOver>,
    pub earlier_work: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopyHolder {
    pub device_id: DeviceId,
    pub name: String,
    pub copied_at_ms: Option<i64>,
    pub heard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TakenOver {
    pub number: i64,
    pub by: String,
    pub heard_at_ms: i64,
    pub copied_at_ms: Option<i64>,
    pub stopped: bool,
    pub folder: Option<String>,
    pub missed: Vec<Missed>,
    pub more_missed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Missed {
    pub at_ms: i64,
    pub kind: MissedKind,
    pub task_key: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MissedKind {
    Commits,
    Card,
    Message,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComputerCopy {
    Off,
    NotYet {
        problem: Option<String>,
    },
    InSync {
        copied_at_ms: i64,
        left_out: Vec<String>,
    },
    From {
        copied_at_ms: i64,
        problem: Option<String>,
        left_out: Vec<String>,
    },
    TakenOver {
        copied_at_ms: Option<i64>,
        projects: Vec<TakenOverProject>,
        working: bool,
        told: bool,
        not_told_because: Option<String>,
        not_opened_because: Option<String>,
        there: Option<TakenOver>,
        held_messages: Vec<Missed>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TakenOverProject {
    pub id: ProjectId,
    pub name: String,
    pub was_at: String,
    pub origin: Option<String>,
    pub folder: Option<String>,
    pub open_tasks: u32,
    pub tried: Option<String>,
    pub problems: Vec<String>,
}
