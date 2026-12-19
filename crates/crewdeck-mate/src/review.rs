use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CrewSupervisor, ReviewSpawn};
use crewdeck_git::Git;
use crewdeck_mcp::MateToolError;
use crewdeck_types::{
    AgentSession, CareLevel, Project, ReviewRequest, SessionRole, SessionState, Task,
    latest_review, latest_review_request,
};
use serde_json::{Value, json};

use crate::backend::{error_chain, map_crew_error};
use crate::prompt::reviewer_brief;

pub(crate) struct ReviewGate<'a, C: AgentRuntime> {
    crew: &'a CrewSupervisor<C>,
    project: &'a Project,
    sessions: &'a [AgentSession],
    events: &'a [crewdeck_types::TaskEvent],
    crew_model: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GateOutcome {
    Pass,
    Waiting(Value),
}

impl<'a, C> ReviewGate<'a, C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) fn new(
        crew: &'a CrewSupervisor<C>,
        project: &'a Project,
        sessions: &'a [AgentSession],
        events: &'a [crewdeck_types::TaskEvent],
        crew_model: &'a str,
    ) -> Self {
        Self {
            crew,
            project,
            sessions,
            events,
            crew_model,
        }
    }

    pub(crate) async fn before_done(&self, task: &Task) -> Result<GateOutcome, MateToolError> {
        if self.project.care == CareLevel::Quick {
            return Ok(GateOutcome::Pass);
        }
        let git = Git::new(
            self.project.repo_path.clone(),
            self.crew.worktrees_dir().to_path_buf(),
        );
        let worktree = match git.open_worktree(task.id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(GateOutcome::Pass),
            Err(error) => return Err(MateToolError::Refused(error_chain(&error))),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| MateToolError::Refused(error_chain(&error)))?;
        if !inspection.dirty_files.is_empty() {
            let files = inspection
                .dirty_files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(MateToolError::Refused(format!(
                "the task worktree has uncommitted changes: {files}; ask the crewmate to commit or remove them before settling"
            )));
        }
        if inspection.ahead_of_base == 0 {
            return Ok(GateOutcome::Pass);
        }
        let head = inspection.head;
        if let Some((_, review)) = latest_review(self.events)
            && review.head == head
        {
            return Ok(GateOutcome::Pass);
        }
        if let Some((session_id, request)) = latest_review_request(self.events)
            && request.head == head
            && let Some(session) = self
                .sessions
                .iter()
                .find(|session| session.id == session_id)
            && session.state == SessionState::Active
        {
            return Ok(GateOutcome::Waiting(json!({
                "task": task,
                "waitingFor": "review",
                "review": request,
                "reviewer": session,
            })));
        }
        for session in self.sessions.iter().filter(|session| {
            session.role == SessionRole::Reviewer
                && matches!(session.state, SessionState::Active | SessionState::Dead)
        }) {
            if let Err(error) = self.crew.close(session.id).await {
                tracing::warn!(%error, session_id = %session.id, "stale reviewer close failed");
            }
        }
        let builder_model = self
            .sessions
            .iter()
            .rev()
            .find(|session| {
                session.role == SessionRole::Builder
                    && matches!(session.state, SessionState::Active | SessionState::Dead)
            })
            .or_else(|| {
                self.sessions
                    .iter()
                    .rev()
                    .find(|session| session.role == SessionRole::Builder)
            })
            .map(|session| session.model.clone())
            .unwrap_or_else(|| self.crew_model.to_owned());
        let advertised = match self.crew.models().await {
            Ok(models) => models.into_iter().map(|model| model.id).collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(%error, "review model check failed");
                Vec::new()
            }
        };
        let (reviewer_model, same_model) = choose_reviewer_model(
            &builder_model,
            self.project.reviewer_model.as_deref(),
            &advertised,
        );
        let request = ReviewRequest {
            head,
            base: inspection.base_head,
            builder_model,
            reviewer_model,
            same_model,
        };
        let session = self
            .crew
            .spawn_reviewer(ReviewSpawn {
                task_id: task.id,
                prompt: reviewer_brief(task, &request),
                request: request.clone(),
            })
            .await
            .map_err(map_crew_error)?;
        Ok(GateOutcome::Waiting(json!({
            "task": task,
            "waitingFor": "review",
            "review": request,
            "reviewer": session,
            "started": true,
        })))
    }
}

