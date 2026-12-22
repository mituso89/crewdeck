use std::collections::HashMap;
use std::path::Path;

use crewdeck_acp::{AgentRuntime, ModelOption};
use crewdeck_crew::{CrewSupervisor, Error as CrewError, ReviewSpawn, error_chain};
use crewdeck_git::{Git, ReviewDiffGuard, ReviewMaterial};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::Store;
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, CardShape, CareLevel, Project, ReviewRequest,
    SessionRole, SessionState, Task, builder_model_identity, builder_session,
    latest_review_request, reviewer_agent_for_builder, verified_review_at,
};
use serde_json::{Value, json};

use crate::backend::{error_chain, escape_html, map_crew_error, map_store_error};
use crate::keyed_task::task_json;
use crate::prompt::reviewer_brief;

pub(crate) struct ReviewGate<'a, C: AgentRuntime> {
    crew: &'a CrewSupervisor<C>,
    store: &'a Store,
    project: &'a Project,
    sessions: &'a [AgentSession],
    events: &'a [crewdeck_types::TaskEvent],
    model_identities: &'a HashMap<AgentSessionId, String>,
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
        store: &'a Store,
        project: &'a Project,
        sessions: &'a [AgentSession],
        events: &'a [crewdeck_types::TaskEvent],
        model_identities: &'a HashMap<AgentSessionId, String>,
    ) -> Self {
        Self {
            crew,
            store,
            project,
            sessions,
            events,
            model_identities,
        }
    }

    async fn advertised_models(
        &self,
        agent: AgentKind,
    ) -> Result<Vec<ModelOption>, AssistantToolError> {
        self.crew.models(agent).await.map_err(|error| {
            AssistantToolError::Refused(format!(
                "the review could not run because the reviewer agent's models could not be discovered: {}",
                error_chain(&error)
            ))
        })
    }

    pub(crate) async fn before_done(&self, task: &Task) -> Result<GateOutcome, AssistantToolError> {
        if self.project.care == CareLevel::Quick {
            return Ok(GateOutcome::Pass);
        }
        let git = Git::new(
            self.project.repo_path.clone(),
            self.crew.worktrees_dir().to_path_buf(),
        )
        .for_builder(builder_session(self.sessions).map(|session| session.agent));
        let worktree = match git.open_worktree(task.id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(GateOutcome::Pass),
            Err(error) => return Err(AssistantToolError::Refused(error_chain(&error))),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| AssistantToolError::Refused(error_chain(&error)))?;
        if !inspection.dirty_files.is_empty() {
            let files = inspection
                .dirty_files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(AssistantToolError::Refused(format!(
                "the task worktree has uncommitted changes: {files}; ask the crewmate to commit or remove them before settling"
            )));
        }
        if inspection.ahead_of_base == 0 {
            return Ok(GateOutcome::Pass);
        }
        let head = inspection.head;
        if verified_review_at(self.events, self.sessions, self.model_identities, &head).is_some() {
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
                "task": task_json(task, Some(self.project)),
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
        let Some(builder) = builder_session(self.sessions) else {
            return Err(AssistantToolError::Refused(
                "the review could not run because the builder model identity could not be verified"
                    .to_owned(),
            ));
        };
        let builder_agent = builder.agent;
        let reviewer_agent = reviewer_agent_for_builder(builder_agent);
        let builder_model = builder_model_identity(self.sessions, self.model_identities).cloned();
        let Some(builder_model) = builder_model else {
            return Err(AssistantToolError::Refused(
                "the review could not run because the builder model identity could not be verified"
                    .to_owned(),
            ));
        };
        let builder_model = builder_model.known();
        let configured = self
            .project
            .reviewer_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let pinned = configured.filter(|model| *model != builder_model);
        let mut automatic = pinned.is_none();
        let mut pin_fell_back = configured.is_some() && pinned.is_none();
        let mut advertised = if automatic {
            self.advertised_models(reviewer_agent).await?
        } else {
            Vec::new()
        };
        let mut candidates = reviewer_model_candidates(&builder_model, pinned, &advertised)
            .map_err(|error| with_settings_fix(error, &builder_model))?;
        let mut index = 0;
        while index < candidates.len() {
            let reviewer_model = candidates[index].clone();
            let request = ReviewRequest {
                head: head.clone(),
                base: inspection.base_head.clone(),
                builder_model: builder_model.map(str::to_owned),
                reviewer_model,
            };
            let reviewer_session_id = AgentSessionId::new();
            let (material, diff_guard) = owned_review_material(
                &git,
                &worktree.path,
                &inspection.base_head,
                &head,
                &reviewer_session_id.to_string(),
            )
            .await
            .map_err(|error| AssistantToolError::Refused(error_chain(&error)))?;
            let session = match self
                .crew
                .spawn_reviewer(ReviewSpawn {
                    session_id: reviewer_session_id,
                    task_id: task.id,
                    builder_agent,
                    prompt: reviewer_brief(task, &request, &material),
                    request: request.clone(),
                    diff_guard,
                })
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    if !matches!(&error, CrewError::ReviewerModelIsBuilder { .. }) {
                        return Err(map_crew_error(error));
                    }
                    if automatic {
                        index += 1;
                        continue;
                    }
                    automatic = true;
                    pin_fell_back = true;
                    advertised = self.advertised_models(reviewer_agent).await?;
                    candidates = reviewer_model_candidates(&builder_model, None, &advertised)
                        .map_err(|error| with_settings_fix(error, &builder_model))?
                        .into_iter()
                        .filter(|candidate| Some(candidate.as_str()) != configured)
                        .collect();
                    index = 0;
                    continue;
                }
            };
            let request = ReviewRequest {
                reviewer_model: session.model.clone(),
                ..request
            };
            let mut waiting = json!({
                "task": task_json(task, Some(self.project)),
                "waitingFor": "review",
                "review": request,
                "reviewer": session,
                "started": true,
            });
            if pin_fell_back && let Some(pinned) = configured {
                let note = format!(
                    "the pinned reviewer model {pinned} resolves to the builder model; automatic selection was used"
                );
                self.store
                    .writer()
                    .emit_card_without_resume(
                        task.id,
                        "Reviewer model changed",
                        format!("<p>{}</p>", escape_html(&note)),
                        CardShape::Note,
                    )
                    .await
                    .map_err(map_store_error)?;
                waiting["note"] = json!(note);
            }
            return Ok(GateOutcome::Waiting(waiting));
        }
        Err(with_settings_fix(NO_DIFFERENT_MODEL_ERROR, builder_model))
    }
}

