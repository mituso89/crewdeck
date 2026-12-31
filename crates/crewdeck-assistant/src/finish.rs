mod batch;
mod checks;

use std::sync::Arc;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CrewSupervisor, error_chain};
use crewdeck_forge::{HostWords, address_html};
use crewdeck_git::{DirtyFile, DiscardUncommitted, Git};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, LocalMergeCardDetails, LocalMergeDetails, Reader, Store};
use crewdeck_types::{
    AgentSession, CHECK_AGAIN_OPTION, Card, CardId, CardShape, CareLevel, CheckStanding,
    DecisionOption, LocalMergeAction, Project, ProjectId, SessionModels, Task, TaskEvent,
    TaskEventKind, TaskId, TaskPullRequestState, TaskState, first_target, verified_review_at,
};

use crate::backend::{
    escape_html, is_finished, map_crew_error, map_store_error, read_store, works_in_cloud,
};
use crate::keyed_task::KeyedTask;
use crate::on_heap;
use crate::prompt::{JointOutcome, overtaken_guidance};

pub(crate) use batch::{
    CHANGED_REASON, Candidate, NOT_TOGETHER_REASON, Together, answered_at, batches_of, key_of,
    listed, short,
};
pub(crate) use checks::{
    ChecksOutcome, FailedChecks, PassedChecks, SecondChange, latest_ended_change, pushed,
};

pub(crate) const LAND_OPTION: &str = LocalMergeAction::Land.option_id();
pub(crate) const DISCARD_OPTION: &str = LocalMergeAction::Discard.option_id();
const SHORT_HEAD_CHARS: usize = 12;
const MAX_LISTED_COMMITS: usize = 4;
const MAX_LISTED_DIRTY_FILES: usize = 5;
const TARGET_MOVED_REASON: &str = "the target branch moved after this card was posted";

pub(crate) enum PrepareLocalMerge {
    Ready,
    Waiting {
        task: Task,
        card: Box<Card>,
        posted: bool,
        rebase_onto: Option<String>,
    },
    DirtyWorktree {
        files: Vec<DirtyFile>,
    },
    Finished {
        task: Task,
        overtaken: Vec<OvertakenTask>,
    },
}