pub(crate) fn choose_reviewer_model(
    builder: &str,
    configured: Option<&str>,
    advertised: &[String],
) -> (String, bool) {
    if let Some(configured) = configured.map(str::trim).filter(|model| !model.is_empty()) {
        return (configured.to_owned(), configured == builder);
    }
    let builder_lower = builder.to_lowercase();
    let swe_builder = builder_lower.starts_with("swe");
    if advertised.is_empty() {
        return if swe_builder {
            ("opus".to_owned(), false)
        } else {
            ("swe".to_owned(), false)
        };
    }
    let pick = if swe_builder {
        ["opus", "sonnet", "gpt", "codex", "gemini"]
            .into_iter()
            .find_map(|family| {
                advertised.iter().find(|model| {
                    model.to_lowercase().contains(family) && model.as_str() != builder
                })
            })
            .or_else(|| {
                advertised.iter().find(|model| {
                    !model.to_lowercase().starts_with("swe") && model.as_str() != builder
                })
            })
            .or_else(|| advertised.iter().find(|model| model.as_str() != builder))
    } else {
        advertised
            .iter()
            .find(|model| {
                let lower = model.to_lowercase();
                lower.contains("swe-2-1") || lower.contains("swe-2.1")
            })
            .or_else(|| {
                advertised
                    .iter()
                    .find(|model| model.to_lowercase().starts_with("swe"))
            })
            .or_else(|| advertised.iter().find(|model| model.as_str() != builder))
    };
    match pick {
        Some(model) => (model.clone(), model == builder),
        None => (builder.to_owned(), true),
    }
}

#[cfg(test)]
mod tests {
    use super::choose_reviewer_model;

    fn advertised(models: &[&str]) -> Vec<String> {
        models.iter().map(|model| (*model).to_owned()).collect()
    }

    #[test]
    fn a_configured_reviewer_model_wins() {
        assert_eq!(
            choose_reviewer_model(
                "swe-2-1-medium",
                Some("opus"),
                &advertised(&["swe-2-1-medium"])
            ),
            ("opus".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", Some("swe-2-1-medium"), &[]),
            ("swe-2-1-medium".to_owned(), true)
        );
    }

    #[test]
    fn an_empty_advertised_list_uses_the_documented_cross_family_default() {
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &[]),
            ("opus".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("opus", None, &[]),
            ("swe".to_owned(), false)
        );
    }

    #[test]
    fn a_swe_builder_prefers_opus_then_the_other_families_in_order() {
        let models = advertised(&["codex-1", "sonnet-4", "opus-4"]);
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &models),
            ("opus-4".to_owned(), false)
        );
        let models = advertised(&["codex-1", "sonnet-4"]);
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &models),
            ("sonnet-4".to_owned(), false)
        );
        let models = advertised(&["gemini-3", "gpt-5", "codex-1"]);
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &models),
            ("gpt-5".to_owned(), false)
        );
    }

    #[test]
    fn a_swe_builder_falls_back_to_any_non_swe_then_any_different_model() {
        assert_eq!(
            choose_reviewer_model(
                "swe-2-1-medium",
                None,
                &advertised(&["swe-2-1-medium", "custom"])
            ),
            ("custom".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model(
                "swe-2-1-medium",
                None,
                &advertised(&["swe-2-1-medium", "swe-2-1-large"])
            ),
            ("swe-2-1-large".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &advertised(&["swe-2-1-medium"])),
            ("swe-2-1-medium".to_owned(), true)
        );
    }

    #[test]
    fn a_non_swe_builder_prefers_swe_2_1_then_any_swe_then_any_different_model() {
        assert_eq!(
            choose_reviewer_model(
                "opus",
                None,
                &advertised(&["swe-1", "swe-2-1-medium", "other"])
            ),
            ("swe-2-1-medium".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("opus", None, &advertised(&["swe-1", "other"])),
            ("swe-1".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("opus", None, &advertised(&["other"])),
            ("other".to_owned(), false)
        );
        assert_eq!(
            choose_reviewer_model("opus", None, &advertised(&["opus"])),
            ("opus".to_owned(), true)
        );
    }
}
