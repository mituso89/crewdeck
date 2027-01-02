use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentSessionId, CardId, MoveStart, MovedHere, Review, ReviewRequest, SessionState, TaskId,
    TaskState, TicketWriteKind, TicketWriteResult,
};

pub const PULL_REQUEST_CLOSED_REASON: &str = "the pull request was closed";
pub const PULL_REQUEST_MERGED_REASON: &str = "the pull request was merged";
pub const MERGE_REQUEST_CLOSED_REASON: &str = "the merge request was closed";
pub const MERGE_REQUEST_MERGED_REASON: &str = "the merge request was merged";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LocalMergeAction {
    Land,
    Discard,
}

impl LocalMergeAction {
    #[must_use]
    pub const fn option_id(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::Discard => "discard",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestEnd {
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestNeed {
    Merge,
    FailedCheck,
    Conflict,
    Review,
    Closed,
    Finish,
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SavedStart {
    pub from_task_id: TaskId,
    pub base: String,
    pub head: String,
    pub start: String,
}

impl SavedStart {
    #[must_use]
    pub fn has_unfinished_edits(&self) -> bool {
        self.start != self.head
    }
}

#[must_use]
pub fn saved_start(events: &[TaskEvent]) -> Option<&SavedStart> {
    events.iter().find_map(|event| match &event.kind {
        TaskEventKind::StartedAgain { saved } => Some(saved),
        TaskEventKind::MovedHere { moved } => Some(&moved.saved),
        _ => None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskEvent {
    pub seq: i64,
    pub task_id: Option<TaskId>,
    pub at_ms: i64,
    pub kind: TaskEventKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub combined_review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TaskEventKind {
    Created {
        title: String,
    },
    StateChanged {
        from: TaskState,
        to: TaskState,
        reason: Option<String>,
    },
    CardEmitted {
        card_id: CardId,
    },
    DecisionAnswered {
        card_id: CardId,
        option_id: String,
        label: String,
        note: Option<String>,
    },
    NoteAcknowledged {
        card_id: CardId,
    },
    DecisionExpired {
        card_id: CardId,
        reason: String,
    },
    CardShared {
        card_id: CardId,
    },
    CardLinkRemoved {
        card_id: CardId,
    },
    PullRequestOpened {
        url: String,
        head: String,
        number: u64,
        branch: String,
    },
    PullRequestMergeCardPosted {
        card_id: CardId,
        url: String,
        head: String,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        base_head: Option<String>,
        #[serde(default)]
        checks: Option<Vec<String>>,
        #[serde(default)]
        task_head: Option<String>,
        #[serde(default)]
        ended: Option<PullRequestEnd>,
        #[serde(default)]
        need: Option<PullRequestNeed>,
    },
    PullRequestMergeSent {
        card_id: CardId,
        url: String,
        head: String,
    },
    PullRequestMerged {
        url: String,
        head: String,
    },
    PullRequestMergeAccepted {
        card_id: CardId,
        url: String,
        head: String,
    },
    PullRequestMergeDropped {
        card_id: CardId,
        url: String,
        head: String,
    },
    PullRequestMergeRefused {
        card_id: CardId,
        url: String,
        expected_head: String,
        actual_head: Option<String>,
        reason: String,
    },
    OnSecondTarget {
        step: Box<TaskEventKind>,
    },
    UntestedWorkCardPosted {
        card_id: CardId,
        target: String,
        head: String,
    },
    LocalMergeCardPosted {
        card_id: CardId,
        branch: String,
        base: String,
        #[serde(default)]
        base_head: Option<String>,
        head: String,
    },
    LocalMerged {
        card_id: CardId,
        branch: String,
        base: String,
        head: String,
    },
    LocalMergeRefused {
        card_id: CardId,
        branch: String,
        base: String,
        expected_head: String,
        actual_head: Option<String>,
        reason: String,
        action: LocalMergeAction,
    },
    LocalDiscarded {
        card_id: CardId,
        branch: String,
        base: String,
        head: String,
        kept_ref: String,
        #[serde(default)]
        saved_head: Option<String>,
    },
    StartedAgain {
        saved: SavedStart,
    },
    MoveStarted {
        start: MoveStart,
    },
    MoveStopped {
        reason: String,
    },
    MovedAway {
        repo: String,
        kept_ref: String,
        #[serde(default)]
        computer: Option<String>,
    },
    MovedHere {
        moved: MovedHere,
    },
    SessionRecorded {
        session_id: AgentSessionId,
    },
    AgentSelfApprovalConfigured,
    StartTextAdded {
        hook: String,
    },
    StartTextMissing {
        hook: String,
        reason: String,
    },
    RememberedCommandAllowed {
        session_id: AgentSessionId,
        command: String,
    },
    SessionResumed {
        session_id: AgentSessionId,
    },
    AssistantSessionStartedFresh,
    SessionSettingsChanged {
        session_id: AgentSessionId,
        model: String,
        mode: Option<String>,
    },
    SessionStateChanged {
        session_id: AgentSessionId,
        from: SessionState,
        to: SessionState,
        reason: Option<String>,
    },
    StatusReported {
        session_id: AgentSessionId,
        state: TaskState,
        reason: String,
    },
    ReviewRequested {
        session_id: AgentSessionId,
        request: ReviewRequest,
    },
    Reviewed {
        session_id: AgentSessionId,
        review: Review,
    },
    ChecksStarted {
        base: String,
        base_head: String,
        head: String,
        commands: Vec<String>,
    },
    ChecksEnded {
        base: String,
        base_head: String,
        head: String,
        failed: Vec<String>,
    },
    ChecksStopped {
        base: String,
        base_head: String,
        head: String,
    },
    TicketLinked {
        ticket: u64,
    },
    TicketWriteEnded {
        write: TicketWriteKind,
        ticket: Option<u64>,
        result: TicketWriteResult,
        note: String,
    },
}

#[must_use]
pub fn unsettled_pull_request_merge(events: &[TaskEvent], url: &str, head: &str) -> Option<CardId> {
    let (index, card_id) =
        events
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, event)| match &event.kind {
                TaskEventKind::PullRequestMergeSent {
                    card_id,
                    url: sent_url,
                    head: sent_head,
                } if sent_url == url && sent_head == head => Some((index, *card_id)),
                _ => None,
            })?;
    let settled = events[index..].iter().any(|event| match &event.kind {
        TaskEventKind::PullRequestMergeRefused {
            card_id: refused, ..
        } => *refused == card_id,
        TaskEventKind::PullRequestMerged {
            url: merged_url,
            head: merged_head,
        } => merged_url == url && merged_head == head,
        _ => false,
    });
    (!settled).then_some(card_id)
}

#[cfg(test)]
mod tests {
    use super::TaskEventKind;

    #[test]
    fn pull_request_merge_cards_posted_before_target_pinning_still_deserialize() {
        let kind: TaskEventKind = serde_json::from_str(
            r#"{
                "type":"pullRequestMergeCardPosted",
                "cardId":"018f3f3c-7f42-7000-8000-000000000001",
                "url":"https://github.com/acme/demo/pull/1",
                "head":"0123456789abcdef"
            }"#,
        )
        .unwrap();

        assert!(matches!(
            kind,
            TaskEventKind::PullRequestMergeCardPosted {
                base: None,
                base_head: None,
                checks: None,
                task_head: None,
                ended: None,
                need: None,
                ..
            }
        ));
    }

    #[test]
    fn local_merge_cards_posted_before_base_pinning_still_deserialize() {
        let kind: TaskEventKind = serde_json::from_str(
            r#"{
                "type":"localMergeCardPosted",
                "cardId":"018f3f3c-7f42-7000-8000-000000000001",
                "branch":"crewdeck/task/test",
                "base":"main",
                "head":"0123456789abcdef"
            }"#,
        )
        .unwrap();

        assert!(matches!(
            kind,
            TaskEventKind::LocalMergeCardPosted {
                base_head: None,
                ..
            }
        ));
    }

    #[test]
    fn discards_recorded_before_the_saved_head_still_deserialize() {
        let kind: TaskEventKind = serde_json::from_str(
            r#"{
                "type":"localDiscarded",
                "cardId":"018f3f3c-7f42-7000-8000-000000000001",
                "branch":"crewdeck/task/test",
                "base":"main",
                "head":"0123456789abcdef",
                "keptRef":"refs/crewdeck/kept/test"
            }"#,
        )
        .unwrap();

        assert!(matches!(
            kind,
            TaskEventKind::LocalDiscarded {
                saved_head: None,
                ..
            }
        ));
    }
}