pub(crate) struct OvertakenTask {
    pub(crate) task: KeyedTask,
    pub(crate) target: String,
    pub(crate) rebase_needed: bool,
    pub(crate) in_cloud: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LandedCleanup {
    pub(crate) worktree_kept_for_ignored_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LocalMergeAnswer {
    NotLocal,
    Landed,
    LandedTogether,
    Requests(JointOutcome),
    RequestsPaused,
    Discarded,
    CheckedAgain { waiting: bool },
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefusalAftermath {
    Unchanged,
    WorktreeAlreadyRemoved,
}

enum PrepareFailure {
    Internal(String),
    Refused {
        reason: String,
        actual_head: Option<String>,
    },
}

fn prepare_git_failure(error: &crewdeck_git::Error) -> PrepareFailure {
    if is_internal_git_error(error) {
        PrepareFailure::Internal(error_chain(error))
    } else {
        PrepareFailure::Refused {
            reason: error_chain(error),
            actual_head: error.moved_head().map(str::to_owned),
        }
    }
}

fn is_internal_git_error(error: &crewdeck_git::Error) -> bool {
    matches!(
        error,
        crewdeck_git::Error::Process { .. }
            | crewdeck_git::Error::Git { .. }
            | crewdeck_git::Error::Io(_)
            | crewdeck_git::Error::FolderNotRemoved { .. }
            | crewdeck_git::Error::MissingFilesStopped
            | crewdeck_git::Error::MalformedOutput(_)
            | crewdeck_git::Error::LandVerificationFailed { .. }
            | crewdeck_git::Error::CleanupIncomplete { .. }
    )
}

struct Refusal<'a> {
    state: &'a LocalState,
    card: &'a Card,
    record: &'a LocalMergeCard,
    actual_head: Option<String>,
    reason: String,
    action: LocalMergeAction,
    aftermath: RefusalAftermath,
}

pub(crate) struct LocalState {
    pub(crate) task: Task,
    pub(crate) project: Project,
    pub(crate) sessions: Vec<AgentSession>,
    pub(crate) cards: Vec<Card>,
    pub(crate) events: Vec<TaskEvent>,
    pub(crate) model_identities: SessionModels,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalMergeCard {
    card_id: CardId,
    posted_seq: i64,
    branch: String,
    base: String,
    base_head: Option<String>,
    head: String,
}

pub(crate) struct LocalFinish<C: AgentRuntime> {
    store: Arc<Store>,
    crew: CrewSupervisor<C>,
}

impl<C> LocalFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) fn new(store: Arc<Store>, crew: CrewSupervisor<C>) -> Self {
        Self { store, crew }
    }

    pub(crate) async fn prepare_done(
        &self,
        task_id: TaskId,
        assistant_action: Option<AssistantAction>,
    ) -> Result<PrepareLocalMerge, AssistantToolError> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        if let Some(card_id) = answered_without_outcome(&state) {
            return on_heap(|| self.finish_answered(task_id, card_id)).await;
        }
        let has_local_merge = latest_local_merged_head(&state.events).is_some();
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => {
                if git
                    .task_branch_exists(task_id)
                    .await
                    .map_err(|error| map_git_error(&error))?
                    && !has_local_merge
                {
                    return Err(AssistantToolError::Refused(format!(
                        "the task worktree is missing but its branch still exists for task {task_id}; restore the worktree or remove the branch before settling"
                    )));
                }
                return self.ready_without_merge_decision(&state).await;
            }
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = match git.inspect(&worktree).await {
            Ok(inspection) => inspection,
            Err(crewdeck_git::Error::BaseNotFound(_)) if has_local_merge => {
                return self.ready_without_merge_decision(&state).await;
            }
            Err(error) => return Err(map_git_error(&error)),
        };
        if !inspection.dirty_files.is_empty() {
            return Ok(PrepareLocalMerge::DirtyWorktree {
                files: inspection.dirty_files,
            });
        }
        if inspection.landed {
            git.keep(task_id, &inspection.head)
                .await
                .map_err(|error| map_git_error(&error))?;
            return self.ready_without_merge_decision(&state).await;
        }
        if inspection.ahead_of_base == 0 {
            return self.ready_without_merge_decision(&state).await;
        }

        let records = local_merge_cards(&state.events);
        let mut open = Vec::new();
        for record in &records {
            if let Some(card) = state.cards.iter().find(|card| card.id == record.card_id)
                && is_open_decision(card)
            {
                open.push((card.clone(), record.clone()));
            }
        }
        let review_html = review_html_at(&state, &inspection.head);
        if state.project.care == CareLevel::Default && review_html.is_none() {
            for (card, record) in &open {
                if record.head == inspection.head {
                    self.store
                        .writer()
                        .expire_decision(card.id, "the task head has no matching review".to_owned())
                        .await
                        .map_err(map_store_error)?;
                }
            }
            return Err(AssistantToolError::Refused(format!(
                "a review is needed for head {} before crewdeck can offer a local merge card; call settle_task with outcome done again so the review can run",
                inspection.head
            )));
        }
        let change = inspection.change(state.project.id);
        let mut checks_html = String::new();
        if inspection.can_fast_forward {
            if let Some(reason) = self.held_back_by_checks(&change).await? {
                return Err(AssistantToolError::Refused(reason));
            }
            checks_html = self.required_checks(&change).await?.html();
        }
        let current = open
            .iter()
            .rev()
            .find(|(card, record)| {
                card.body_html.contains(&checks_html)
                    && record.head == inspection.head
                    && record.base == inspection.base
                    && record.base_head.as_deref() == Some(inspection.base_head.as_str())
            })
            .map(|(card, _)| card.id);
        let mut waiting_card = None;
        for (card, record) in open {
            if Some(card.id) == current {
                waiting_card = Some(Box::new(card));
            } else {
                git.keep(task_id, &record.head)
                    .await
                    .map_err(|error| map_git_error(&error))?;
                let reason = if record.head != inspection.head {
                    "the task branch moved after this card was posted"
                } else if record.base != inspection.base {
                    "the target branch changed after this card was posted"
                } else if record.base_head.as_deref() != Some(inspection.base_head.as_str()) {
                    TARGET_MOVED_REASON
                } else if !card.body_html.contains(&checks_html) {
                    "the required checks changed after this card was posted"
                } else {
                    "a newer local merge card replaced this one"
                };
                self.store
                    .writer()
                    .expire_decision(card.id, reason.to_owned())
                    .await
                    .map_err(map_store_error)?;
            }
        }
        if let Some(card) = waiting_card {
            let task = self.ensure_waiting(state.task.id).await?;
            return Ok(PrepareLocalMerge::Waiting {
                task,
                card,
                posted: false,
                rebase_onto: (!inspection.can_fast_forward).then_some(inspection.base),
            });
        }

        let rebase_needed = !inspection.can_fast_forward;
        let summary = git
            .change_summary(&worktree, &inspection.base_head, &inspection.head)
            .await
            .map_err(|error| map_git_error(&error))?;
        let card = self
            .store
            .writer()
            .emit_local_merge_card_with_action(
                task_id,
                format!("Merge \"{}\"?", state.task.title),
                merge_card_body(
                    &inspection.base,
                    &inspection.branch,
                    &inspection.head,
                    &summary,
                    rebase_needed,
                    review_html.as_deref(),
                    &checks_html,
                ),
                merge_card_shape(rebase_needed),
                LocalMergeCardDetails::new(inspection.branch.clone(), change),
                assistant_action,
            )
            .await
            .map_err(map_store_error)?;
        crewdeck_types::crash_point("assistant.settle.after-card");
        let task = self.ensure_waiting(state.task.id).await?;
        Ok(PrepareLocalMerge::Waiting {
            task,
            card: Box::new(card),
            posted: true,
            rebase_onto: rebase_needed.then_some(inspection.base),
        })
    }

    async fn ready_without_merge_decision(
        &self,
        state: &LocalState,
    ) -> Result<PrepareLocalMerge, AssistantToolError> {
        let git = self.git(&state.project);
        for record in local_merge_cards(&state.events) {
            if let Some(card) = state.cards.iter().find(|card| card.id == record.card_id)
                && is_open_decision(card)
            {
                git.keep(state.task.id, &record.head)
                    .await
                    .map_err(|error| map_git_error(&error))?;
                self.store
                    .writer()
                    .expire_decision(
                        card.id,
                        "the local merge decision is no longer needed".to_owned(),
                    )
                    .await
                    .map_err(map_store_error)?;
            }
        }
        Ok(PrepareLocalMerge::Ready)
    }

    async fn finish_answered(
        &self,
        task_id: TaskId,
        card_id: CardId,
    ) -> Result<PrepareLocalMerge, AssistantToolError> {
        let answered = self.answer_card(card_id).await;
        let overtaken = self.tasks_overtaken_by(card_id).await;
        let answer = answered.map_err(|error| {
            if overtaken.is_empty() {
                return error;
            }
            let guidance = overtaken_guidance(&overtaken);
            match error {
                AssistantToolError::Refused(reason) => {
                    AssistantToolError::Refused(format!("{reason}\n\n{guidance}"))
                }
                AssistantToolError::Internal(reason) => {
                    AssistantToolError::Internal(format!("{reason}\n\n{guidance}"))
                }
            }
        })?;
        let state = self.state(task_id).await?;
        if matches!(
            answer,
            LocalMergeAnswer::Landed | LocalMergeAnswer::Discarded
        ) {
            return Ok(PrepareLocalMerge::Finished {
                task: state.task,
                overtaken,
            });
        }
        let reason = local_refusal_reason(&state.events, card_id)
            .unwrap_or_else(|| "it was not carried out".to_owned());
        Err(AssistantToolError::Refused(format!(
            "the user already answered local merge card {card_id}, but crewdeck could not do it: {reason}"
        )))
    }

