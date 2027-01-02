use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ProjectId, UnknownVariant};

pub const SEND_TO_TICKET_OPTION: &str = "send";
pub const KEEP_FROM_TICKET_OPTION: &str = "do-not-send";
pub const ITERATION_OPTION_PREFIX: &str = "iteration-";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TicketSettings {
    pub project_id: ProjectId,
    pub organization: String,
    pub azure_project: String,
    pub send_comments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetTicketSettings {
    pub project_id: ProjectId,
    pub address: String,
    pub send_comments: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetTicketWatch {
    pub project_id: ProjectId,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TicketWriteKind {
    Comment,
    State,
    Create,
}

impl TicketWriteKind {
    pub const ALL: [Self; 3] = [Self::Comment, Self::State, Self::Create];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::State => "state",
            Self::Create => "create",
        }
    }
}

impl fmt::Display for TicketWriteKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TicketWriteKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TicketWriteResult {
    Sent,
    Refused,
    Failed,
}

impl TicketWriteResult {
    pub const ALL: [Self; 3] = [Self::Sent, Self::Refused, Self::Failed];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for TicketWriteResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TicketWriteResult {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|result| result.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}
