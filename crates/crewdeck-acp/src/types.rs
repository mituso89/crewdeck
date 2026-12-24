use std::path::PathBuf;
use std::sync::Arc;

use crewdeck_types::AttachmentType;
use serde::{Deserialize, Serialize};

use crate::{PermissionHandler, SandboxPaths};

#[derive(Clone, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ShellReportSpec {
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Local,
    Cloud {
        repo: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitHubTokens {
    #[default]
    Inherited,
    Withheld,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PromptPart {
    Text(String),
    Picture {
        media_type: AttachmentType,
        content: Vec<u8>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Prompt(pub Vec<PromptPart>);

impl Prompt {
    #[must_use]
    pub fn has_picture(&self) -> bool {
        self.0
            .iter()
            .any(|part| matches!(part, PromptPart::Picture { .. }))
    }
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self(vec![PromptPart::Text(text)])
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

#[derive(Clone)]
pub struct StartRequest {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub permissions: Arc<dyn PermissionHandler>,
    pub mcp_servers: Vec<McpServerSpec>,
    pub shell_report: Option<ShellReportSpec>,
    pub built_in_tools: BuiltInTools,
    pub review_only: bool,
    pub placement: Placement,
    pub github_tokens: GitHubTokens,
    pub sandbox: SandboxPaths,
}

#[derive(Clone)]
pub struct CheckRequest {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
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
    pub resolved_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub agent: AgentInfo,
    pub models: Vec<ModelOption>,
    pub current_model: Option<String>,
    pub signed_in: SignInState,
    pub accepts_pictures: bool,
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
    AgentMessageChunk {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    AgentThoughtChunk {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    UserMessageChunk {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    ToolCall(ToolCallInfo),
    ToolCallUpdate(ToolCallUpdateInfo),
    Usage(UsageSnapshot),
    Model {
        model: String,
    },
}

pub(crate) fn message_chunks_continue(
    last_explicit_id: Option<&str>,
    message_id: Option<&str>,
    interrupted: bool,
) -> bool {
    match (last_explicit_id, message_id) {
        (Some(last), Some(id)) => last == id,
        _ => !interrupted,
    }
}

#[derive(Debug, Default)]
pub struct MessageText {
    text: String,
    last_explicit_id: Option<String>,
    interrupted: bool,
}

impl MessageText {
    pub fn push_event(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::AgentMessageChunk { text, message_id } => {
                self.push_chunk(text, message_id.as_deref());
            }
            SessionEvent::ToolCall(_) | SessionEvent::ToolCallUpdate(_) => {
                self.interrupted = !self.text.is_empty();
            }
            _ => {}
        }
    }

    pub fn push_chunk(&mut self, text: &str, message_id: Option<&str>) {
        let boundary = !message_chunks_continue(
            self.last_explicit_id.as_deref(),
            message_id,
            self.interrupted,
        );
        if boundary && !self.text.is_empty() && !self.text.ends_with("\n\n") {
            if self.text.ends_with('\n') {
                self.text.push('\n');
            } else {
                self.text.push_str("\n\n");
            }
        }
        self.text.push_str(text);
        if let Some(message_id) = message_id {
            self.last_explicit_id = Some(message_id.to_owned());
        } else if boundary {
            self.last_explicit_id = None;
        }
        self.interrupted = false;
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn take(&mut self) -> String {
        self.last_explicit_id = None;
        self.interrupted = false;
        std::mem::take(&mut self.text)
    }

    pub fn clear(&mut self) {
        let _ = self.take();
    }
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
    use super::{
        MessageText, SessionEvent, ToolCallInfo, ToolCallUpdateInfo, ToolKind, ToolStatus,
        UsageSnapshot,
    };

    fn tool_call() -> SessionEvent {
        SessionEvent::ToolCall(ToolCallInfo {
            tool_call_id: "call-1".to_owned(),
            title: "tool".to_owned(),
            name: None,
            kind: ToolKind::Execute,
            status: ToolStatus::Completed,
            raw_input: None,
            locations: Vec::new(),
        })
    }

    fn tool_call_update() -> SessionEvent {
        SessionEvent::ToolCallUpdate(ToolCallUpdateInfo {
            tool_call_id: "call-1".to_owned(),
            title: None,
            name: None,
            kind: None,
            status: None,
            raw_input: None,
        })
    }

    fn usage() -> SessionEvent {
        SessionEvent::Usage(UsageSnapshot {
            used: 1,
            size: 2,
            cost: None,
            total_acu_cost: None,
        })
    }

    #[test]
    fn session_events_use_camel_case_type_tags() {
        let chunk = serde_json::to_value(SessionEvent::AgentMessageChunk {
            text: "hello".to_owned(),
            message_id: None,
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

    #[test]
    fn message_text_joins_same_id_chunks_across_a_tool_call() {
        let mut text = MessageText::default();
        text.push_chunk("I will check ", Some("m1"));
        text.push_event(&tool_call());
        text.push_chunk("now", Some("m1"));
        assert_eq!(text.as_str(), "I will check now");
    }

    #[test]
    fn message_text_separates_chunks_when_the_id_changes() {
        let mut text = MessageText::default();
        text.push_chunk("Done.", Some("m1"));
        text.push_chunk("A crewmate is on deck now.", Some("m2"));
        assert_eq!(text.as_str(), "Done.\n\nA crewmate is on deck now.");
    }

    #[test]
    fn message_text_falls_back_to_tool_breaks_without_ids() {
        let mut text = MessageText::default();
        text.push_chunk("Done.", None);
        text.push_chunk("still one message", None);
        text.push_event(&tool_call_update());
        text.push_chunk("Next part.", None);
        assert_eq!(text.as_str(), "Done.still one message\n\nNext part.");
    }

    #[test]
    fn message_text_does_not_break_unidentified_chunks_for_usage() {
        let mut text = MessageText::default();
        text.push_chunk("I will check ", None);
        text.push_event(&usage());
        text.push_chunk("now", None);
        assert_eq!(text.as_str(), "I will check now");
    }

    #[test]
    fn message_text_keeps_the_last_explicit_id_across_unidentified_chunks() {
        let mut text = MessageText::default();
        text.push_chunk("Done.", Some("m1"));
        text.push_chunk(" still", None);
        text.push_chunk("Next.", Some("m2"));
        assert_eq!(text.as_str(), "Done. still\n\nNext.");
    }

    #[test]
    fn message_text_keeps_a_tool_break_when_the_next_chunk_gains_an_id() {
        let mut text = MessageText::default();
        text.push_chunk("Done.", None);
        text.push_event(&tool_call());
        text.push_event(&usage());
        text.push_chunk("Next.", Some("m2"));
        assert_eq!(text.as_str(), "Done.\n\nNext.");
    }

    #[test]
    fn message_text_resets_the_boundary_state_on_take() {
        let mut text = MessageText::default();
        text.push_chunk("Done.", Some("m1"));
        let _ = text.take();
        text.push_chunk("Fresh.", Some("m1"));
        assert_eq!(text.as_str(), "Fresh.");
    }
}