    pub(crate) async fn cleanup_landed(
        &self,
        task_id: TaskId,
    ) -> Result<LandedCleanup, AssistantToolError> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let cleanup = LandedCleanup {
            worktree_kept_for_ignored_files: false,
        };
        if let Some(head) = latest_local_merged_head(&state.events) {
            git.discard_task(task_id, &head, DiscardUncommitted::No)
                .await
                .map_err(|error| map_git_error(&error))?;
            return Ok(cleanup);
        }
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(cleanup),
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        if !inspection.landed {
            return Err(AssistantToolError::Refused(format!(
                "the target branch moved after the landed task head was verified, or new cloud work arrived; the verified head is kept at `{}` and the task was not settled; call settle_task with outcome done again so crewdeck can offer a fresh local merge card",
                Git::kept_ref(task_id)
            )));
        }
        clean_up_unasked(&git, task_id, &inspection.head)
            .await
            .map_err(|error| map_git_error(&error))
    }

    pub(crate) async fn answer_card(
        &self,
        card_id: CardId,
    ) -> Result<LocalMergeAnswer, AssistantToolError> {
        let Some((card, state)) = self.card_state(card_id).await? else {
            return Ok(LocalMergeAnswer::NotLocal);
        };
        let Some(record) = local_merge_cards(&state.events)
            .into_iter()
            .find(|record| record.card_id == card_id)
        else {
            return Ok(LocalMergeAnswer::NotLocal);
        };
        let Some(answer) = decision_answer(&card) else {
            return Err(AssistantToolError::Internal(format!(
                "local merge card {card_id} has not been answered"
            )));
        };
        match answer {
            LAND_OPTION | DISCARD_OPTION if has_local_refusal(&state.events, card_id) => {
                Ok(LocalMergeAnswer::Refused)
            }
            LAND_OPTION => on_heap(|| self.land_answered(state, &card, &record)).await,
            DISCARD_OPTION => on_heap(|| self.discard_answered(state, &card, &record, None)).await,
            CHECK_AGAIN_OPTION => {
                let outcome = on_heap(|| self.check_card_again(&state, &record)).await?;
                Ok(LocalMergeAnswer::CheckedAgain {
                    waiting: matches!(outcome, ChecksOutcome::Waiting { .. }),
                })
            }
            other => Err(AssistantToolError::Internal(format!(
                "local merge card {card_id} has unexpected answer `{other}`"
            ))),
        }
    }

    async fn land_answered(
        &self,
        state: LocalState,
        card: &Card,
        record: &LocalMergeCard,
    ) -> Result<LocalMergeAnswer, AssistantToolError> {
        let git = self.git(&state.project);
        if !has_local_merged(&state.events, card.id) {
            let worktree_missing = matches!(
                git.open_worktree(state.task.id).await,
                Err(crewdeck_git::Error::NotFound(_))
            );
            let already_merged = worktree_missing
                && matches!(
                    git.base_contains(&record.base, &record.head).await,
                    Ok(true)
                );
            if !already_merged {
                let prepared = self
                    .prepare_answered_worktree(&git, state.task.id, record, state.project.care)
                    .await;
                let (worktree, inspection) = match prepared {
                    Ok(prepared) => prepared,
                    Err(PrepareFailure::Internal(reason)) => {
                        return Err(AssistantToolError::Internal(reason));
                    }
                    Err(PrepareFailure::Refused {
                        reason,
                        actual_head,
                    }) => {
                        return self
                            .refuse(Refusal {
                                state: &state,
                                card,
                                record,
                                actual_head,
                                reason,
                                action: LocalMergeAction::Land,
                                aftermath: RefusalAftermath::Unchanged,
                            })
                            .await;
                    }
                };
                if !inspection.landed
                    && state.project.care == CareLevel::Default
                    && review_html_at(&state, &record.head).is_none()
                {
                    let short_head = record
                        .head
                        .chars()
                        .take(SHORT_HEAD_CHARS)
                        .collect::<String>();
                    return self
                        .refuse(Refusal {
                            state: &state,
                            card,
                            record,
                            actual_head: Some(record.head.clone()),
                            reason: format!(
                                "head {short_head} has no matching review; a new review is needed before it can be landed; call settle_task with outcome done again so the review can run"
                            ),
                            action: LocalMergeAction::Land,
                            aftermath: RefusalAftermath::Unchanged,
                        })
                        .await;
                }
                if !inspection.landed
                    && let Some(reason) = self
                        .held_back_by_checks(&inspection.change(state.project.id))
                        .await?
                {
                    return self
                        .refuse(Refusal {
                            state: &state,
                            card,
                            record,
                            actual_head: Some(record.head.clone()),
                            reason,
                            action: LocalMergeAction::Land,
                            aftermath: RefusalAftermath::Unchanged,
                        })
                        .await;
                }
                if !inspection.landed
                    && let Err(error) = git
                        .land_at(&worktree, &record.head, &inspection.base_head)
                        .await
                {
                    let mut reason = error_chain(&error);
                    if state.project.care == CareLevel::Default
                        && matches!(error, crewdeck_git::Error::HeadMoved { .. })
                    {
                        reason.push_str(
                            "; a new review is needed for the new head before landing it; call settle_task with outcome done again so the review can run",
                        );
                    }
                    if is_internal_git_error(&error) {
                        return Err(AssistantToolError::Internal(reason));
                    }
                    let actual_head = error
                        .moved_head()
                        .map(str::to_owned)
                        .unwrap_or(inspection.head);
                    return self
                        .refuse(Refusal {
                            state: &state,
                            card,
                            record,
                            actual_head: Some(actual_head),
                            reason,
                            action: LocalMergeAction::Land,
                            aftermath: RefusalAftermath::Unchanged,
                        })
                        .await;
                }
            }
            crewdeck_types::crash_point("assistant.land.after-merge");
            git.keep(state.task.id, &record.head)
                .await
                .map_err(|error| {
                    AssistantToolError::Internal(format!(
                        "the work merged but keeping its ref failed: {}",
                        error_chain(&error)
                    ))
                })?;
            self.store
                .writer()
                .record_local_merged(state.task.id, card.id, local_merge_details(record))
                .await
                .map_err(map_store_error)?;
        }
        self.refresh_overtaken_cards(&state.task, &record.base)
            .await?;
        self.close_crew(&state.sessions).await?;
        git.discard_task(state.task.id, &record.head, DiscardUncommitted::No)
            .await
            .map_err(|error| {
                AssistantToolError::Internal(format!(
                    "the work merged but cleaning the task worktree failed: {}",
                    error_chain(&error)
                ))
            })?;
        self.settle_land(state.task.id).await?;
        Ok(LocalMergeAnswer::Landed)
    }

    async fn refresh_overtaken_cards(
        &self,
        landed: &Task,
        base: &str,
    ) -> Result<(), AssistantToolError> {
        let landed_id = landed.id;
        let project_id = landed.project_id;
        let project = self.state(landed_id).await?.project;
        self.withdraw_batches(&project, base, TARGET_MOVED_REASON)
            .await?;
        let others = read_store(&self.store, move |reader| {
            Ok(unfinished_tasks(reader, project_id)?
                .into_iter()
                .map(|task| task.id)
                .filter(|task_id| *task_id != landed_id)
                .collect::<Vec<_>>())
        })
        .await?;
        for task_id in others {
            let state = self.state(task_id).await?;
            let Some((_, record)) = open_local_merge_card(&state.cards, &state.events)
                .filter(|(card, record)| record.base == base && offers_land(card))
            else {
                continue;
            };
            if let Err(error) = self.refresh_overtaken_card(&state, &record).await {
                tracing::warn!(?error, %task_id, "refreshing a merge card after the target moved failed");
            }
        }
        Ok(())
    }

    async fn refresh_overtaken_card(
        &self,
        state: &LocalState,
        record: &LocalMergeCard,
    ) -> Result<(), AssistantToolError> {
        let git = self.git(&state.project);
        let base_head = git
            .base_head(&record.base)
            .await
            .map_err(|error| map_git_error(&error))?;
        if record.base_head == base_head
            || git
                .base_contains(&record.base, &record.head)
                .await
                .map_err(|error| map_git_error(&error))?
        {
            return Ok(());
        }
        match self.replace_overtaken_card(&git, state, record).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(?error, task_id = %state.task.id, "replacing an overtaken merge card failed; withdrawing it");
            }
        }
        self.store
            .writer()
            .expire_decision(record.card_id, TARGET_MOVED_REASON.to_owned())
            .await
            .map_err(map_store_error)?;
        Ok(())
    }

    async fn replace_overtaken_card(
        &self,
        git: &Git,
        state: &LocalState,
        record: &LocalMergeCard,
    ) -> Result<bool, AssistantToolError> {
        let task_id = state.task.id;
        git.keep(task_id, &record.head)
            .await
            .map_err(|error| map_git_error(&error))?;
        let worktree = git
            .open_worktree(task_id)
            .await
            .map_err(|error| map_git_error(&error))?;
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        if inspection.landed || inspection.base != record.base {
            return Ok(false);
        }
        let rebase_needed = !inspection.can_fast_forward;
        let review_html = review_html_at(state, &inspection.head);
        if !rebase_needed && state.project.care == CareLevel::Default && review_html.is_none() {
            return Ok(false);
        }
        let change = inspection.change(state.project.id);
        let mut checks_html = String::new();
        if !rebase_needed {
            let checks = self.required_checks(&change).await?;
            if checks.standing() != CheckStanding::Passed {
                return Ok(false);
            }
            checks_html = checks.html();
        }
        let summary = git
            .change_summary(&worktree, &inspection.base_head, &inspection.head)
            .await
            .map_err(|error| map_git_error(&error))?;
        self.store
            .writer()
            .replace_open_local_merge_card(
                record.card_id,
                merge_card_body(
                    &inspection.base,
                    &inspection.branch,
                    &inspection.head,
                    &summary,
                    rebase_needed,
                    review_html.as_deref(),
                    &checks_html,
                ),
                merge_card_shape(rebase_needed),
                LocalMergeCardDetails::new(inspection.branch.clone(), change),
                TARGET_MOVED_REASON,
            )
            .await
            .map_err(map_store_error)?;
        Ok(true)
    }

    pub(crate) async fn tasks_overtaken_by(&self, card_id: CardId) -> Vec<OvertakenTask> {
        match self.find_overtaken_tasks(card_id).await {
            Ok(tasks) => tasks,
            Err(error) => {
                tracing::warn!(?error, %card_id, "finding tasks overtaken by a Land failed");
                Vec::new()
            }
        }
    }

    async fn find_overtaken_tasks(
        &self,
        card_id: CardId,
    ) -> Result<Vec<OvertakenTask>, AssistantToolError> {
        let found = read_store(&self.store, move |reader| {
            let Some(card) = reader.card(card_id)? else {
                return Ok(None);
            };
            let Some(landed) = reader.task(card.task_id)? else {
                return Ok(None);
            };
            let Some(project) = reader.project(landed.project_id)? else {
                return Ok(None);
            };
            let landed_events = reader.events(landed.id)?;
            let Some((merged_seq, landed_base)) =
                landed_events.iter().find_map(|event| match &event.kind {
                    TaskEventKind::LocalMerged {
                        card_id: merged,
                        base,
                        ..
                    } if *merged == card_id => Some((event.seq, base.as_str())),
                    _ => None,
                })
            else {
                return Ok(None);
            };
            let mut overtaken = Vec::new();
            for task in unfinished_tasks(reader, landed.project_id)? {
                let events = reader.events(task.id)?;
                let requests = reader.task_pull_requests(task.id)?;
                let first = first_target(&events, &requests);
                let Some(record) = local_merge_cards(&events)
                    .into_iter()
                    .rfind(|record| first.is_none_or(|first| first == record.base))
                    .filter(|record| record.base == landed_base)
                else {
                    continue;
                };
                let discard_only = record.posted_seq > merged_seq
                    && reader
                        .card(record.card_id)?
                        .is_some_and(|card| is_open_decision(&card) && !offers_land(&card));
                if discard_only || withdrawn_after(&events, record.card_id, merged_seq) {
                    let in_cloud = works_in_cloud(&project, &reader.sessions(task.id)?, &events);
                    overtaken.push((task, record, in_cloud));
                }
            }
            Ok(Some((project, overtaken)))
        })
        .await?;
        let Some((project, found)) = found else {
            return Ok(Vec::new());
        };
        let git = self.git(&project);
        let mut overtaken = Vec::new();
        for (task, record, in_cloud) in found {
            let contains_target = match branch_contains_target(&git, &record).await {
                Ok(contains_target) => contains_target,
                Err(error) => {
                    tracing::warn!(%error, task_id = %task.id, "comparing an overtaken task branch with its target failed");
                    false
                }
            };
            let target = git
                .local_base(&record.base)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, task_id = %task.id, "finding the local name of a target branch failed");
                    record.base.clone()
                });
            overtaken.push(OvertakenTask {
                task: KeyedTask::new(task, Some(&project)),
                target,
                rebase_needed: !contains_target,
                in_cloud,
            });
        }
        Ok(overtaken)
    }

    pub(crate) async fn discard_pull_request_task(
        &self,
        card_id: CardId,
        url: &str,
    ) -> Result<LocalMergeAnswer, AssistantToolError> {
        let Some((card, state)) = self.card_state(card_id).await? else {
            return Ok(LocalMergeAnswer::NotLocal);
        };
        if has_local_refusal(&state.events, card_id) {
            return Ok(LocalMergeAnswer::Refused);
        }
        let Some((branch, head, base)) = pull_request_branches(&state.events, card_id) else {
            return Ok(LocalMergeAnswer::NotLocal);
        };
        let record = LocalMergeCard {
            card_id,
            posted_seq: 0,
            branch,
            base,
            base_head: None,
            head,
        };
        self.discard_answered(state, &card, &record, Some(url))
            .await
    }

    async fn discard_answered(
        &self,
        state: LocalState,
        card: &Card,
        record: &LocalMergeCard,
        left_on_host: Option<&str>,
    ) -> Result<LocalMergeAnswer, AssistantToolError> {
        let existing = local_discarded_kept_ref(&state.events, card.id);
        let kept_ref = if let Some(kept_ref) = existing {
            self.close_crew(&state.sessions).await?;
            kept_ref
        } else {
            let git = self.git(&state.project);
            if let Err(error) = git.validate_discard(state.task.id, &record.head).await {
                let reason = error_chain(&error);
                if is_internal_git_error(&error) {
                    return Err(AssistantToolError::Internal(reason));
                }
                let actual_head = error.moved_head().map(str::to_owned);
                return self
                    .refuse(Refusal {
                        state: &state,
                        card,
                        record,
                        actual_head,
                        reason,
                        action: LocalMergeAction::Discard,
                        aftermath: refusal_aftermath(&error),
                    })
                    .await;
            }
            self.close_crew(&state.sessions).await?;
            let report = match git
                .discard_task(state.task.id, &record.head, DiscardUncommitted::Yes)
                .await
            {
                Ok(report) => report,
                Err(error) => {
                    let reason = error_chain(&error);
                    if is_internal_git_error(&error) {
                        return Err(AssistantToolError::Internal(reason));
                    }
                    let actual_head = error.moved_head().map(str::to_owned);
                    return self
                        .refuse(Refusal {
                            state: &state,
                            card,
                            record,
                            actual_head,
                            reason,
                            action: LocalMergeAction::Discard,
                            aftermath: refusal_aftermath(&error),
                        })
                        .await;
                }
            };
            let kept_ref = report.kept.reference;
            let saved_head = report.saved_head;
            let mut details = local_merge_details(record);
            let task_id = state.task.id;
            let requests = read_store(&self.store, move |reader| {
                reader.task_pull_requests(task_id)
            })
            .await?;
            if let Some(base) = report
                .base
                .or_else(|| first_target(&state.events, &requests).map(str::to_owned))
            {
                details.base = base;
            }
            self.store
                .writer()
                .record_local_discarded(
                    state.task.id,
                    card.id,
                    details,
                    kept_ref.clone(),
                    saved_head,
                )
                .await
                .map_err(map_store_error)?;
            kept_ref
        };
        forget_second_target(&self.git(&state.project), state.task.id).await;
        self.settle_discard(state.task.id, &kept_ref, left_on_host)
            .await?;
        Ok(LocalMergeAnswer::Discarded)
    }

    async fn prepare_answered_worktree(
        &self,
        git: &Git,
        task_id: TaskId,
        record: &LocalMergeCard,
        care: CareLevel,
    ) -> Result<(crewdeck_git::TaskWorktree, crewdeck_git::Inspection), PrepareFailure> {
        let worktree = git
            .open_worktree(task_id)
            .await
            .map_err(|error| prepare_git_failure(&error))?;
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| prepare_git_failure(&error))?;
        if inspection.head != record.head {
            let reason = if care == CareLevel::Default {
                "the task branch moved after this card was posted; a new review is needed for the new head before landing it; call settle_task with outcome done again so the review can run".to_owned()
            } else {
                "the task branch moved after this card was posted; ask the assistant to review the new head before landing or discarding it".to_owned()
            };
            return Err(PrepareFailure::Refused {
                reason,
                actual_head: Some(inspection.head),
            });
        }
        if inspection.base != record.base {
            return Err(PrepareFailure::Refused {
                reason: format!(
                    "the target branch changed from `{}` to `{}` after this card was posted; ask the assistant to review the new target before landing",
                    record.base, inspection.base
                ),
                actual_head: Some(inspection.head),
            });
        }
        if !inspection.landed && record.base_head.as_deref() != Some(inspection.base_head.as_str())
        {
            return Err(PrepareFailure::Refused {
                reason: format!(
                    "{TARGET_MOVED_REASON}; ask the assistant to review the new target before landing"
                ),
                actual_head: Some(inspection.head),
            });
        }
        if !inspection.dirty_files.is_empty() {
            return Err(PrepareFailure::Refused {
                reason: format!(
                    "the task worktree has uncommitted changes: {}",
                    dirty_file_list(&inspection.dirty_files)
                ),
                actual_head: Some(inspection.head),
            });
        }
        Ok((worktree, inspection))
    }

    async fn refuse(&self, refusal: Refusal<'_>) -> Result<LocalMergeAnswer, AssistantToolError> {
        let Refusal {
            state,
            card,
            record,
            actual_head,
            reason,
            action,
            aftermath,
        } = refusal;
        self.store
            .writer()
            .record_local_merge_refused(
                state.task.id,
                card.id,
                local_merge_details(record),
                actual_head,
                reason.clone(),
                action,
            )
            .await
            .map_err(map_store_error)?;
        let state_detail = match aftermath {
            RefusalAftermath::Unchanged => {
                "Nothing was merged or deleted. The task stays waiting, and its worktree and branch were left alone. The assistant was told and will ask again once the branch is ready."
            }
            RefusalAftermath::WorktreeAlreadyRemoved => {
                "The task stays waiting. The assistant was told that the branch and its current commits were left untouched."
            }
        };
        let body = format!("<p>{}</p><p>{state_detail}</p>", escape_html(&reason));
        let attempted = match action {
            LocalMergeAction::Land => "merge",
            LocalMergeAction::Discard => "discard",
        };
        self.store
            .writer()
            .emit_card_without_resume(
                state.task.id,
                format!("Could not {attempted} {}", state.task.title),
                body,
                CardShape::Note,
            )
            .await
            .map_err(map_store_error)?;
        self.ensure_waiting(state.task.id).await?;
        Ok(LocalMergeAnswer::Refused)
    }

    pub(crate) async fn close_crew(
        &self,
        sessions: &[AgentSession],
    ) -> Result<(), AssistantToolError> {
        for session in sessions.iter().filter(|session| {
            matches!(
                session.state,
                crewdeck_types::SessionState::Active | crewdeck_types::SessionState::Dead
            )
        }) {
            match self.crew.close(session.id).await {
                Ok(()) | Err(crewdeck_crew::Error::SessionClosed(_)) => {}
                Err(error) => return Err(map_crew_error(error)),
            }
        }
        Ok(())
    }

    async fn settle_land(&self, task_id: TaskId) -> Result<(), AssistantToolError> {
        let body = format!(
            "<p>The task branch is now in the target branch on this machine, and the task worktree was cleaned up.</p><p>The landed work is also kept at <code>{}</code>. Kept refs do not include ignored files; any present in the task worktree were removed with it.</p>",
            escape_html(&Git::kept_ref(task_id))
        );
        self.settle_done(task_id, "Merged", "the user chose Land", body)
            .await
    }

    async fn settle_discard(
        &self,
        task_id: TaskId,
        kept_ref: &str,
        left_on_host: Option<&str>,
    ) -> Result<(), AssistantToolError> {
        let requests = read_store(&self.store, move |reader| {
            reader.task_pull_requests(task_id)
        })
        .await?;
        let mut left = requests
            .into_iter()
            .filter(|request| request.state == TaskPullRequestState::Open)
            .filter_map(|request| request.url)
            .collect::<Vec<_>>();
        if let Some(url) = left_on_host
            && !left.iter().any(|open| open == url)
        {
            left.push(url.to_owned());
        }
        let mut body = format!(
            "<p>The task worktree and branch were removed without merging them.</p><p>To pick it up again, open the task's record and press Start again. The work is kept at <code>{}</code>. That ref keeps tracked changes and new non-ignored files, but not ignored files; any ignored files were removed with the worktree.</p>",
            escape_html(kept_ref)
        );
        for url in &left {
            let HostWords { host, request, .. } = HostWords::of_request(url);
            body.push_str(&format!(
                "<p>The {request} and its branch were left on {host} as they are. If the {request} is still open there and you do not want it, close it and delete the branch.</p>{}",
                address_html(url)
            ));
        }
        self.settle_done(task_id, "Discarded", "the user chose Discard", body)
            .await
    }

    pub(crate) async fn settle_done(
        &self,
        task_id: TaskId,
        receipt_kind: &str,
        reason: &str,
        body: String,
    ) -> Result<(), AssistantToolError> {
        let task = read_store(&self.store, move |reader| {
            reader
                .task(task_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "task",
                    id: task_id.to_string(),
                })
        })
        .await?;
        if matches!(
            task.state,
            TaskState::Done | TaskState::Failed | TaskState::Cancelled
        ) {
            return Ok(());
        }
        self.store
            .writer()
            .settle_task(
                task_id,
                TaskState::Done,
                reason.to_owned(),
                format!("{receipt_kind}: {}", task.title),
                body,
            )
            .await
            .map_err(map_store_error)?;
        Ok(())
    }

    pub(crate) async fn ensure_waiting(&self, task_id: TaskId) -> Result<Task, AssistantToolError> {
        let task = self.current_task(task_id).await?;
        match task.state {
            TaskState::Waiting => Ok(task),
            TaskState::Running => {
                let transitioned = self
                    .store
                    .writer()
                    .transition_task(
                        task_id,
                        TaskState::Waiting,
                        Some("the work is ready for a merge decision".to_owned()),
                    )
                    .await;
                match transitioned {
                    Ok(task) => Ok(task),
                    Err(error) => {
                        let current = self.current_task(task_id).await?;
                        if current.state == TaskState::Waiting {
                            Ok(current)
                        } else {
                            Err(map_store_error(error))
                        }
                    }
                }
            }
            state => Err(AssistantToolError::Refused(format!(
                "task {task_id} is {state} and cannot wait for a merge decision"
            ))),
        }
    }

    async fn current_task(&self, task_id: TaskId) -> Result<Task, AssistantToolError> {
        read_store(&self.store, move |reader| {
            reader
                .task(task_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "task",
                    id: task_id.to_string(),
                })
        })
        .await
    }

    pub(crate) async fn state(&self, task_id: TaskId) -> Result<LocalState, AssistantToolError> {
        read_store(&self.store, move |reader| {
            let task = reader
                .task(task_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "task",
                    id: task_id.to_string(),
                })?;
            let project = reader.project(task.project_id)?.ok_or_else(|| {
                crewdeck_store::Error::NotFound {
                    kind: "project",
                    id: task.project_id.to_string(),
                }
            })?;
            Ok(LocalState {
                task,
                project,
                sessions: reader.sessions(task_id)?,
                cards: reader.cards(task_id)?,
                events: reader.events(task_id)?,
                model_identities: reader.session_model_identities(task_id)?,
            })
        })
        .await
    }

    async fn card_state(
        &self,
        card_id: CardId,
    ) -> Result<Option<(Card, LocalState)>, AssistantToolError> {
        read_store(&self.store, move |reader| {
            let Some(card) = reader.card(card_id)? else {
                return Ok(None);
            };
            let task_id = card.task_id;
            let task = reader
                .task(task_id)?
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "task",
                    id: task_id.to_string(),
                })?;
            let project = reader.project(task.project_id)?.ok_or_else(|| {
                crewdeck_store::Error::NotFound {
                    kind: "project",
                    id: task.project_id.to_string(),
                }
            })?;
            Ok(Some((
                card,
                LocalState {
                    task,
                    project,
                    sessions: reader.sessions(task_id)?,
                    cards: reader.cards(task_id)?,
                    events: reader.events(task_id)?,
                    model_identities: reader.session_model_identities(task_id)?,
                },
            )))
        })
        .await
    }

    pub(crate) fn git(&self, project: &Project) -> Git {
        Git::new(
            project.repo_path.clone(),
            self.crew.worktrees_dir().to_path_buf(),
        )
    }
}

