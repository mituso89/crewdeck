use std::path::Path;

use crewdeck_acp::{AgentRuntime, Error as AcpError, ModelOption};
use crewdeck_crew::{CrewSupervisor, Error as CrewError, ReviewSpawn, error_chain};
use crewdeck_git::{Git, ReviewDiffGuard, ReviewMaterial};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::Store;
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, CardShape, CareLevel, CheckStanding, CheckedFor,
    CommitIntoTarget, Project, RequiredChecks, ReviewRequest, SessionModels, SessionRole,
    SessionState, Task, TaskEventKind, builder_model_identity, builder_models, built_with_model,
    is_claude_family_name, latest_review_request, names_claude_model, reviewer_agent, same_model,
    verified_review_at,
};
use serde_json::{Value, json};

use crate::backend::{escape_html, map_crew_error, map_store_error};
use crate::keyed_task::task_json;
use crate::prompt::reviewer_brief;

pub(crate) struct ReviewGate<'a, C: AgentRuntime> {
    crew: &'a CrewSupervisor<C>,
    store: &'a Store,
    project: &'a Project,
    sessions: &'a [AgentSession],
    events: &'a [crewdeck_types::TaskEvent],
    model_identities: &'a SessionModels,
}

pub(crate) struct ReviewSubject<'a> {
    pub(crate) task: &'a Task,
    pub(crate) git: &'a Git,
    pub(crate) dir: &'a Path,
    pub(crate) change: &'a CommitIntoTarget,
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
        model_identities: &'a SessionModels,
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

    async fn reviewer_agent(&self) -> Result<AgentKind, AssistantToolError> {
        let reader = self.store.reader().map_err(map_store_error)?;
        let settings = tokio::task::spawn_blocking(move || reader.settings())
            .await
            .map_err(|error| AssistantToolError::Internal(error.to_string()))?
            .map_err(map_store_error)?;
        Ok(reviewer_agent(
            settings.reviewer_agent,
            settings.assistant_agent,
        ))
    }

    async fn passed_checks(
        &self,
        change: CommitIntoTarget,
    ) -> Result<RequiredChecks, AssistantToolError> {
        let reader = self.store.reader().map_err(map_store_error)?;
        let checks = tokio::task::spawn_blocking(move || {
            reader.required_checks(&change, CheckedFor::AnyTarget)
        })
        .await
        .map_err(|error| AssistantToolError::Internal(error.to_string()))?
        .map_err(map_store_error)?;
        Ok(if checks.standing() == CheckStanding::Passed {
            checks
        } else {
            RequiredChecks::default()
        })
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
        );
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
        let change = inspection.change(self.project.id);
        let passed_checks = self.passed_checks(change.clone()).await?;
        self.review_of(
            ReviewSubject {
                task,
                git: &git,
                dir: &worktree.path,
                change: &change,
            },
            |request, material| reviewer_brief(task, &passed_checks, request, material),
        )
        .await
    }

    pub(crate) async fn review_of(
        &self,
        subject: ReviewSubject<'_>,
        brief: impl Fn(&ReviewRequest, &ReviewMaterial) -> String,
    ) -> Result<GateOutcome, AssistantToolError> {
        let ReviewSubject {
            task,
            git,
            dir,
            change,
        } = subject;
        let (base, head) = (change.base_head.as_str(), change.head.as_str());
        if verified_review_at(self.events, self.sessions, self.model_identities, head).is_some() {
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
            session.task_id == task.id
                && session.role == SessionRole::Reviewer
                && matches!(session.state, SessionState::Active | SessionState::Dead)
        }) {
            if let Err(error) = self.crew.close(session.id).await {
                tracing::warn!(%error, session_id = %session.id, "stale reviewer close failed");
            }
        }
        let reviewer_agent = self.reviewer_agent().await?;
        let builder_model = builder_model_identity(self.sessions, self.model_identities);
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
        let is_builder =
            |model: &str| built_with_model(self.sessions, self.model_identities, model);
        let failed = self.failed_reviewers(reviewer_agent, head);
        let mut advertised = Vec::new();
        if configured.is_none() || reviewer_agent == AgentKind::Claude {
            advertised = self.advertised_models(reviewer_agent).await?;
        }
        let mut fallback = configured.and_then(|pin| {
            let resolved = advertised
                .iter()
                .find(|model| model.id == pin)
                .and_then(|model| model.resolved_model.as_deref());
            let pin_is_builder = match resolved {
                Some(model) => is_builder(model),
                None => !is_claude_family_name(pin) && is_builder(pin),
            };
            if pin_is_builder {
                return Some(PinFallback::IsBuilder);
            }
            failed
                .replaced
                .iter()
                .find(|(request, _)| request.asked_model.as_deref() == Some(pin))
                .map(|(_, used)| PinFallback::Replaced((*used).to_owned()))
        });
        if fallback.is_some() && reviewer_agent != AgentKind::Claude {
            advertised = self.advertised_models(reviewer_agent).await?;
        }
        if fallback.is_none()
            && reviewer_agent == AgentKind::Claude
            && configured.is_some_and(|pin| {
                !names_claude_model(pin)
                    && !advertised.iter().any(|model| {
                        model.id == pin || model.resolved_model.as_deref() == Some(pin)
                    })
            })
        {
            fallback = Some(PinFallback::NotOffered(reviewer_agent));
        }
        let pinned = configured.filter(|_| fallback.is_none());
        let mut automatic = pinned.is_none();
        let usable = |mut models: Vec<ModelOption>| {
            models.retain(|model| {
                !builder_models(self.sessions, self.model_identities)
                    .any(|builder| is_known_as(reviewer_agent, model, builder))
                    && !failed.includes(reviewer_agent, model)
            });
            automatic_order(reviewer_agent, models)
        };
        advertised = usable(advertised);
        let mut candidates =
            reviewer_model_candidates(reviewer_agent, builder_model, pinned, &advertised);
        let mut index = 0;
        let mut refused = failed.refused_models();
        let mut last_refusal = None;
        while index < candidates.len() {
            let reviewer_model = candidates[index].clone();
            let request = ReviewRequest {
                head: head.to_owned(),
                base: base.to_owned(),
                builder_model: builder_model.map(str::to_owned),
                asked_model: Some(reviewer_model.clone()),
                reviewer_model,
            };
            let reviewer_session_id = AgentSessionId::new();
            let (material, diff_guard) =
                owned_review_material(git, dir, base, head, &reviewer_session_id.to_string())
                    .await
                    .map_err(|error| AssistantToolError::Refused(error_chain(&error)))?;
            let session = match self
                .crew
                .spawn_reviewer(ReviewSpawn {
                    session_id: reviewer_session_id,
                    task_id: task.id,
                    reviewer_agent,
                    prompt: brief(&request, &material),
                    request: request.clone(),
                    diff_guard,
                })
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    if automatic && was_refused(&error) {
                        refused.push(request.reviewer_model.clone());
                        last_refusal = Some(error_chain(&error));
                        index += 1;
                        continue;
                    }
                    if !matches!(&error, CrewError::ReviewerModelIsBuilder { .. }) {
                        return Err(match configured.filter(|_| !automatic) {
                            Some(pin) if reviewer_did_not_start(&error) => with_settings_fix(
                                format!(
                                    "the review could not run because the pinned reviewer model {pin} did not start on {}: {}",
                                    reviewer_agent.title(),
                                    error_chain(&error)
                                ),
                                builder_model,
                                &[],
                                true,
                            ),
                            _ => map_crew_error(error),
                        });
                    }
                    if automatic {
                        index += 1;
                        continue;
                    }
                    automatic = true;
                    fallback = Some(PinFallback::IsBuilder);
                    advertised = usable(self.advertised_models(reviewer_agent).await?);
                    candidates =
                        reviewer_model_candidates(reviewer_agent, builder_model, None, &advertised)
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
            if let Some(fallback) = &fallback
                && let Some(pinned) = configured
            {
                let note = fallback.note(pinned);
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
        let mut error = if refused.is_empty() {
            NO_DIFFERENT_MODEL_ERROR.to_owned()
        } else {
            format!(
                "review could not run: automatic selection, which never uses Fable, has no different model left to try; these models were refused: {}",
                refused.join(", ")
            )
        };
        if let Some(refusal) = last_refusal {
            error = format!("{error}; the last refusal was: {refusal}");
        }
        Err(with_settings_fix(error, builder_model, &refused, false))
    }

    fn failed_reviewers(&self, agent: AgentKind, head: &str) -> FailedReviewers<'a> {
        let mut failed = FailedReviewers::default();
        for event in self.events {
            let TaskEventKind::ReviewRequested {
                session_id,
                request,
            } = &event.kind
            else {
                continue;
            };
            let ran_on_agent = self
                .sessions
                .iter()
                .any(|session| session.id == *session_id && session.agent == agent);
            if request.head != head || !ran_on_agent {
                continue;
            }
            if self.model_identities.was_refused(session_id) {
                failed.refused.push(request);
            }
            if let Some(used) = self.model_identities.get(session_id)
                && built_with_model(self.sessions, self.model_identities, used)
            {
                failed.replaced.push((request, used));
            }
        }
        failed
    }
}

