use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service_key::send_secret;
use crate::task::UnknownVariant;
use crate::{CodeHostId, KeyLink, SecretText};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CodeHostKind {
    GitLab,
    AzureDevOps,
}

impl CodeHostKind {
    pub const ALL: [Self; 2] = [Self::GitLab, Self::AzureDevOps];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitLab => "gitLab",
            Self::AzureDevOps => "azureDevOps",
        }
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::GitLab => "GitLab",
            Self::AzureDevOps => "Azure DevOps",
        }
    }
}

impl FromStr for CodeHostKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHost {
    pub id: CodeHostId,
    pub address: String,
    pub kind: CodeHostKind,
    pub key: KeyLink,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeHostView {
    pub id: CodeHostId,
    pub address: String,
    pub kind: CodeHostKind,
    pub token: CodeHostToken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CodeHostToken {
    Saved { updated_at_ms: i64 },
    OnlyInMemory { reason: String },
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveCodeHost {
    pub kind: CodeHostKind,
    pub address: String,
    #[serde(serialize_with = "send_secret")]
    pub token: SecretText,
}
