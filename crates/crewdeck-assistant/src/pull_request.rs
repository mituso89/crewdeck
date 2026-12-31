mod batch;
mod second;

pub(crate) use batch::{BatchPress, Look};
pub(crate) use second::SecondReview;
use second::{SecondRefresh, first_pull_request, is_in_second_stage};

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::sync::{Arc, Mutex as StdMutex};

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CrewSupervisor, error_chain};
use crewdeck_forge::{
    Ending, EndingKind, Forge, HostWords, MergeCardOutcome, MergeOutcome, address_html,
};
use crewdeck_git::{DirtyFile, DiscardUncommitted, Git};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, Store};
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardId, CardShape, CareLevel, FinishMode, Keys, ProjectId, Task,
    TaskEvent, TaskEventKind, TaskId, TaskState, unsettled_move,
};
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::finish::{
    ChecksOutcome, LandedCleanup, LocalFinish, LocalMergeAnswer, LocalState,
    answered_without_outcome, clean_up_unasked, decision_answer, forget_second_target,
    is_open_decision, latest_local_merged_head, local_refusal_reason, map_git_error,
    open_local_merge_card, review_html_at,
};
use crate::on_heap;
use crate::prompt::ENDED_GUIDANCE;

pub(crate) enum PreparePullRequest {
    NotUsed,
    Waiting {
        task: Task,
        card: Box<Card>,
        posted: bool,
        problem: Option<String>,
        host: &'static str,
        second_target: Option<String>,
    },
    Held {
        task: Task,
        card: Box<Card>,
        posted: bool,
        reason: String,
    },
    DirtyWorktree {
        files: Vec<DirtyFile>,
    },
    Finished {
        task: Task,
    },
    SecondChecks(ChecksOutcome),
    SecondReview(Box<SecondReview>),
    WithTester {
        task: Task,
        card: Box<Card>,
        posted: bool,
        target: String,
    },
    Untested {
        task: Task,
        card: Box<Card>,
        posted: bool,
        target: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullRequestAnswer {
    NotPullRequest,
    Finished(Ending),
    Held { reason: String },
    Discarded { url: String },
    CheckedAgain { ready_to_push: bool },
    Refused { reason: String },
    SecondRefused { reason: String },
    SecondConflict { guidance: String },
    WithTester { target: String },
    TesterConfirmed,
    TesterProblem { target: String },
    WithoutTester,
    OpenForTester { target: String },
}

enum EndedFinish {
    StillOpen,
    Finished(Ending),
    Held {
        card: Box<Card>,
        posted: bool,
        reason: String,
    },
}

pub(crate) struct PullRequestFinish<C: AgentRuntime> {
    store: Arc<Store>,
    crew: CrewSupervisor<C>,
    gh_search_path: Option<OsString>,
    keys: Keys,
    turn: Mutex<()>,
    carried: StdMutex<HashSet<Uuid>>,
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime,
{
    pub(crate) fn new(
        store: Arc<Store>,
        crew: CrewSupervisor<C>,
        gh_search_path: Option<OsString>,
        keys: Keys,
    ) -> Self {
        Self {
            store,
            crew,
            gh_search_path,
            keys,
            turn: Mutex::new(()),
            carried: StdMutex::default(),
        }
    }
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) async fn resume_discard(
        &self,
        task_id: TaskId,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let _turn = self.turn().await;
        self.finish_answered_discard(task_id).await
    }

    async fn finish_answered_discard(
        &self,
        task_id: TaskId,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        if is_finished(self.local().state(task_id).await?.task.state) {
            return Ok(None);
        }
        let forge = self.store_forge();
        let mut unfinished = None;
        for forge in [forge.on_second_target(), forge] {
            if unfinished.is_none() {
                unfinished = forge
                    .unfinished_discard(task_id)
                    .await
                    .map_err(|error| map_forge_error(&error))?;
            }
        }
        let Some(card_id) = unfinished else {
            return Ok(None);
        };
        let forge = self.forge().await;
        match on_heap(|| self.carry_out(&forge, card_id)).await? {
            PullRequestAnswer::Held { .. } => {
                let ended = on_heap(|| self.finish_ended(&forge, task_id, None)).await?;
                self.settled(task_id, ended).await
            }
            answer => self.after_answer(task_id, card_id, answer).await,
        }
        .map(Some)
    }

    pub(crate) async fn settle_ended(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let _turn = self.turn().await;
        let state = self.local().state(task_id).await?;
        if is_finished(state.task.state)
            || unsettled_move(&state.events).is_some()
            || !has_opened_pull_request(&state)
        {
            return Ok(None);
        }
        let forge = self.forge().await;
        match on_heap(|| self.finish_ended(&forge, task_id, action)).await? {
            EndedFinish::StillOpen => Ok(None),
            ended => self.settled(task_id, ended).await.map(Some),
        }
    }

    pub(crate) async fn prepare_done(
        &self,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        let _turn = self.turn().await;
        if let Some(resumed) = on_heap(|| self.finish_answered_discard(task_id)).await? {
            return Ok(resumed);
        }
        let local = self.local();
        let state = local.state(task_id).await?;
        if !uses_pull_request(&state) {
            return Ok(PreparePullRequest::NotUsed);
        }
        let opened = has_pull_request(&state.events);
        let forge = self.forge().await;
        if opened {
            match on_heap(|| self.finish_ended(&forge, task_id, action.clone())).await? {
                EndedFinish::StillOpen => {}
                ended => return self.settled(task_id, ended).await,
            }
        }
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
        if let Some(reason) = local.held_back_from_push(&state, &inspection).await? {
            return Err(AssistantToolError::Refused(reason));
        }
        let second = self
            .second_target(state.project.id, &inspection.base)
            .await?;
        let opened = match &second {
            Some(setting) => {
                let first = first_pull_request(setting);
                forge.open_first_pr(task_id, &inspection.head, &first).await
            }
            None => forge.open_pr(task_id, &inspection.head).await,
        }
        .map_err(|error| not_opened(&error))?;
        if second.is_some()
            && let Some(step) = on_heap(|| self.offer_second(&forge, task_id, true)).await?
        {
            return Ok(step);
        }
        self.mark_first_ready(&forge, task_id).await?;
        match forge
            .merge_card(task_id, action.clone())
            .await
            .map_err(|error| map_forge_error(&error))?
        {
            MergeCardOutcome::Waiting {
                card,
                posted,
                problem,
                ended: false,
            } => {
                crewdeck_types::crash_point("assistant.settle.after-card");
                let task = local.ensure_waiting(task_id).await?;
                Ok(PreparePullRequest::Waiting {
                    task,
                    card: Box::new(card),
                    posted,
                    problem,
                    host: opened.words.host,
                    second_target: None,
                })
            }
            MergeCardOutcome::Waiting { ended: true, .. } | MergeCardOutcome::Finish(_) => {
                let ended = on_heap(|| self.finish_ended(&forge, task_id, action)).await?;
                self.settled(task_id, ended).await
            }
            MergeCardOutcome::Answered(card) => {
                let answer = on_heap(|| self.carry_out(&forge, card.id)).await?;
                self.after_answer(task_id, card.id, answer).await
            }
        }
    }

    async fn after_answer(
        &self,
        task_id: TaskId,
        card_id: CardId,
        answer: PullRequestAnswer,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        match answer {
            PullRequestAnswer::Finished(_) | PullRequestAnswer::Discarded { .. } => {
                self.finished(task_id).await
            }
            PullRequestAnswer::Held { reason } => Err(AssistantToolError::Refused(format!(
                "{reason} {ENDED_GUIDANCE}"
            ))),
            PullRequestAnswer::Refused { reason }
            | PullRequestAnswer::SecondRefused { reason }
            | PullRequestAnswer::SecondConflict { guidance: reason } => {
                Err(AssistantToolError::Refused(format!(
                    "the user already answered pull request card {card_id}, but crewdeck could not do it: {reason}"
                )))
            }
            PullRequestAnswer::CheckedAgain { .. }
            | PullRequestAnswer::NotPullRequest
            | PullRequestAnswer::WithTester { .. }
            | PullRequestAnswer::TesterConfirmed
            | PullRequestAnswer::TesterProblem { .. }
            | PullRequestAnswer::WithoutTester
            | PullRequestAnswer::OpenForTester { .. } => Err(AssistantToolError::Refused(format!(
                "pull request card {card_id} was answered and a new card is shown"
            ))),
        }
    }

    pub(crate) async fn answer_card(
        &self,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let _turn = self.turn().await;
        let is_merge_card = self
            .store_forge()
            .is_merge_card(card_id)
            .await
            .map_err(|error| map_forge_error(&error))?;
        if !is_merge_card && !self.is_second_merge_card(card_id).await? {
            return self.answer_tester_card(card_id).await;
        }
        let forge = self.forge().await;
        on_heap(|| self.carry_out(&forge, card_id)).await
    }

    pub(crate) async fn refresh_open_cards(&self) -> BTreeSet<ProjectId> {
        let waiting = read_store(&self.store, |reader| {
            let mut waiting = Vec::new();
            let mut projects = BTreeSet::new();
            for project in reader.projects()? {
                if reader
                    .open_merge_batches(project.id)?
                    .iter()
                    .any(|batch| batch.finish_mode == FinishMode::PullRequest)
                {
                    projects.insert(project.id);
                }
                for task in reader.tasks(project.id)? {
                    if is_finished(task.state) {
                        continue;
                    }
                    let events = reader.events(task.id)?;
                    let cards = reader.cards(task.id)?;
                    if open_merge_card(&events, &cards).is_some()
                        || is_in_second_stage(&events, &cards, &reader.task_pull_requests(task.id)?)
                    {
                        waiting.push(task.id);
                        projects.insert(project.id);
                    }
                }
            }
            Ok((waiting, projects))
        })
        .await;
        let (waiting, projects) = match waiting {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(?error, "listing open pull request cards failed");
                return BTreeSet::new();
            }
        };
        if waiting.is_empty() {
            return projects;
        }
        let forge = self.forge().await;
        for task_id in waiting {
            if let Err(error) = self.refresh(&forge, task_id).await {
                tracing::warn!(?error, %task_id, "refreshing a pull request card failed");
            }
        }
        projects
    }

    pub(crate) async fn show_checks(&self, task_id: TaskId) -> Result<bool, AssistantToolError> {
        let forge = self.forge().await;
        on_heap(|| self.refresh(&forge, task_id)).await
    }

    async fn refresh(&self, forge: &Forge, task_id: TaskId) -> Result<bool, AssistantToolError> {
        let _turn = self.turn().await;
        if self.pressed_batch_card(task_id).await?.is_some() {
            return Ok(true);
        }
        let first = self.refresh_in_turn(forge, task_id).await?;
        let second = on_heap(|| self.refresh_second(forge, task_id, false)).await?;
        Ok(first || !matches!(second, SecondRefresh::NotShown))
    }

    async fn refresh_in_turn(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<bool, AssistantToolError> {
        let mut shown = refresh_card(forge, task_id).await?;
        if matches!(shown, Some(MergeCardOutcome::Waiting { ended: false, .. }))
            && self.start_missing_checks(task_id).await
        {
            shown = refresh_card(forge, task_id).await?;
        }
        if let Some(MergeCardOutcome::Finish(_)) = shown {
            self.finish_ended(forge, task_id, None).await?;
        }
        Ok(shown.is_some())
    }

    async fn start_missing_checks(&self, task_id: TaskId) -> bool {
        let local = self.local();
        on_heap(|| local.check_pushed_commit(task_id))
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(?error, %task_id, "starting the required checks of a pull request failed");
                false
            })
    }