#[derive(Default)]
struct FailedReviewers<'a> {
    refused: Vec<&'a ReviewRequest>,
    replaced: Vec<(&'a ReviewRequest, &'a str)>,
}

impl FailedReviewers<'_> {
    fn refused_models(&self) -> Vec<String> {
        let mut models = Vec::new();
        for request in &self.refused {
            let model = request
                .asked_model
                .as_ref()
                .unwrap_or(&request.reviewer_model);
            if !models.contains(model) {
                models.push(model.clone());
            }
        }
        models
    }

    fn includes(&self, agent: AgentKind, model: &ModelOption) -> bool {
        self.refused
            .iter()
            .chain(self.replaced.iter().map(|(request, _)| request))
            .any(|request| {
                request.asked_model.as_deref() == Some(model.id.as_str())
                    || is_known_as(agent, model, &request.reviewer_model)
            })
    }
}

fn was_refused(error: &CrewError) -> bool {
    matches!(
        error,
        CrewError::Agent {
            source: AcpError::ModelRefused { .. },
            ..
        }
    )
}

fn reviewer_did_not_start(error: &CrewError) -> bool {
    match error {
        CrewError::Agent { source, .. } => !matches!(
            source,
            AcpError::SignInRequired { .. }
                | AcpError::NotInstalled { .. }
                | AcpError::ToolsNotLimited { .. }
        ),
        CrewError::AgentModelUnknown { .. } | CrewError::ReviewStartupTimeout { .. } => true,
        _ => false,
    }
}

