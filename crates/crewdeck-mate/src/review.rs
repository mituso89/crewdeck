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
        let advertised = self
            .crew
            .models()
            .await
            .map_err(|error| {
                MateToolError::Refused(format!(
                    "the review could not run because the crew agent's models could not be discovered: {}",
                    error_chain(&error)
                ))
            })?
            .into_iter()
            .map(|model| model.id)
            .collect::<Vec<_>>();
        let (reviewer_model, same_model) = choose_reviewer_model(
            &builder_model,
            self.project.reviewer_model.as_deref(),
            &advertised,
        )
        .map_err(MateToolError::Refused)?;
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
) -> Result<(String, bool), String> {
    if let Some(configured) = configured.map(str::trim).filter(|model| !model.is_empty()) {
        if configured == builder {
            return Err(format!(
                "the review could not run because the pinned reviewer model {configured} is the builder model; choose a different reviewer model or automatic selection"
            ));
        }
        return Ok((configured.to_owned(), false));
    }
    match advertised.iter().find(|model| model.as_str() != builder) {
        Some(model) => Ok((model.clone(), false)),
        None => Ok((builder.to_owned(), true)),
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
                Some(" opus "),
                &advertised(&["swe-2-1-medium"])
            ),
            Ok(("opus".to_owned(), false))
        );
    }

    #[test]
    fn a_configured_reviewer_model_equal_to_the_builder_is_refused() {
        let error = choose_reviewer_model("swe-2-1-medium", Some("swe-2-1-medium"), &[])
            .expect_err("the builder model pin must be refused");
        assert!(error.contains("pinned reviewer model"), "{error}");
        assert!(error.contains("swe-2-1-medium"), "{error}");
        assert!(error.contains("builder model"), "{error}");
    }

    #[test]
    fn the_default_reviewer_is_the_first_advertised_model_different_from_the_builder() {
        assert_eq!(
            choose_reviewer_model(
                "swe-2-1-medium",
                None,
                &advertised(&["custom", "swe-2-1-medium", "opus"])
            ),
            Ok(("custom".to_owned(), false))
        );
        assert_eq!(
            choose_reviewer_model(
                "opus",
                None,
                &advertised(&["opus", "swe-1", "swe-2-1-medium"])
            ),
            Ok(("swe-1".to_owned(), false))
        );
    }

    #[test]
    fn the_builder_model_is_the_disclosed_fallback_when_no_advertised_model_differs() {
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &advertised(&["swe-2-1-medium"])),
            Ok(("swe-2-1-medium".to_owned(), true))
        );
        assert_eq!(
            choose_reviewer_model("swe-2-1-medium", None, &[]),
            Ok(("swe-2-1-medium".to_owned(), true))
        );
    }
}
