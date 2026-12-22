use std::ffi::OsString;
use std::sync::Arc;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CrewSupervisor, error_chain};
use crewdeck_forge::{Forge, MergeCardOutcome, MergeOutcome};
use crewdeck_git::{DirtyFile, DiscardUncommitted};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, Store};
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, FinishMode, Task, TaskEvent, TaskEventKind, TaskId,
    TaskState,
};
use tokio::sync::{Mutex, MutexGuard, watch};

use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::finish::{
    LocalFinish, LocalMergeAnswer, LocalState, answered_without_outcome, decision_answer,
    is_open_decision, latest_local_merged_head, local_refusal_reason, map_git_error,
    open_local_merge_card, review_html_at,
};

pub(crate) enum PreparePullRequest {
    NotUsed,
    Waiting {
        task: Task,
        card: Box<Card>,
        posted: bool,
        problem: Option<String>,
    },
    DirtyWorktree {
        files: Vec<DirtyFile>,
    },
    Finished {
        task: Task,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullRequestAnswer {
    NotPullRequest,
    Merged { url: String },
    Discarded { url: String },
    CheckedAgain,
    Refused { reason: String },
}

pub(crate) struct PullRequestFinish<C: AgentRuntime> {
    store: Arc<Store>,
    crew: CrewSupervisor<C>,
    gh_search_path: Option<OsString>,
    turn: Mutex<()>,
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime,
{
    pub(crate) fn new(
        store: Arc<Store>,
        crew: CrewSupervisor<C>,
        gh_search_path: Option<OsString>,
    ) -> Self {
        Self {
            store,
            crew,
            gh_search_path,
            turn: Mutex::new(()),
        }
    }
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) async fn prepare_done(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        let _turn = self.turn().await;
        let local = self.local();
        let state = local.state(task_id).await?;
        if !uses_pull_request(&state) {
            return Ok(PreparePullRequest::NotUsed);
        }
        let forge = self.forge().await;
        let opened = has_pull_request(&state.events);
        let head = if opened && merged_head(&state.events).is_some() {
            None
        } else {
            let git = local.git(&state.project);
            let worktree = match git.open_worktree(task_id).await {
                Ok(worktree) => worktree,
                Err(crewdeck_git::Error::NotFound(_)) if !opened => {
                    return Ok(PreparePullRequest::NotUsed);
                }
                Err(error) => return Err(map_git_error(&error)),
            };
            let inspection = git
                .inspect(&worktree)
                .await
                .map_err(|error| map_git_error(&error))?;
            if !opened && (inspection.landed || inspection.ahead_of_base == 0) {
                return Ok(PreparePullRequest::NotUsed);
            }
            if !inspection.dirty_files.is_empty() {
                return Ok(PreparePullRequest::DirtyWorktree {
                    files: inspection.dirty_files,
                });
            }
            if state.project.care == CareLevel::Default
                && review_html_at(&state, &inspection.head).is_none()
            {
                return Err(AssistantToolError::Refused(format!(
                    "a review is needed for head {} before crewdeck can push it and open a pull request; call settle_task with outcome done again so the review can run",
                    inspection.head
                )));
            }
            Some(inspection.head)
        };
        if let Some(head) = head {
            forge
                .open_pr(task_id, &head)
                .await
                .map_err(|error| not_opened(&error))?;
        }
        match forge
            .merge_card(task_id, action)
            .await
            .map_err(|error| map_forge_error(&error))?
        {
            MergeCardOutcome::Waiting {
                card,
                posted,
                problem,
            } => {
                crewdeck_types::crash_point("assistant.settle.after-card");
                let task = local.ensure_waiting(task_id).await?;
                Ok(PreparePullRequest::Waiting {
                    task,
                    card: Box::new(card),
                    posted,
                    problem,
                })
            }
            MergeCardOutcome::Merged { url, head } => {
                self.finish_merged(task_id, &url, &head).await?;
                self.finished(task_id).await
            }
            MergeCardOutcome::Answered(card) => match self.carry_out(&forge, card.id).await? {
                PullRequestAnswer::Merged { .. } | PullRequestAnswer::Discarded { .. } => {
                    self.finished(task_id).await
                }
                PullRequestAnswer::Refused { reason } => Err(AssistantToolError::Refused(format!(
                    "the user already answered pull request card {}, but crewdeck could not do it: {reason}",
                    card.id
                ))),
                PullRequestAnswer::CheckedAgain | PullRequestAnswer::NotPullRequest => {
                    Err(AssistantToolError::Refused(format!(
                        "pull request card {} was answered and a new card is shown",
                        card.id
                    )))
                }
            },
        }
    }

    pub(crate) async fn answer_card(
        &self,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let _turn = self.turn().await;
        let forge = Forge::new(
            Arc::clone(&self.store),
            self.crew.worktrees_dir().to_path_buf(),
        );
        if !forge
            .is_merge_card(card_id)
            .await
            .map_err(|error| map_forge_error(&error))?
        {
            return Ok(PullRequestAnswer::NotPullRequest);
        }
        let forge = self.forge().await;
        self.carry_out(&forge, card_id).await
    }

    pub(crate) async fn watch(&self, every: std::time::Duration, mut stop: watch::Receiver<bool>) {
        let mut ticks = tokio::time::interval(every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                _ = ticks.tick() => {}
            }
            tokio::select! {
                _ = stop.changed() => return,
                () = self.refresh_open_cards() => {}
            }
        }
    }

    async fn refresh_open_cards(&self) {
        let waiting = read_store(&self.store, |reader| {
            let mut waiting = Vec::new();
            for project in reader.projects()? {
                for task in reader.tasks(project.id)? {
                    if is_finished(task.state) {
                        continue;
                    }
                    let events = reader.events(task.id)?;
                    let cards = reader.cards(task.id)?;
                    if has_open_merge_card(&events, &cards) {
                        waiting.push(task.id);
                    }
                }
            }
            Ok(waiting)
        })
        .await;
        let waiting = match waiting {
            Ok(waiting) => waiting,
            Err(error) => {
                tracing::warn!(?error, "listing open pull request cards failed");
                return;
            }
        };
        if waiting.is_empty() {
            return;
        }
        let forge = self.forge().await;
        for task_id in waiting {
            if let Err(error) = self.refresh(&forge, task_id).await {
                tracing::warn!(?error, %task_id, "refreshing a pull request card failed");
            }
        }
    }

    async fn refresh(&self, forge: &Forge, task_id: TaskId) -> Result<(), AssistantToolError> {
        let _turn = self.turn().await;
        if let Some(MergeCardOutcome::Merged { url, head }) = forge
            .refresh(task_id)
            .await
            .map_err(|error| map_forge_error(&error))?
        {
            self.finish_merged(task_id, &url, &head).await?;
        }
        Ok(())
    }

    async fn carry_out(
        &self,
        forge: &Forge,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let task_id = self.card_task(card_id).await?;
        let outcome = forge
            .merge_answered(card_id)
            .await
            .map_err(|error| map_forge_error(&error))?;
        match outcome {
            MergeOutcome::Merged { url, head } => {
                self.finish_merged(task_id, &url, &head).await?;
                Ok(PullRequestAnswer::Merged { url })
            }
            MergeOutcome::Discard { url } => self.discard(forge, card_id, &url).await,
            MergeOutcome::CheckedAgain => Ok(PullRequestAnswer::CheckedAgain),
            MergeOutcome::Refused { reason } | MergeOutcome::Unclear { reason } => {
                self.note_not_merged(task_id, &reason).await?;
                Ok(PullRequestAnswer::Refused { reason })
            }
        }
    }

    async fn discard(
        &self,
        forge: &Forge,
        card_id: CardId,
        url: &str,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let local = self.local();
        let task_id = self.card_task(card_id).await?;
        match local.discard_pull_request_task(card_id, url).await? {
            LocalMergeAnswer::Discarded | LocalMergeAnswer::Landed => {
                Ok(PullRequestAnswer::Discarded {
                    url: url.to_owned(),
                })
            }
            LocalMergeAnswer::Refused | LocalMergeAnswer::NotLocal => {
                let state = local.state(task_id).await?;
                let reason = local_refusal_reason(&state.events, card_id)
                    .unwrap_or_else(|| "it was not carried out".to_owned());
                if let MergeCardOutcome::Merged { url, head } = forge
                    .merge_card(task_id, None)
                    .await
                    .map_err(|error| map_forge_error(&error))?
                {
                    self.finish_merged(task_id, &url, &head).await?;
                    return Ok(PullRequestAnswer::Merged { url });
                }
                Ok(PullRequestAnswer::Refused { reason })
            }
        }
    }

    async fn finish_merged(
        &self,
        task_id: TaskId,
        url: &str,
        head: &str,
    ) -> Result<(), AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        if is_finished(state.task.state) {
            return Ok(());
        }
        let git = local.git(&state.project);
        self.check_clean(&git, task_id, head).await?;
        local.close_crew(&state.sessions).await?;
        git.keep(task_id, head)
            .await
            .map_err(|error| cleanup_failed(&error))?;
        git.discard_task(task_id, head, DiscardUncommitted::No)
            .await
            .map_err(|error| cleanup_failed(&error))?;
        crewdeck_types::crash_point("assistant.pull-request.after-cleanup");
        let url = escape_html(url);
        let kept = escape_html(&crewdeck_git::Git::kept_ref(task_id));
        let body = format!(
            "<p>The pull request is merged on GitHub: <a href=\"{url}\">{url}</a></p><p>The task worktree and branch on this computer were cleaned up. Your own checkout was not changed; pull to get the merged work.</p><p>The task's commits are also kept at <code>{kept}</code>. The branch on GitHub was not deleted by crewdeck.</p>"
        );
        local
            .settle_done(task_id, "Merged", "the pull request was merged", body)
            .await
    }

