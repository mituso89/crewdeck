use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentKind, AgentSession, ProjectId, SavedStart, UnknownVariant, builder_session};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub repo_path: String,
    pub care: CareLevel,
    pub worker_location: WorkerLocation,
    pub reviewer_model: Option<String>,
    pub claude_builder_model: Option<String>,
    pub crew_agent: AgentKind,
    pub finish_mode: FinishMode,
    pub share_cards: bool,
    pub created_at_ms: i64,
}

#[must_use]
pub fn project_key(name: &str) -> String {
    let words = name.split_whitespace().take(2).collect::<Vec<_>>();
    match words[..] {
        [] => "??".to_owned(),
        [word] => word.chars().take(2).collect::<String>().to_uppercase(),
        _ => words
            .iter()
            .filter_map(|word| word.chars().next())
            .collect::<String>()
            .to_uppercase(),
    }
}

impl Project {
    #[must_use]
    pub fn key(&self) -> String {
        project_key(&self.name)
    }

    #[must_use]
    pub fn task_key(&self, number: i64) -> String {
        format!("{}-{number}", self.key())
    }

    #[must_use]
    pub fn next_builder(
        &self,
        sessions: &[AgentSession],
        saved: Option<&SavedStart>,
    ) -> (AgentKind, WorkerLocation) {
        let agent = builder_session(sessions).map_or(self.crew_agent, |builder| builder.agent);
        let location = if agent == AgentKind::Devin && saved.is_none() {
            self.worker_location
        } else {
            WorkerLocation::Local
        };
        (agent, location)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum WorkerLocation {
    Local,
    Cloud,
}

impl WorkerLocation {
    pub const ALL: [Self; 2] = [Self::Local, Self::Cloud];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Cloud => "cloud",
        }
    }
}

impl fmt::Display for WorkerLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorkerLocation {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|location| location.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum FinishMode {
    Land,
    PullRequest,
}

impl FinishMode {
    pub const ALL: [Self; 2] = [Self::Land, Self::PullRequest];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::PullRequest => "pullRequest",
        }
    }
}

impl fmt::Display for FinishMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FinishMode {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CareLevel {
    Quick,
    Default,
}

impl CareLevel {
    pub const ALL: [Self; 2] = [Self::Quick, Self::Default];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Default => "default",
        }
    }
}

impl fmt::Display for CareLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CareLevel {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|care| care.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{CareLevel, FinishMode, Project, WorkerLocation};
    use crate::{AgentKind, ProjectId, SavedStart, TaskId};

    fn project(name: &str) -> Project {
        Project {
            id: ProjectId::new(),
            name: name.to_owned(),
            repo_path: "/repo".to_owned(),
            care: CareLevel::Default,
            reviewer_model: None,
            claude_builder_model: None,
            crew_agent: AgentKind::Devin,
            worker_location: WorkerLocation::Local,
            finish_mode: FinishMode::Land,
            share_cards: false,
            created_at_ms: 0,
        }
    }

    #[test]
    fn the_task_key_joins_the_project_key_and_the_number() {
        for (name, key) in [
            ("crewdeck", "CR-5"),
            ("x", "X-5"),
            ("My Project", "MP-5"),
            ("the big build", "TB-5"),
            ("  spaced   out  ", "SO-5"),
            ("élan", "ÉL-5"),
            ("  ", "??-5"),
        ] {
            assert_eq!(project(name).task_key(5), key, "{name}");
        }
    }

    #[test]
    fn work_that_starts_from_saved_commits_stays_on_this_computer() {
        let project = Project {
            worker_location: WorkerLocation::Cloud,
            ..project("crewdeck")
        };
        let saved = SavedStart {
            from_task_id: TaskId::new(),
            base: "main".to_owned(),
            head: "a".to_owned(),
            start: "a".to_owned(),
        };

        assert_eq!(project.next_builder(&[], None).1, WorkerLocation::Cloud);
        assert_eq!(
            project.next_builder(&[], Some(&saved)).1,
            WorkerLocation::Local
        );
    }

    #[test]
    fn string_form_matches_serde() {
        for care in CareLevel::ALL {
            assert_eq!(serde_json::to_string(&care).unwrap(), format!("\"{care}\""));
            assert_eq!(care.as_str().parse::<CareLevel>(), Ok(care));
        }
        assert!("careful".parse::<CareLevel>().is_err());
    }

    #[test]
    fn finish_mode_string_form_matches_serde() {
        for mode in FinishMode::ALL {
            assert_eq!(serde_json::to_string(&mode).unwrap(), format!("\"{mode}\""));
            assert_eq!(mode.as_str().parse::<FinishMode>(), Ok(mode));
        }
        assert!("force".parse::<FinishMode>().is_err());
    }

    #[test]
    fn worker_location_string_form_matches_serde() {
        for location in WorkerLocation::ALL {
            assert_eq!(
                serde_json::to_string(&location).unwrap(),
                format!("\"{location}\"")
            );
            assert_eq!(location.as_str().parse::<WorkerLocation>(), Ok(location));
        }
        assert!("orbit".parse::<WorkerLocation>().is_err());
    }
}