pub(crate) async fn clean_up_unasked(
    git: &Git,
    task_id: TaskId,
    head: &str,
) -> crewdeck_git::Result<LandedCleanup> {
    git.validate_discard(task_id, head).await?;
    let has_only_ignored_files = match git.open_worktree(task_id).await {
        Ok(worktree) => {
            git.inspect(&worktree).await?.dirty_files.is_empty()
                && git.has_ignored_files(&worktree.path).await?
        }
        Err(crewdeck_git::Error::NotFound(_)) => false,
        Err(error) => return Err(error),
    };
    if has_only_ignored_files {
        git.keep(task_id, head).await?;
    } else {
        git.discard_task(task_id, head, DiscardUncommitted::No)
            .await?;
    }
    Ok(LandedCleanup {
        worktree_kept_for_ignored_files: has_only_ignored_files,
    })
}

fn refusal_aftermath(error: &crewdeck_git::Error) -> RefusalAftermath {
    if matches!(error, crewdeck_git::Error::PartialCleanupHeadMoved { .. }) {
        RefusalAftermath::WorktreeAlreadyRemoved
    } else {
        RefusalAftermath::Unchanged
    }
}

pub(crate) async fn forget_second_target(git: &Git, task_id: TaskId) {
    if let Err(error) = git.forget_second_target(task_id).await {
        tracing::warn!(%error, %task_id, "removing the commits prepared for a second target failed");
    }
}

