use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentKind, CardId, CareLevel, FinishMode, Project, ProjectCheck, ProjectId, RememberedCommand,
    SecondTarget, SharedCard, TicketSettings, WorkerLocation,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum KeyState {
    Saved,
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
    pub anthropic_key: Option<KeyState>,
    pub projects: Vec<Project>,
    pub remembered_commands: Vec<RememberedCommand>,
    pub project_checks: Vec<ProjectCheck>,
    pub second_targets: Vec<SecondTarget>,
    pub ticket_settings: Vec<TicketSettings>,
    pub shared_cards: Vec<SharedCard>,
    pub creating_link: Option<CardId>,
    pub crew_models: Vec<AgentModel>,
    pub assistant_agent: Option<AgentKind>,
    pub reviewer_agent: Option<AgentKind>,
    pub notify_cards: bool,
    pub stay_awake: bool,
    pub let_computers_in: bool,
    pub notification_problem: Option<NotificationProblem>,
    pub inside_wsl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum NotificationProblem {
    NoService,
    InteropOff,
    WindowsDriveMissing,
    NoWindowsDesktop,
    TurnedOffInWindows,
    WindowsFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AppSwitch {
    NotifyCards,
    StayAwake,
    LetComputersIn,
    HideTitlesOnPhones,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetAssistantAgent {
    pub agent: AgentKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetReviewerAgent {
    pub agent: Option<AgentKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetAppSwitch {
    pub switch: AppSwitch,
    pub on: bool,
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
    pub resolved_model: Option<String>,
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
pub struct SetProjectAgent {
    pub project_id: ProjectId,
    pub agent: AgentKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetWorkerLocation {
    pub project_id: ProjectId,
    pub worker_location: WorkerLocation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetFinishMode {
    pub project_id: ProjectId,
    pub finish_mode: FinishMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetCrewLimits {
    pub crewmates: u32,
    pub memory_floor_mb: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetMergeByItself {
    pub project_id: ProjectId,
    pub on: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectBuilderModel {
    pub project_id: ProjectId,
    pub model: Option<String>,
}