    async fn check_clean(
        &self,
        git: &crewdeck_git::Git,
        task_id: TaskId,
        head: &str,
    ) -> Result<(), AssistantToolError> {
        git.validate_discard(task_id, head)
            .await
            .map_err(|error| cleanup_failed(&error))?;
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(()),
            Err(error) => return Err(cleanup_failed(&error)),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| cleanup_failed(&error))?;
        if inspection.dirty_files.is_empty() {
            return Ok(());
        }
        Err(cleanup_failed(&crewdeck_git::Error::WorktreeDirty {
            task_id,
            files: inspection.dirty_files,
        }))
    }

    async fn note_not_merged(
        &self,
        task_id: TaskId,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let title = format!("Not merged: {}", state.task.title);
        let body = format!("<p>{}</p>", escape_html(reason));
        if !is_finished(state.task.state)
            && !state
                .cards
                .iter()
                .any(|card| card.title == title && card.body_html == body)
        {
            self.store
                .writer()
                .emit_card_without_resume(task_id, title, body, CardShape::Note)
                .await
                .map_err(map_store_error)?;
        }
        Ok(())
    }

    async fn finished(&self, task_id: TaskId) -> Result<PreparePullRequest, AssistantToolError> {
        Ok(PreparePullRequest::Finished {
            task: self.local().state(task_id).await?.task,
        })
    }

    async fn card_task(&self, card_id: CardId) -> Result<TaskId, AssistantToolError> {
        read_store(&self.store, move |reader| {
            reader
                .card(card_id)?
                .map(|card| card.task_id)
                .ok_or_else(|| crewdeck_store::Error::NotFound {
                    kind: "card",
                    id: card_id.to_string(),
                })
        })
        .await
    }

    async fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    fn local(&self) -> LocalFinish<C> {
        LocalFinish::new(Arc::clone(&self.store), self.crew.clone())
    }

    async fn forge(&self) -> Forge {
        let forge = Forge::new(
            Arc::clone(&self.store),
            self.crew.worktrees_dir().to_path_buf(),
        );
        let path = match &self.gh_search_path {
            Some(path) => Some(path.clone()),
            None => crewdeck_acp::command_search_path("gh").await,
        };
        match path {
            Some(path) => forge.with_gh_search_path(path),
            None => forge,
        }
    }
}

