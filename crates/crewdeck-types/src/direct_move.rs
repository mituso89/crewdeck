use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ComputerId, DeviceId, MovePreview, MoveStart, ProjectId, Task, TaskId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveTarget {
    pub window: DeviceId,
    pub computer_id: Option<ComputerId>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovePlace {
    pub project_id: ProjectId,
    pub name: String,
    pub path: String,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DirectMoveStep {
    Look {
        task_id: TaskId,
    },
    Pack {
        task_id: TaskId,
        version: String,
        to: MoveTarget,
    },
    ReadPart {
        task_id: TaskId,
        from: u64,
    },
    Close {
        task_id: TaskId,
        commit: String,
        key: String,
    },
    Keep {
        task_id: TaskId,
        reason: String,
    },
    Places {
        base: String,
        fork: String,
    },
    WritePart {
        id: TaskId,
        from: u64,
        data: String,
    },
    Open {
        id: TaskId,
        commit: String,
        project_id: ProjectId,
    },
    Settle {
        id: TaskId,
        commit: String,
    },
    WaitForCopy {
        id: TaskId,
        commit: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DirectMoveAnswer {
    Ready {
        preview: Box<MovePreview>,
        fork: String,
    },
    OnItsWay {
        start: MoveStart,
    },
    Changed {
        preview: Box<MovePreview>,
        fork: String,
    },
    Packed {
        commit: String,
        size: u64,
    },
    Part {
        data: String,
    },
    Noted,
    Closed {
        task: Box<Task>,
    },
    Places {
        places: Vec<MovePlace>,
    },
    Opened {
        task: Box<Task>,
        key: String,
    },
    NotOpened,
    CopyIsBehind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveWaitsForCopy {
    pub task_id: Option<TaskId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveRoute {
    pub task_id: TaskId,
    pub from: Option<ComputerId>,
    pub to: Option<ComputerId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveToComputer {
    pub route: MoveRoute,
    pub version: Option<String>,
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComputerMoveView {
    Ready {
        preview: Box<MovePreview>,
        places: Vec<MovePlace>,
    },
    Opened {
        computer: String,
        key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComputerMoveResult {
    Moved {
        computer: String,
        key: String,
    },
    Changed {
        preview: Box<MovePreview>,
        places: Vec<MovePlace>,
    },
}
