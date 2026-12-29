use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentSessionId, Attachment, CardId, InboxMessageId, ProjectId, Review, TaskId, TaskState,
    TimerId,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboxMessage {
    pub id: InboxMessageId,
    pub seq: i64,
    pub recipient: InboxRecipient,
    pub body: InboxMessageBody,
    pub created_at_ms: i64,
    pub acknowledged_at_ms: Option<i64>,
    pub delivery_attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InboxRecipient {
    Assistant,
    CrewSession { session_id: AgentSessionId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InboxMessageBody {
    UserMessage {
        project_id: ProjectId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    UserText {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    CrewReport {
        session_id: AgentSessionId,
        report: String,
    },
    TimerFired {
        timer_id: TimerId,
        payload: String,
    },
    CardPosted {
        session_id: AgentSessionId,
        card_id: CardId,
    },
    StatusReported {
        session_id: AgentSessionId,
        state: TaskState,
        reason: String,
    },
    ReviewReported {
        session_id: AgentSessionId,
        review: Review,
    },
    PermissionRequested {
        session_id: AgentSessionId,
        card_id: CardId,
    },
    SessionDied {
        session_id: AgentSessionId,
        reason: String,
    },
    DecisionAnswered {
        task_id: TaskId,
        card_id: CardId,
        option_id: String,
        label: String,
        note: Option<String>,
    },
    TaskStartedAgain {
        task_id: TaskId,
    },
    ChecksEnded {
        task_id: TaskId,
        head: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Timer {
    pub id: TimerId,
    pub seq: i64,
    pub recipient: InboxRecipient,
    pub wake_at_ms: i64,
    pub payload: String,
    pub created_at_ms: i64,
    pub fired_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FiredTimer {
    pub timer: Timer,
    pub message: InboxMessage,
}