fn uses_pull_request(state: &LocalState) -> bool {
    if open_local_merge_card(&state.cards, &state.events).is_some()
        || answered_without_outcome(state).is_some()
        || latest_local_merged_head(&state.events).is_some()
        || state.task.state == TaskState::Done
    {
        return false;
    }
    has_pull_request(&state.events) || state.project.finish_mode == FinishMode::PullRequest
}

fn has_pull_request(events: &[TaskEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event.kind, TaskEventKind::PullRequestOpened { .. }))
}

fn merged_head(events: &[TaskEvent]) -> Option<&str> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMerged { head, .. } => Some(head.as_str()),
        _ => None,
    })
}

fn has_open_merge_card(events: &[TaskEvent], cards: &[Card]) -> bool {
    events.iter().any(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted { card_id, .. } => cards.iter().any(|card| {
            card.id == *card_id && is_open_decision(card) && decision_answer(card).is_none()
        }),
        _ => false,
    })
}

fn cleanup_failed(error: &crewdeck_git::Error) -> AssistantToolError {
    AssistantToolError::Internal(format!(
        "the pull request is merged on GitHub, but cleaning the task worktree on this computer was refused: {}",
        error_chain(error)
    ))
}

fn not_opened(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(format!(
        "the pull request is not ready, and the task stays open: {error} If only the user can fix this, tell them with post_card what to do; call settle_task with outcome done again after it is fixed"
    ))
}

fn map_forge_error(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(error.to_string())
}