pub(crate) fn review_html_at(state: &LocalState, head: &str) -> Option<String> {
    verified_review_at(
        &state.events,
        &state.sessions,
        &state.model_identities,
        head,
    )
    .map(|(reviewer, review)| review.summary_html(reviewer.agent))
}

fn local_merge_details(record: &LocalMergeCard) -> LocalMergeDetails {
    LocalMergeDetails {
        branch: record.branch.clone(),
        base: record.base.clone(),
        head: record.head.clone(),
    }
}

fn local_merge_cards(events: &[TaskEvent]) -> Vec<LocalMergeCard> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::LocalMergeCardPosted {
                card_id,
                branch,
                base,
                base_head,
                head,
            } => Some(LocalMergeCard {
                card_id: *card_id,
                posted_seq: event.seq,
                branch: branch.clone(),
                base: base.clone(),
                base_head: base_head.clone(),
                head: head.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn pull_request_branches(
    events: &[TaskEvent],
    card_id: CardId,
) -> Option<(String, String, String)> {
    let branch = events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened { branch, .. } => Some(branch.clone()),
        _ => None,
    })?;
    let (head, base) = events
        .iter()
        .find_map(|event| match event.kind.on_any_target() {
            TaskEventKind::PullRequestMergeCardPosted {
                card_id: posted,
                task_head,
                base,
                ..
            } if *posted == card_id => task_head.clone().zip(base.clone()),
            _ => None,
        })?;
    Some((branch, head, base))
}