    async fn carry_out(
        &self,
        forge: &Forge,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let card = self.card(card_id).await?;
        if self.is_second_merge_card(card_id).await? {
            return on_heap(|| self.carry_out_second(forge, &card)).await;
        }
        let task_id = card.task_id;
        let local = self.local();
        let has_checks = local
            .has_required_checks(&local.state(task_id).await?)
            .await?;
        let mut ready_to_push = false;
        if has_checks && decision_answer(&card) == Some(CHECK_AGAIN_OPTION) {
            let again = async {
                match self.finish_ended(forge, task_id, None).await? {
                    EndedFinish::StillOpen => {}
                    EndedFinish::Finished(ending) => {
                        return Ok(Some(PullRequestAnswer::Finished(ending)));
                    }
                    EndedFinish::Held { .. } => {
                        return Ok(Some(PullRequestAnswer::CheckedAgain {
                            ready_to_push: false,
                        }));
                    }
                }
                ready_to_push = local.check_pull_request_again(task_id).await?;
                Ok::<_, AssistantToolError>(None)
            };
            match on_heap(|| again).await {
                Ok(Some(ended)) => return Ok(ended),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(?error, %task_id, "running the required checks of a pull request again failed");
                }
            }
        }
        let outcome = forge
            .merge_answered(card_id)
            .await
            .map_err(|error| map_forge_error(&error))?;
        match outcome {
            MergeOutcome::Merged { .. } | MergeOutcome::Ended => {
                self.answer_ended(forge, task_id).await
            }
            MergeOutcome::Discard { url } => on_heap(|| self.discard(forge, &card, &url)).await,
            MergeOutcome::CheckedAgain => Ok(PullRequestAnswer::CheckedAgain { ready_to_push }),
            MergeOutcome::Refused { reason } => {
                let answer = self.note_unfinished(task_id, "Not merged", reason).await?;
                if has_checks
                    && let Err(error) = on_heap(|| self.refresh_in_turn(forge, task_id)).await
                {
                    tracing::warn!(?error, %task_id, "refreshing a pull request card failed");
                }
                Ok(answer)
            }
            MergeOutcome::MergedElsewhere { reason } => {
                let label = EndingKind::MergedAtAnotherCommit.label();
                self.note_unfinished(task_id, label, reason).await
            }
            MergeOutcome::Unclear { reason } => {
                self.note_unfinished(task_id, "Merge not confirmed", reason)
                    .await
            }
        }
    }

    async fn discard(
        &self,
        forge: &Forge,
        card: &Card,
        url: &str,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let local = self.local();
        let task_id = card.task_id;
        match on_heap(|| local.discard_pull_request_task(card.id, url)).await? {
            LocalMergeAnswer::Discarded
            | LocalMergeAnswer::Landed
            | LocalMergeAnswer::LandedTogether => Ok(PullRequestAnswer::Discarded {
                url: url.to_owned(),
            }),
            LocalMergeAnswer::Refused
            | LocalMergeAnswer::NotLocal
            | LocalMergeAnswer::Requests(_)
            | LocalMergeAnswer::RequestsPaused
            | LocalMergeAnswer::CheckedAgain { .. } => {
                let state = local.state(task_id).await?;
                let reason = local_refusal_reason(&state.events, card.id)
                    .unwrap_or_else(|| "it was not carried out".to_owned());
                match forge
                    .merge_card(task_id, None)
                    .await
                    .map_err(|error| map_forge_error(&error))?
                {
                    MergeCardOutcome::Waiting { ended: true, .. } | MergeCardOutcome::Finish(_) => {
                        self.answer_ended(forge, task_id).await
                    }
                    _ => Ok(PullRequestAnswer::Refused { reason }),
                }
            }
        }
    }

    async fn finish_ended(
        &self,
        forge: &Forge,
        task_id: TaskId,
        action: Option<AssistantAction>,
    ) -> Result<EndedFinish, AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        let mut ending = match self.ending(forge, task_id, None, &action).await? {
            Ok(ending) => ending,
            Err(unfinished) => return Ok(unfinished),
        };
        if is_finished(state.task.state) {
            return Ok(EndedFinish::Finished(ending));
        }
        local.close_crew(&state.sessions).await?;
        let fetch_failure = if ending.pressed {
            None
        } else {
            let fetched = self.crew.fetch_cloud_work(task_id).await;
            fetched.err().map(|error| error_chain(&error))
        };
        ending = match self.ending(forge, task_id, fetch_failure, &action).await? {
            Ok(ending) => ending,
            Err(unfinished) => return Ok(unfinished),
        };
        let git = local.git(&state.project);
        let cleanup = match clean_up(&git, task_id, &ending).await {
            Ok(cleanup) => cleanup,
            Err(error) => {
                let failure = Some(error_chain(&error));
                return match self.ending(forge, task_id, failure, &action).await? {
                    Ok(_) => Err(map_git_error(&error)),
                    Err(unfinished) => Ok(unfinished),
                };
            }
        };
        crewdeck_types::crash_point("assistant.pull-request.after-cleanup");
        forget_second_target(&git, task_id).await;
        local
            .settle_done(
                task_id,
                ending.label(),
                if ending.kind == EndingKind::Closed {
                    ending.words.closed_reason
                } else {
                    ending.words.merged_reason
                },
                receipt_body(&git, task_id, &ending, cleanup),
            )
            .await?;
        Ok(EndedFinish::Finished(ending))
    }

    async fn ending(
        &self,
        forge: &Forge,
        task_id: TaskId,
        cleanup_failure: Option<String>,
        action: &Option<AssistantAction>,
    ) -> Result<Result<Ending, EndedFinish>, AssistantToolError> {
        let outcome = forge
            .ended_card(task_id, cleanup_failure, action.clone())
            .await
            .map_err(|error| map_forge_error(&error))?;
        Ok(match outcome {
            None => Err(EndedFinish::StillOpen),
            Some(MergeCardOutcome::Finish(ending)) => Ok(ending),
            Some(MergeCardOutcome::Waiting {
                card,
                posted,
                problem,
                ..
            }) => Err(EndedFinish::Held {
                card: Box::new(card),
                posted,
                reason: problem.unwrap_or_default(),
            }),
            Some(MergeCardOutcome::Answered(_)) => {
                return Err(AssistantToolError::Refused(
                    "the user just answered the pull request card, and crewdeck is about to carry it out".to_owned(),
                ));
            }
        })
    }

    async fn settled(
        &self,
        task_id: TaskId,
        ended: EndedFinish,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        match ended {
            EndedFinish::Finished(_) => self.finished(task_id).await,
            EndedFinish::Held {
                card,
                posted,
                reason,
            } => Ok(PreparePullRequest::Held {
                task: self.local().ensure_waiting(task_id).await?,
                card,
                posted,
                reason,
            }),
            EndedFinish::StillOpen => {
                let HostWords { host, request, .. } = self.words(task_id).await?;
                Err(AssistantToolError::Refused(format!(
                    "the {request} was reopened on {host} just now; call settle_task with outcome done again"
                )))
            }
        }
    }

    async fn answer_ended(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        Ok(match self.finish_ended(forge, task_id, None).await? {
            EndedFinish::Finished(ending) => PullRequestAnswer::Finished(ending),
            EndedFinish::Held { reason, .. } => PullRequestAnswer::Held { reason },
            EndedFinish::StillOpen => {
                forge
                    .merge_card(task_id, None)
                    .await
                    .map_err(|error| map_forge_error(&error))?;
                let HostWords { host, request, .. } = self.words(task_id).await?;
                PullRequestAnswer::Refused {
                    reason: format!(
                        "The {request} is open on {host} again, so nothing was removed and the task stays open."
                    ),
                }
            }
        })
    }

    async fn note_unfinished(
        &self,
        task_id: TaskId,
        label: &str,
        reason: String,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        self.post_note(task_id, label, &reason).await?;
        Ok(PullRequestAnswer::Refused { reason })
    }

    async fn post_note(
        &self,
        task_id: TaskId,
        label: &str,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let title = format!("{label}: {}", state.task.title);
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

    async fn words(&self, task_id: TaskId) -> Result<HostWords, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        Ok(request_words(&state.events))
    }

    async fn card(&self, card_id: CardId) -> Result<Card, AssistantToolError> {
        read_store(&self.store, move |reader| {
            reader
                .card(card_id)?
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

    fn store_forge(&self) -> Forge {
        Forge::new(
            Arc::clone(&self.store),
            self.crew.worktrees_dir().to_path_buf(),
        )
        .with_keys(self.keys.clone())
    }

    async fn forge(&self) -> Forge {
        let forge = self.store_forge();
        let forge = match &self.gh_search_path {
            Some(path) => forge.with_gh_search_path(path),
            None => forge,
        };
        forge
            .with_found_gh(crewdeck_acp::command_search_path("gh"))
            .await
    }
}

async fn refresh_card(
    forge: &Forge,
    task_id: TaskId,
) -> Result<Option<MergeCardOutcome>, AssistantToolError> {
    forge
        .refresh(task_id)
        .await
        .map_err(|error| map_forge_error(&error))
}

pub(crate) fn uses_pull_request(state: &LocalState) -> bool {
    if open_local_merge_card(&state.cards, &state.events)
        .is_some_and(|(card, _)| !card.offers(CHECK_AGAIN_OPTION))
        || answered_without_outcome(state).is_some()
        || latest_local_merged_head(&state.events).is_some()
        || state.task.state == TaskState::Done
    {
        return false;
    }
    has_pull_request(&state.events) || state.project.finish_mode == FinishMode::PullRequest
}

pub(crate) fn has_opened_pull_request(state: &LocalState) -> bool {
    uses_pull_request(state) && has_pull_request(&state.events)
}

fn request_words(events: &[TaskEvent]) -> HostWords {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            TaskEventKind::PullRequestOpened { url, .. } => Some(HostWords::of_request(url)),
            _ => None,
        })
        .unwrap_or(HostWords::GITHUB)
}

