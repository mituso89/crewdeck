use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentKind, AgentStatus, CardId, CardPurpose, ComputerCopy, ComputerId, Conversation, Snapshot,
    TaskId,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    pub id: ComputerId,
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerView {
    pub id: ComputerId,
    pub name: String,
    pub address: String,
    pub connection: ComputerConnection,
    pub copy: ComputerCopy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComputerConnection {
    Connecting,
    Connected {
        about: AboutComputer,
        public_host: Option<String>,
    },
    NotConnected {
        problem: ComputerProblem,
        trying_again: bool,
        public_host: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AboutComputer {
    pub version: String,
    pub agents: Vec<ComputerAgent>,
    pub free_disk_bytes: Option<u64>,
    pub missing: Vec<ComputerTool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerAgent {
    pub agent: AgentKind,
    pub status: AgentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ComputerTool {
    Git,
    Gh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerProblem {
    pub message: String,
    pub command: Option<String>,
    pub update: Option<UpdateThere>,
    pub versions_differ: bool,
    pub still_runs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateThere {
    Button,
    Command { command: String, start_again: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateComputer {
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdatedComputer {
    Restarts { version: String },
    Fits,
    NotUpdated { problem: ComputerProblem },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastView {
    pub snapshot: Snapshot,
    pub conversation: Conversation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticedCard {
    pub mark: CardId,
    pub task_id: TaskId,
    pub purpose: CardPurpose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherComputer {
    pub id: ComputerId,
    pub name: String,
    pub reachable: bool,
    pub taken_over: bool,
    pub seen_at_ms: i64,
    pub snapshot: Snapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OtherConversation {
    pub computer_id: ComputerId,
    pub conversation: Conversation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddComputer {
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AddedComputer {
    Added {
        computers: Vec<ComputerView>,
    },
    NotAdded {
        problem: ComputerProblem,
        public_host: Option<String>,
    },
}