fn local_discarded_kept_ref(events: &[TaskEvent], card_id: CardId) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::LocalDiscarded {
            card_id: event_card,
            kept_ref,
            ..
        } if *event_card == card_id => Some(kept_ref.clone()),
        _ => None,
    })
}

pub(crate) fn latest_local_merged_head(events: &[TaskEvent]) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::LocalMerged { head, .. } => Some(head.clone()),
        _ => None,
    })
}

fn has_local_merged(events: &[TaskEvent], card_id: CardId) -> bool {
    events.iter().any(|event| {
        matches!(
            &event.kind,
            TaskEventKind::LocalMerged { card_id: event_card, .. } if *event_card == card_id
        )
    })
}

fn has_local_refusal(events: &[TaskEvent], card_id: CardId) -> bool {
    local_refusal_reason(events, card_id).is_some()
}

pub(crate) fn answered_without_outcome(state: &LocalState) -> Option<CardId> {
    local_merge_cards(&state.events)
        .into_iter()
        .rev()
        .filter(|record| !has_local_outcome(&state.events, record.card_id))
        .find(|record| {
            state.cards.iter().any(|card| {
                card.id == record.card_id
                    && matches!(decision_answer(card), Some(LAND_OPTION | DISCARD_OPTION))
            })
        })
        .map(|record| record.card_id)
}

