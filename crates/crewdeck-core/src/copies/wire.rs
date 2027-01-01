use crewdeck_types::{DeviceId, ProjectId, TakenOver, TaskId};
use serde::{Deserialize, Serialize};

use super::pages::PageRun;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CopyAsk {
    Hello {
        name: String,
        keeps: bool,
    },
    Start {
        name: String,
        have: Option<String>,
    },
    Compare {
        copy: String,
        pages: String,
    },
    Pages {
        copy: String,
        runs: Vec<PageRun>,
    },
    Commits {
        task_id: TaskId,
        from: u64,
    },
    Kept {
        copy: String,
    },
    TookOver {
        of: DeviceId,
        name: String,
        number: i64,
        copied_at_ms: Option<i64>,
        works: Vec<WorkThere>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkThere {
    pub task_id: TaskId,
    pub mark: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CopyAnswer {
    Noted,
    SendPages { copy: String },
    Plan { plan: CopyPlan },
    Pages { data: String },
    Commits { part: CommitsPart },
    Stopped { there: Option<TakenOver> },
    OtherComputer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyPlan {
    pub device_id: DeviceId,
    pub copy: String,
    pub made_at_ms: i64,
    pub take_over_number: i64,
    pub page_size: u32,
    pub page_count: u32,
    pub changed: Vec<PageRun>,
    pub projects: Vec<CopiedProject>,
    pub works: Vec<CopiedWork>,
    pub unread: Vec<ProjectId>,
    pub left_out: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedProject {
    pub id: ProjectId,
    pub path: String,
    pub origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedWork {
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub key: String,
    pub mark: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommitsPart {
    NotRead {
        why: String,
    },
    Secret {
        file: String,
    },
    None {
        base: String,
        head: String,
    },
    Bundle {
        base: String,
        head: String,
        size: u64,
        data: String,
    },
}
