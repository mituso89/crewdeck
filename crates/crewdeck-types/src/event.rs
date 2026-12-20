use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentSessionId, CardId, Review, ReviewRequest, SessionState, TaskId, TaskState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LocalMergeAction {
    Land,
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskEvent {
    pub seq: i64,
    pub task_id: Option<TaskId>,
    pub at_ms: i64,
    pub kind: TaskEventKind,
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
    },
    SessionRecorded {
        session_id: AgentSessionId,
    },
    AgentSelfApprovalConfigured,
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
}

#[cfg(test)]
mod tests {
    use super::TaskEventKind;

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
}