enum PinFallback {
    IsBuilder,
    Replaced(String),
    NotOffered(AgentKind),
}

impl PinFallback {
    fn note(&self, pinned: &str) -> String {
        let reason = match self {
            Self::IsBuilder => "resolves to the builder model".to_owned(),
            Self::Replaced(used) => {
                format!("was answered by {used}, which built the work")
            }
            Self::NotOffered(agent) => format!("is not offered by {}", agent.title()),
        };
        format!("the pinned reviewer model {pinned} {reason}; automatic selection was used")
    }
}

const CLAUDE_REVIEWER_ORDER: [&str; 3] = ["sonnet", "opus", "haiku"];

fn is_fable(model: &ModelOption) -> bool {
    [&model.id, &model.name]
        .into_iter()
        .chain(&model.resolved_model)
        .any(|name| {
            name.to_ascii_lowercase()
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|part| part == "fable")
        })
}

fn automatic_order(agent: AgentKind, mut advertised: Vec<ModelOption>) -> Vec<ModelOption> {
    advertised.retain(|model| !is_fable(model));
    if agent != AgentKind::Claude {
        return advertised;
    }
    advertised.sort_by_key(|model| {
        CLAUDE_REVIEWER_ORDER
            .iter()
            .position(|preferred| model.id == *preferred)
            .unwrap_or(CLAUDE_REVIEWER_ORDER.len())
    });
    advertised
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

const NO_DIFFERENT_MODEL_ERROR: &str = "review could not run: no different model available for automatic selection, which never uses Fable";

fn with_settings_fix(
    error: impl std::fmt::Display,
    builder_model: Option<&str>,
    refused: &[String],
    pinned: bool,
) -> AssistantToolError {
    let excluded = builder_model
        .map(|model| format!("the builder model {model}"))
        .into_iter()
        .chain((!refused.is_empty()).then(|| "the refused models".to_owned()))
        .collect::<Vec<_>>()
        .join(" and ");
    let other_than = if excluded.is_empty() {
        excluded
    } else {
        format!(" other than {excluded}")
    };
    let automatic = if pinned {
        "set Reviewer model back to Automatic (or run `crewdeck-cli reviewer-model auto` in the project), "
    } else {
        ""
    };
    AssistantToolError::Refused(format!(
        "{error}; the task stays open; tell the user with post_card that in Settings > Projects, on this project's row, they can {automatic}pick a Reviewer model{other_than}, or set Care to Quick if no other model is offered there, and then tell you to continue"
    ))
}

pub(crate) fn reviewer_model_candidates(
    agent: AgentKind,
    builder: Option<&str>,
    configured: Option<&str>,
    advertised: &[ModelOption],
) -> Vec<String> {
    if let Some(configured) = configured.map(str::trim).filter(|model| !model.is_empty()) {
        return vec![configured.to_owned()];
    }
    advertised
        .iter()
        .filter(|model| {
            !builder.is_some_and(|builder| is_known_as(agent, model, builder))
                && model.id != "default"
                && !routing_entry(model)
        })
        .map(|model| model.id.clone())
        .collect()
}

fn is_known_as(agent: AgentKind, model: &ModelOption, name: &str) -> bool {
    match model.resolved_model.as_deref() {
        Some(resolved) => same_model(resolved, name),
        None if agent == AgentKind::Claude && is_claude_family_name(&model.id) => model.id == name,
        None => same_model(&model.id, name),
    }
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

    use crewdeck_types::AgentKind;

    use super::{automatic_order, owned_review_material, reviewer_model_candidates};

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
                AgentKind::Devin,
                Some("swe-2-1-medium"),
                Some(" opus "),
                &advertised(&["swe-2-1-medium"])
            ),
            vec!["opus".to_owned()]
        );
    }

    #[test]
    fn a_configured_reviewer_model_is_kept_for_the_review_time_identity_check() {
        assert_eq!(
            reviewer_model_candidates(
                AgentKind::Devin,
                Some("swe-2-1-medium"),
                Some("swe-2-1-medium"),
                &[]
            ),
            vec!["swe-2-1-medium".to_owned()]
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
            reviewer_model_candidates(AgentKind::Devin, Some("swe-2-1-medium"), None, &advertised),
            vec!["opus".to_owned()]
        );
    }

    #[test]
    fn automatic_reviewer_candidates_exclude_the_builder_in_advertised_order() {
        assert_eq!(
            reviewer_model_candidates(
                AgentKind::Devin,
                Some("swe-2-1-medium"),
                None,
                &advertised(&["custom", "swe-2-1-medium", "opus"])
            ),
            vec!["custom".to_owned(), "opus".to_owned()]
        );
        assert_eq!(
            reviewer_model_candidates(
                AgentKind::Devin,
                Some("opus"),
                None,
                &advertised(&["opus", "swe-1", "swe-2-1-medium"])
            ),
            vec!["swe-1".to_owned(), "swe-2-1-medium".to_owned()]
        );
    }

    #[test]
    fn an_unknown_builder_model_excludes_no_reviewer() {
        assert_eq!(
            reviewer_model_candidates(
                AgentKind::Devin,
                None,
                None,
                &advertised(&["swe-2-1-medium", "opus"])
            ),
            vec!["swe-2-1-medium".to_owned(), "opus".to_owned()]
        );
        assert_eq!(
            reviewer_model_candidates(AgentKind::Devin, None, Some("opus"), &[]),
            vec!["opus".to_owned()]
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
            reviewer_model_candidates(AgentKind::Devin, Some("swe-2-1-medium"), None, &advertised),
            vec!["opus".to_owned()]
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
        let candidates =
            reviewer_model_candidates(AgentKind::Devin, Some("opus"), None, &advertised);
        assert!(!candidates.iter().any(|candidate| candidate == "default"));
    }

    #[test]
    fn claude_reviews_with_sonnet_then_opus_and_never_fable_by_itself() {
        let unresolved = advertised(&[
            "default",
            "fable",
            "claude-fable-5-2",
            "haiku",
            "opus",
            "sonnet",
        ]);
        let mut resolved = unresolved.clone();
        for model in &mut resolved {
            model.resolved_model = match model.id.as_str() {
                "opus" => Some("claude-opus-5-5".to_owned()),
                "sonnet" => Some("claude-sonnet-5-5".to_owned()),
                _ => None,
            };
        }
        let all = vec!["sonnet", "opus", "haiku"];
        for (models, builder, expected) in [
            (&unresolved, "claude-opus-5-5", all.clone()),
            (&unresolved, "claude-opus-5-6", all.clone()),
            (&unresolved, "opus", vec!["sonnet", "haiku"]),
            (&unresolved, "gpt-6-luna", all.clone()),
            (&resolved, "claude-opus-5-5", vec!["sonnet", "haiku"]),
            (&resolved, "claude-opus-5-6", all.clone()),
            (&resolved, "claude-sonnet-5-5", vec!["opus", "haiku"]),
        ] {
            let models = automatic_order(AgentKind::Claude, models.clone());
            let found = reviewer_model_candidates(AgentKind::Claude, Some(builder), None, &models);
            let expected = expected.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(found, expected, "{builder}");
        }
    }

    #[test]
    fn a_full_name_of_the_builder_model_is_never_an_automatic_claude_reviewer() {
        let models = advertised(&["claude-opus-5-5[1m]", "claude-opus-5-6"]);
        assert_eq!(
            reviewer_model_candidates(AgentKind::Claude, Some("claude-opus-5-5"), None, &models),
            vec!["claude-opus-5-6".to_owned()]
        );
    }

    #[test]
    fn devin_keeps_its_advertised_reviewer_order_without_fable() {
        let mut models = advertised(&["fable", "opus", "claude-fable-5-2-high", "swe-2", "sonnet"]);
        models.push(model("model-7", "Claude Fable 5.2", None));
        assert_eq!(
            automatic_order(AgentKind::Devin, models),
            advertised(&["opus", "swe-2", "sonnet"])
        );
    }

    #[test]
    fn automatic_selection_has_no_candidate_when_no_advertised_model_differs() {
        for advertised in [advertised(&["swe-2-1-medium"]), Vec::new()] {
            let candidates = reviewer_model_candidates(
                AgentKind::Devin,
                Some("swe-2-1-medium"),
                None,
                &advertised,
            );
            assert!(candidates.is_empty(), "{candidates:?}");
        }
    }

    #[test]
    fn routing_entries_do_not_count_as_a_different_automatic_model() {
        let advertised = vec![
            model("adaptive", "Adaptive", None),
            model("swe-2-1-medium", "swe-2-1-medium", None),
        ];
        let candidates =
            reviewer_model_candidates(AgentKind::Devin, Some("swe-2-1-medium"), None, &advertised);
        assert!(candidates.is_empty(), "{candidates:?}");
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
