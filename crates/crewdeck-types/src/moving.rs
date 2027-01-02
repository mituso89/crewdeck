use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{MoveTarget, ProjectId, SavedStart, Task, TaskEvent, TaskEventKind, TaskId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveStart {
    pub base: String,
    pub head: String,
    pub start: String,
    pub commit: String,
    #[serde(default)]
    pub to: Option<MoveTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedAnswer {
    pub question: String,
    pub answer: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedHere {
    pub saved: SavedStart,
    pub key: String,
    pub report: Option<String>,
    pub answers: Vec<MovedAnswer>,
    #[serde(default)]
    pub carried_as: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RepoVisibility {
    Public,
    Private,
    Internal,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedFile {
    pub name: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileLeftOut {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThroughGithub {
    pub repo: String,
    pub visibility: RepoVisibility,
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovePreview {
    pub version: String,
    pub github: Option<ThroughGithub>,
    pub base: String,
    pub title: String,
    pub brief: String,
    pub report: Option<String>,
    pub answers: Vec<MovedAnswer>,
    pub commits: Vec<String>,
    pub files: Vec<String>,
    pub earlier_files: Vec<String>,
    pub unfinished: bool,
    pub attachments: Vec<MovedFile>,
    pub left_out: Vec<FileLeftOut>,
    pub ignored_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MoveView {
    Ready { preview: Box<MovePreview> },
    Sent { repo: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MoveResult {
    Moved { task: Box<Task> },
    Changed { preview: Box<MovePreview> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoveTask {
    pub task_id: TaskId,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedTask {
    pub id: TaskId,
    pub project_id: ProjectId,
    pub repo: String,
    pub base: String,
    pub sent_at_ms: i64,
    pub key: String,
    pub title: String,
    pub brief: String,
    pub report: Option<String>,
    pub answers: Vec<MovedAnswer>,
    pub unfinished: bool,
    pub attachments: Vec<MovedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedTasksProblem {
    pub project_id: ProjectId,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedTasks {
    pub tasks: Vec<MovedTask>,
    pub problems: Vec<MovedTasksProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenMovedTask {
    pub project_id: ProjectId,
    pub id: TaskId,
}

#[must_use]
pub fn moved_here(events: &[TaskEvent]) -> Option<&MovedHere> {
    events.iter().find_map(|event| match &event.kind {
        TaskEventKind::MovedHere { moved } => Some(moved),
        _ => None,
    })
}

#[must_use]
pub fn unsettled_move(events: &[TaskEvent]) -> Option<&MoveStart> {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            TaskEventKind::MoveStarted { start } => Some(Some(start)),
            TaskEventKind::MoveStopped { .. } | TaskEventKind::MovedAway { .. } => Some(None),
            _ => None,
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::{MoveStart, unsettled_move};
    use crate::{TaskEvent, TaskEventKind};

    fn events(kinds: Vec<TaskEventKind>) -> Vec<TaskEvent> {
        kinds
            .into_iter()
            .zip(1..)
            .map(|(kind, seq)| TaskEvent {
                combined_review: false,
                seq,
                task_id: None,
                at_ms: 0,
                kind,
            })
            .collect()
    }

    fn started(commit: &str) -> TaskEventKind {
        TaskEventKind::MoveStarted {
            start: MoveStart {
                base: "main".to_owned(),
                head: "a".to_owned(),
                start: "b".to_owned(),
                commit: commit.to_owned(),
                to: None,
            },
        }
    }

    #[test]
    fn a_move_is_unsettled_until_it_stops_or_ends() {
        let stopped = TaskEventKind::MoveStopped {
            reason: "offline".to_owned(),
        };
        let commit =
            |kinds| unsettled_move(&events(kinds)).map(|start: &MoveStart| start.commit.clone());

        assert_eq!(commit(vec![]), None);
        assert_eq!(commit(vec![started("c")]).as_deref(), Some("c"));
        assert_eq!(commit(vec![started("c"), stopped.clone()]), None);
        assert_eq!(
            commit(vec![started("c"), stopped, started("d")]).as_deref(),
            Some("d")
        );
        assert_eq!(
            commit(vec![
                started("c"),
                TaskEventKind::MovedAway {
                    repo: "acme/demo".to_owned(),
                    kept_ref: "refs/crewdeck/kept/x".to_owned(),
                    computer: None,
                },
            ]),
            None
        );
    }
}