pub(crate) fn has_pull_request(events: &[TaskEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event.kind, TaskEventKind::PullRequestOpened { .. }))
}

pub(crate) fn open_merge_card<'a>(events: &[TaskEvent], cards: &'a [Card]) -> Option<&'a Card> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted { card_id, .. } => cards
            .iter()
            .find(|card| card.id == *card_id && is_open_decision(card)),
        _ => None,
    })
}

async fn clean_up(
    git: &Git,
    task_id: TaskId,
    ending: &Ending,
) -> crewdeck_git::Result<LandedCleanup> {
    if ending.is_own_merge() {
        git.keep(task_id, &ending.head).await?;
    }
    if !ending.pressed {
        return clean_up_unasked(git, task_id, &ending.task_head).await;
    }
    git.discard_task(task_id, &ending.task_head, DiscardUncommitted::No)
        .await?;
    Ok(LandedCleanup {
        worktree_kept_for_ignored_files: false,
    })
}

fn receipt_body(git: &Git, task_id: TaskId, ending: &Ending, cleanup: LandedCleanup) -> String {
    let folder = if cleanup.worktree_kept_for_ignored_files {
        let path = git.worktrees().join(task_id.to_string());
        let path = escape_html(&path.display().to_string());
        let branch = escape_html(&Git::branch_name(task_id));
        format!(
            "The task worktree <code>{path}</code> and its branch were kept, because nobody was asked and the worktree holds ignored files that the kept ref does not have. When you no longer need those files, open a terminal in the project folder and run <code>git worktree remove \"{path}\"</code> and then <code>git branch -D {branch}</code>."
        )
    } else if ending.pressed {
        "The task worktree and branch on this computer were removed. Kept refs do not include ignored files; any present in the task worktree were removed with it.".to_owned()
    } else {
        "The task worktree and branch on this computer were removed. crewdeck found no ignored files in the worktree before removing it.".to_owned()
    };
    let checkout = if ending.kind == EndingKind::Closed {
        "Your own checkout was not changed."
    } else {
        "Your own checkout was not changed; pull to get the merged work."
    };
    format!(
        "<p>{}</p>{}<p>{folder}</p><p>{checkout}</p><p>The task's commits, up to <code>{}</code>, are kept at <code>{}</code>. The branch on {} was not deleted by crewdeck.</p>",
        escape_html(&ending.summary()),
        address_html(&ending.url),
        escape_html(&ending.task_head),
        escape_html(&Git::kept_ref(task_id)),
        ending.words.host,
    )
}

fn not_opened(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(format!(
        "the pull request is not ready, and the task stays open: {error} If only the user can fix this, tell them with post_card what to do; call settle_task with outcome done again after it is fixed"
    ))
}

fn map_forge_error(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(error.to_string())
}
