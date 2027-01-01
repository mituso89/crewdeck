use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AgentKind, AgentStatusView, CareLevel, CodeHostView, ComputerId, FinishMode, Project,
    ProjectId, RequestId, SubmitText, WorkerLocation,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProjectSource {
    Folder {
        path: String,
    },
    Clone {
        address: String,
        folder: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlaceProject {
    pub source: ProjectSource,
    pub copy: Option<ProjectCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCopy {
    pub name: String,
    pub care: CareLevel,
    pub worker_location: WorkerLocation,
    pub reviewer_model: Option<String>,
    pub claude_builder_model: Option<String>,
    pub crew_agent: AgentKind,
    pub finish_mode: FinishMode,
    pub share_cards: bool,
    pub second_target: Option<CopiedSecondTarget>,
    pub tickets: Option<CopiedTickets>,
    pub checks: Vec<CopiedCheck>,
    pub remembered_commands: Vec<String>,
    pub directions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopiedSecondTarget {
    pub branch: String,
    pub first_draft: bool,
    pub first_label: Option<String>,
    pub first_assignee: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopiedCheck {
    pub command: String,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopiedTickets {
    pub organization: String,
    pub azure_project: String,
    pub send_comments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeavingProject {
    pub copy: ProjectCopy,
    pub open_tasks: u32,
    pub hooks: u32,
    pub schedules: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddProjectOn {
    pub computer_id: Option<ComputerId>,
    pub source: ProjectSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeComputer {
    pub project_id: ProjectId,
    pub from: Option<ComputerId>,
    pub to: Option<ComputerId>,
    pub source: ProjectSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChangedComputer {
    Changed { project: Project },
    OnBoth { project: Project, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageTo {
    pub computer_id: ComputerId,
    pub message: SubmitText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum MessageSent {
    Arrived,
    Waits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitingMessage {
    pub id: RequestId,
    pub computer_id: ComputerId,
    pub project_id: ProjectId,
    pub text: String,
    pub files: Vec<String>,
    pub problem: Option<String>,
    pub may_have_arrived: bool,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ComputerSystem {
    Linux,
    MacOs,
    Windows,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignIns {
    pub system: ComputerSystem,
    pub agents: Vec<AgentStatusView>,
    pub github: crate::AgentStatus,
    pub code_hosts: Vec<CodeHostView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerSignIns {
    pub sign_ins: Vec<SignInThere>,
    pub code_hosts: Vec<CodeHostView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInThere {
    pub name: String,
    pub status: crate::AgentStatus,
    pub detail: Option<String>,
    pub command: Option<String>,
    pub on_its_own_screen: bool,
}