async fn owned_review_material(
    git: &Git,
    dir: &Path,
    base: &str,
    head: &str,
    name: &str,
) -> Result<(ReviewMaterial, ReviewDiffGuard), crewdeck_git::Error> {
    let guard = git.review_diff_guard(name)?;
    let material = git.review_material(dir, base, head, name).await?;
    Ok((material, guard))
}

const NO_DIFFERENT_MODEL_ERROR: &str = "review could not run: no different model available";

fn with_settings_fix(
    error: impl std::fmt::Display,
    builder_model: Option<&str>,
) -> AssistantToolError {
    let other_than = builder_model
        .map(|model| format!(" other than the builder model {model}"))
        .unwrap_or_default();
    AssistantToolError::Refused(format!(
        "{error}; the task stays open; tell the user with post_card that in Settings > Projects, on this project's row, they can pick a Reviewer model{other_than}, or set Care to Quick if no other model is offered there, and then tell you to continue"
    ))
}

pub(crate) fn reviewer_model_candidates(
    builder: Option<&str>,
    configured: Option<&str>,
    advertised: &[ModelOption],
) -> Result<Vec<String>, String> {
    if let Some(configured) = configured.map(str::trim).filter(|model| !model.is_empty()) {
        return Ok(vec![configured.to_owned()]);
    }
    let candidates = advertised
        .iter()
        .filter(|model| {
            model_identity(model) != builder && model.id != "default" && !routing_entry(model)
        })
        .map(|model| model.id.clone())
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Err(NO_DIFFERENT_MODEL_ERROR.to_owned());
    }
    Ok(candidates)
}

fn model_identity(model: &ModelOption) -> &str {
    model.resolved_model.as_deref().unwrap_or(&model.id)
}

