use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentKind, CareLevel, Project, ProjectId, UnknownVariant, WorkerLocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ClaudeSignIn {
    Subscription,
    ApiKey,
}

impl ClaudeSignIn {
    pub const ALL: [Self; 2] = [Self::Subscription, Self::ApiKey];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::ApiKey => "api_key",
        }
    }
}

impl fmt::Display for ClaudeSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ClaudeSignIn {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|value| value.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum KeyState {
    Saved,
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentModel {
    pub agent: AgentKind,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub claude_sign_in: ClaudeSignIn,
    pub anthropic_key: Option<KeyState>,
    pub agent_models: Vec<AgentModel>,
    pub projects: Vec<Project>,
    pub crew_model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    SignedIn,
    NeedsSignIn,
    NotInstalled,
    CheckFailed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusView {
    pub agent: AgentKind,
    pub status: AgentStatus,
    pub detail: Option<String>,
    pub models: Vec<AgentModelOption>,
    pub sign_in_command: Option<String>,
    pub program_path: Option<String>,
    pub install_command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddProject {
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveProject {
    pub project_id: ProjectId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkerLocation {
    pub project_id: ProjectId,
    pub worker_location: WorkerLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentModel {
    pub agent: AgentKind,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectCare {
    pub project_id: ProjectId,
    pub care: CareLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectReviewerModel {
    pub project_id: ProjectId,
    pub model: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::ClaudeSignIn;

    #[test]
    fn stored_setting_strings_differ_from_wire_names_where_needed() {
        assert_eq!(ClaudeSignIn::ApiKey.as_str(), "api_key");
        assert_eq!(
            serde_json::to_string(&ClaudeSignIn::ApiKey).unwrap(),
            "\"apiKey\""
        );
        assert_eq!("api_key".parse::<ClaudeSignIn>(), Ok(ClaudeSignIn::ApiKey));
    }
}
