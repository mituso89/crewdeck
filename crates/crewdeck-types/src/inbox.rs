use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentSessionId, InboxMessageId, TimerId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InboxMessage {
    pub id: InboxMessageId,
    pub seq: i64,
    pub recipient: InboxRecipient,
    pub body: InboxMessageBody,
    pub created_at_ms: i64,
    pub acknowledged_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InboxRecipient {
    FirstMate,
    CrewSession { session_id: AgentSessionId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InboxMessageBody {
    UserText {
        text: String,
    },
    CrewReport {
        session_id: AgentSessionId,
        report: String,
    },
    TimerFired {
        timer_id: TimerId,
        payload: String,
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