fn routing_entry(model: &ModelOption) -> bool {
    let description = model.description.as_deref().unwrap_or_default();
    format!("{} {} {}", model.id, model.name, description)
        .to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|part| matches!(part, "adaptive" | "auto" | "router"))
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::Path;
    use std::task::Context;

    use crewdeck_acp::ModelOption;

    use super::{owned_review_material, reviewer_model_candidates};

    fn model(id: &str, name: &str, description: Option<&str>) -> ModelOption {
        ModelOption {
            id: id.to_owned(),
            name: name.to_owned(),
            description: description.map(str::to_owned),
            resolved_model: None,
        }
    }

    fn advertised(models: &[&str]) -> Vec<ModelOption> {
        models.iter().map(|id| model(id, id, None)).collect()
    }

    #[test]
    fn a_configured_reviewer_model_wins() {
        assert_eq!(
            reviewer_model_candidates(
                Some("swe-2-1-medium"),
                Some(" opus "),
                &advertised(&["swe-2-1-medium"])
            ),
            Ok(vec!["opus".to_owned()])
        );
    }

    #[test]
    fn a_configured_reviewer_model_is_kept_for_the_review_time_identity_check() {
        assert_eq!(
            reviewer_model_candidates("swe-2-1-medium", Some("swe-2-1-medium"), &[]),
            Ok(vec!["swe-2-1-medium".to_owned()])
        );
    }

    #[test]
    fn automatic_reviewer_candidates_compare_reported_resolved_identities() {
        let mut aliased = model("primary", "Primary", None);
        aliased.resolved_model = Some("swe-2-1-medium".to_owned());
        let advertised = vec![
            aliased,
            model("opus", "Opus", None),
            model("swe-2-1-medium", "swe-2-1-medium", None),
        ];
        assert_eq!(
            reviewer_model_candidates("swe-2-1-medium", None, &advertised),
            Ok(vec!["opus".to_owned()])
        );
    }

    #[test]
    fn automatic_reviewer_candidates_exclude_the_builder_in_advertised_order() {
        assert_eq!(
            reviewer_model_candidates(
                Some("swe-2-1-medium"),
                None,
                &advertised(&["custom", "swe-2-1-medium", "opus"])
            ),
            Ok(vec!["custom".to_owned(), "opus".to_owned()])
        );
        assert_eq!(
            reviewer_model_candidates(
                Some("opus"),
                None,
                &advertised(&["opus", "swe-1", "swe-2-1-medium"])
            ),
            Ok(vec!["swe-1".to_owned(), "swe-2-1-medium".to_owned()])
        );
    }

    #[test]
    fn an_unknown_builder_model_excludes_no_reviewer() {
        assert_eq!(
            reviewer_model_candidates(None, None, &advertised(&["swe-2-1-medium", "opus"])),
            Ok(vec!["swe-2-1-medium".to_owned(), "opus".to_owned()])
        );
        assert_eq!(
            reviewer_model_candidates(None, Some("opus"), &[]),
            Ok(vec!["opus".to_owned()])
        );
    }

    #[test]
    fn adaptive_auto_and_router_entries_are_not_automatic_reviewers() {
        let advertised = vec![
            model("adaptive", "Adaptive", Some("Chooses a model")),
            model("auto-select", "Auto", None),
            model("traffic", "Traffic router", None),
            model("opus", "Opus", None),
        ];
        assert_eq!(
            reviewer_model_candidates(Some("swe-2-1-medium"), None, &advertised),
            Ok(vec!["opus".to_owned()])
        );
    }

    #[test]
    fn a_default_alias_is_never_an_automatic_reviewer() {
        let advertised = vec![
            model("default", "Default (recommended)", Some("Opus 5.5")),
            model("opus", "Opus 5.5", None),
            model("fable", "Fable", None),
            model("sonnet", "Sonnet", None),
            model("haiku", "Haiku", None),
            model("claude-opus-5", "Claude Opus 5", None),
        ];
        let candidates = reviewer_model_candidates("opus", None, &advertised)
            .expect("claude reviewer candidates");
        assert_eq!(candidates.first().map(String::as_str), Some("fable"));
        assert!(!candidates.iter().any(|candidate| candidate == "default"));
    }

    #[test]
    fn automatic_selection_is_refused_when_no_advertised_model_differs() {
        for advertised in [advertised(&["swe-2-1-medium"]), Vec::new()] {
            let error = reviewer_model_candidates(Some("swe-2-1-medium"), None, &advertised)
                .expect_err("automatic same-model selection must be refused");
            assert!(
                error.contains("review could not run: no different model available"),
                "{error}"
            );
        }
    }

    #[test]
    fn routing_entries_do_not_count_as_a_different_automatic_model() {
        let advertised = vec![
            model("adaptive", "Adaptive", None),
            model("swe-2-1-medium", "swe-2-1-medium", None),
        ];
        let error = reviewer_model_candidates(Some("swe-2-1-medium"), None, &advertised)
            .expect_err("routing entries must not satisfy independent review");
        assert!(
            error.contains("review could not run: no different model available"),
            "{error}"
        );
    }

    fn run_git(repo: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_output(repo: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git output utf8")
            .trim()
            .to_owned()
    }

    #[tokio::test]
    async fn cancelling_review_material_collection_removes_the_diff_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).expect("repo dir");
        run_git(&repo, &["init", "-q", "-b", "main"]);
        run_git(&repo, &["config", "user.name", "crewdeck test"]);
        run_git(&repo, &["config", "user.email", "crewdeck@example.test"]);
        std::fs::write(repo.join("change.txt"), "before\n").expect("write base");
        run_git(&repo, &["add", "change.txt"]);
        run_git(&repo, &["commit", "-q", "-m", "base"]);
        let base = git_output(&repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join("change.txt"), "after\n").expect("write change");
        run_git(&repo, &["add", "change.txt"]);
        run_git(&repo, &["commit", "-q", "-m", "change"]);
        let head = git_output(&repo, &["rev-parse", "HEAD"]);
        let git = crewdeck_git::Git::new(&repo, temp.path().join("worktrees"));
        let diff_path = git.review_diff_path("cancelled-review").expect("diff path");
        let mut collection = Box::pin(owned_review_material(
            &git,
            &repo,
            &base,
            &head,
            "cancelled-review",
        ));
        let waker = std::task::Waker::noop();
        let mut context = Context::from_waker(waker);

        assert!(collection.as_mut().poll(&mut context).is_pending());
        assert!(diff_path.is_file());
        drop(collection);

        assert!(!diff_path.exists());
    }
}