pub(crate) fn local_refusal_reason(events: &[TaskEvent], card_id: CardId) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::LocalMergeRefused {
            card_id: refused,
            reason,
            ..
        } if *refused == card_id => Some(reason.clone()),
        _ => None,
    })
}

fn has_local_outcome(events: &[TaskEvent], card_id: CardId) -> bool {
    has_local_merged(events, card_id)
        || has_local_refusal(events, card_id)
        || events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::LocalDiscarded { card_id: event_card, .. } if *event_card == card_id
            )
        })
}

pub(crate) fn is_open_decision(card: &Card) -> bool {
    matches!(
        &card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: None,
            ..
        }
    )
}

pub(crate) fn open_local_merge_card(
    cards: &[Card],
    events: &[TaskEvent],
) -> Option<(Card, LocalMergeCard)> {
    local_merge_cards(events)
        .into_iter()
        .rev()
        .find_map(|record| {
            cards
                .iter()
                .find(|card| card.id == record.card_id && is_open_decision(card))
                .map(|card| (card.clone(), record))
        })
}

fn offers_land(card: &Card) -> bool {
    matches!(
        &card.shape,
        CardShape::Decision { options, .. } if options.iter().any(|option| option.id == LAND_OPTION)
    )
}

fn withdrawn_after(events: &[TaskEvent], card_id: CardId, merged_seq: i64) -> bool {
    events.iter().any(|event| {
        event.seq > merged_seq
            && matches!(
                &event.kind,
                TaskEventKind::DecisionExpired { card_id: expired, reason }
                    if *expired == card_id && reason == TARGET_MOVED_REASON
            )
    })
}

