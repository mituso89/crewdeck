use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{Credentials, PermissionHandler};

#[derive(Clone, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for McpServerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerSpec")
            .field("name", &self.name)
            .field("url", &self.url)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| (name, "<redacted>"))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub tool_call_id: String,
    pub title: String,
    pub name: Option<String>,
    pub kind: ToolKind,
    pub status: ToolStatus,
    pub raw_input: Option<serde_json::Value>,
    pub locations: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdateInfo {
    pub tool_call_id: String,
    pub title: Option<String>,
    pub name: Option<String>,
    pub kind: Option<ToolKind>,
    pub status: Option<ToolStatus>,
    pub raw_input: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuiltInTools {
    #[default]
    Enabled,
    Disabled,
}

#[derive(Clone)]
pub struct StartRequest {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub permissions: Arc<dyn PermissionHandler>,
    pub credentials: Credentials,
    pub mcp_servers: Vec<McpServerSpec>,
    pub built_in_tools: BuiltInTools,
    pub review_only: bool,
}

#[derive(Clone)]
pub struct CheckRequest {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub credentials: Credentials,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignInState {
    Confirmed,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub agent: AgentInfo,
    pub models: Vec<ModelOption>,
    pub current_model: Option<String>,
    pub signed_in: SignInState,
}

#[derive(Debug)]
pub struct Started<S> {
    pub session: S,
    pub events: tokio::sync::mpsc::UnboundedReceiver<SessionEvent>,
    pub agent: AgentInfo,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
    pub auth_methods: Vec<AuthMethodInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethodInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionEvent {
    AgentMessageChunk { text: String },
    AgentThoughtChunk { text: String },
    UserMessageChunk { text: String },
    ToolCall(ToolCallInfo),
    ToolCallUpdate(ToolCallUpdateInfo),
    Usage(UsageSnapshot),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSnapshot {
    pub used: u64,
    pub size: u64,
    pub cost: Option<CostSnapshot>,
    pub total_acu_cost: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostSnapshot {
    pub amount: f64,
    pub currency: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnOutcome {
    pub stop_reason: StopReason,
    pub usage: Option<TurnUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cached_read_tokens: Option<u64>,
    pub thought_tokens: Option<u64>,
    pub total_acu_cost: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::{SessionEvent, UsageSnapshot};

    #[test]
    fn session_events_use_camel_case_type_tags() {
        let chunk = serde_json::to_value(SessionEvent::AgentMessageChunk {
            text: "hello".to_owned(),
        })
        .unwrap();
        assert_eq!(chunk["type"], "agentMessageChunk");
        let usage = serde_json::to_value(SessionEvent::Usage(UsageSnapshot {
            used: 1,
            size: 2,
            cost: None,
            total_acu_cost: Some(0.5),
        }))
        .unwrap();
        assert_eq!(usage["type"], "usage");
        assert_eq!(usage["totalAcuCost"], 0.5);
        let round_trip: SessionEvent = serde_json::from_value(usage).unwrap();
        assert!(matches!(round_trip, SessionEvent::Usage(_)));
    }
}
