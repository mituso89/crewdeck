use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentSessionId, TaskId, UnknownVariant, WorkerLocation};

pub const UNKNOWN_MODEL: &str = "unknown";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentSession {
    pub id: AgentSessionId,
    pub task_id: TaskId,
    pub agent: AgentKind,
    pub model: String,
    #[serde(default)]
    pub used_model: Option<String>,
    pub mode: Option<String>,
    pub acp_session_id: String,
    pub worktree_path: Option<String>,
    pub state: SessionState,
    pub role: SessionRole,
    pub worker_location: WorkerLocation,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionState {
    Active,
    Dead,
    Closed,
}

impl SessionState {
    pub const ALL: [Self; 3] = [Self::Active, Self::Dead, Self::Closed];

    #[must_use]
    pub fn can_transition_to(self, next: Self) -> bool {
        use SessionState::{Active, Closed, Dead};
        matches!(
            (self, next),
            (Active, Dead | Closed) | (Dead, Active | Closed)
        )
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Dead => "dead",
            Self::Closed => "closed",
        }
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SessionState {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SessionRole {
    Builder,
    Reviewer,
}

impl SessionRole {
    pub const ALL: [Self; 2] = [Self::Builder, Self::Reviewer];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builder => "builder",
            Self::Reviewer => "reviewer",
        }
    }
}

impl fmt::Display for SessionRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SessionRole {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentKind {
    Devin,
    Claude,
    Codex,
}

impl AgentKind {
    pub const ALL: [Self; 3] = [Self::Devin, Self::Claude, Self::Codex];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Devin => "devin",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Devin => "Devin",
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentKind {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::AgentKind;

    #[test]
    fn string_form_matches_serde() {
        for kind in AgentKind::ALL {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{kind}\""));
            assert_eq!(kind.as_str().parse::<AgentKind>(), Ok(kind));
        }
    }
}

#[cfg(test)]
mod state_tests {
    use super::SessionState::{self, Active, Closed, Dead};

    const ALLOWED: [(SessionState, SessionState); 4] = [
        (Active, Dead),
        (Active, Closed),
        (Dead, Active),
        (Dead, Closed),
    ];

    #[test]
    fn transition_table_matches_allowed_list() {
        for from in SessionState::ALL {
            for to in SessionState::ALL {
                assert_eq!(
                    from.can_transition_to(to),
                    ALLOWED.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
    }

    #[test]
    fn string_form_matches_serde() {
        for state in SessionState::ALL {
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{state}\"")
            );
            assert_eq!(state.as_str().parse::<SessionState>(), Ok(state));
        }
        assert!("paused".parse::<SessionState>().is_err());
    }
}

#[cfg(test)]
mod role_tests {
    use super::SessionRole;

    #[test]
    fn string_form_matches_serde() {
        for role in SessionRole::ALL {
            assert_eq!(serde_json::to_string(&role).unwrap(), format!("\"{role}\""));
            assert_eq!(role.as_str().parse::<SessionRole>(), Ok(role));
        }
        assert!("critic".parse::<SessionRole>().is_err());
    }
}