async fn branch_contains_target(git: &Git, record: &LocalMergeCard) -> crewdeck_git::Result<bool> {
    match git.base_head(&record.base).await? {
        Some(base_head) => git.base_contains(&record.branch, &base_head).await,
        None => Ok(false),
    }
}

pub(crate) fn unfinished_tasks(
    reader: &Reader,
    project_id: ProjectId,
) -> crewdeck_store::Result<Vec<Task>> {
    Ok(reader
        .tasks(project_id)?
        .into_iter()
        .filter(|task| !is_finished(task.state))
        .collect())
}

pub(crate) fn decision_answer(card: &Card) -> Option<&str> {
    match &card.shape {
        CardShape::Decision {
            answer: Some(answer),
            ..
        } => Some(answer),
        _ => None,
    }
}

fn merge_card_shape(rebase_needed: bool) -> CardShape {
    let mut options = Vec::new();
    if !rebase_needed {
        options.push(DecisionOption {
            id: LAND_OPTION.to_owned(),
            label: "Land".to_owned(),
            recommended: true,
        });
    }
    options.push(DecisionOption {
        id: DISCARD_OPTION.to_owned(),
        label: "Discard".to_owned(),
        recommended: false,
    });
    CardShape::Decision {
        options,
        answer: None,
        expired_at_ms: None,
    }
}

fn merge_card_body(
    base: &str,
    branch: &str,
    head: &str,
    summary: &crewdeck_git::ChangeSummary,
    rebase_needed: bool,
    review_html: Option<&str>,
    checks_html: &str,
) -> String {
    let commit_count = summary.subjects.len();
    let file_count = summary.files.len();
    let mut subjects = summary
        .subjects
        .iter()
        .take(MAX_LISTED_COMMITS)
        .map(|subject| format!("<li>{}</li>", escape_html(subject)))
        .collect::<Vec<_>>()
        .join("");
    if commit_count > MAX_LISTED_COMMITS {
        subjects.push_str(&format!(
            "<li>and {} more</li>",
            commit_count - MAX_LISTED_COMMITS
        ));
    }
    let short_head = head.chars().take(SHORT_HEAD_CHARS).collect::<String>();
    let (reason, choices) = if rebase_needed {
        (format!(
            "<p>The crewmate finished this work on its own branch, but landing it would not be a fast-forward onto <code>{}</code>. Rebase onto {} to land this; Discard is still available.</p>",
            escape_html(base),
            escape_html(base),
        ), "Discarding removes the task branch and worktree without merging. The committed work stays recoverable from a kept ref; discard also keeps tracked changes and new non-ignored files. Ignored files are never copied to the kept ref and are removed with the worktree.".to_owned())
    } else {
        (
            String::new(),
            format!(
                "The crewmate finished this work on its own branch. Landing fast-forwards <code>{}</code> on this machine and removes the task branch and worktree. Discarding removes them without merging. Either way the committed work stays recoverable from a kept ref; discard also keeps tracked changes and new non-ignored files. Ignored files are never copied to the kept ref and are removed with the worktree on either choice.",
                escape_html(base),
            ),
        )
    };
    let review = review_html.unwrap_or_default();
    format!(
        "{reason}{review}{checks_html}<p>What changed: {} {} touching {} {}.</p><ul>{}</ul><p class=\"faint\">branch <code>{}</code> · +{} -{} · head <code>{}</code></p><p>{choices}</p>",
        commit_count,
        plural(commit_count, "commit", "commits"),
        file_count,
        plural(file_count, "file", "files"),
        subjects,
        escape_html(branch),
        summary.insertions,
        summary.deletions,
        escape_html(&short_head),
    )
}

fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

pub(crate) fn dirty_file_list(files: &[DirtyFile]) -> String {
    let mut shown = files
        .iter()
        .take(MAX_LISTED_DIRTY_FILES)
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    if files.len() > MAX_LISTED_DIRTY_FILES {
        shown.push(format!("and {} more", files.len() - MAX_LISTED_DIRTY_FILES));
    }
    shown.join(", ")
}

pub(crate) fn map_git_error(error: &crewdeck_git::Error) -> AssistantToolError {
    if is_internal_git_error(error) {
        AssistantToolError::Internal(error_chain(error))
    } else {
        AssistantToolError::Refused(error_chain(error))
    }
}
