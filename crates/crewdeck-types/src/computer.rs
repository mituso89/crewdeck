use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentKind, AgentStatus, ComputerId};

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
