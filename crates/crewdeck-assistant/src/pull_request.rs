use std::ffi::OsString;
use std::sync::Arc;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CrewSupervisor, error_chain};
use crewdeck_forge::{Forge, MergeCardOutcome, MergeOutcome, address_html};
use crewdeck_git::{DirtyFile, DiscardUncommitted, Git};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{AssistantAction, PullRequestCardDetails, Store};
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, DecisionOption, FinishMode, Task, TaskEvent, TaskEventKind,
    TaskId, TaskState,
};
use tokio::sync::{Mutex, MutexGuard, watch};

use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::finish::{
    LocalFinish, LocalMergeAnswer, LocalState, answered_without_outcome, decision_answer,
    is_open_decision, latest_local_merged_head, local_refusal_reason, map_git_error,
    moved_actual_head, open_local_merge_card, review_html_at,
};
use crate::prompt::MERGED_GUIDANCE;

const FINISH_OPTION: &str = "finish";

pub(crate) enum PreparePullRequest {
    NotUsed,
    Waiting {
        task: Task,
        card: Box<Card>,
        posted: bool,
        problem: Option<String>,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullRequestAnswer {
    NotPullRequest,
    Merged {
        url: String,
        newer_head: Option<String>,
    },
    Held {
        reason: String,
    },
    Discarded {
        url: String,
    },
    CheckedAgain,
    Refused {
        reason: String,
    },
}

enum MergedFinish {
    Finished {
        newer_head: Option<String>,
    },
    Held {
        card: Box<Card>,
        posted: bool,
        reason: String,
    },
}

struct LocalWork {
    head: String,
    blocked: Option<String>,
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
        if let Some((url, head)) = merged_pull_request(&state.events) {
            return self.settle_merged(task_id, &url, &head, action).await;
        }
        let opened = has_pull_request(&state.events);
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
        let forge = self.forge().await;
        forge
            .open_pr(task_id, &inspection.head)
            .await
            .map_err(|error| not_opened(&error))?;
        match forge
            .merge_card(task_id, action.clone())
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
                self.settle_merged(task_id, &url, &head, action).await
            }
            MergeCardOutcome::Answered(card) => match self.carry_out(&forge, card.id).await? {
                PullRequestAnswer::Merged { .. } | PullRequestAnswer::Discarded { .. } => {
                    self.finished(task_id).await
                }
                PullRequestAnswer::Held { reason } => Err(AssistantToolError::Refused(format!(
                    "{reason} {MERGED_GUIDANCE}"
                ))),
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
                    if open_merge_card(&events, &cards).is_some() {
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
        let state = self.local().state(task_id).await?;
        let merged = match merged_pull_request(&state.events) {
            Some(merged) => Some(merged),
            None => match forge
                .refresh(task_id)
                .await
                .map_err(|error| map_forge_error(&error))?
            {
                Some(MergeCardOutcome::Merged { url, head }) => Some((url, head)),
                _ => None,
            },
        };
        if let Some((url, head)) = merged {
            self.finish_merged(task_id, &url, &head, None).await?;
        }
        Ok(())
    }

    async fn carry_out(
        &self,
        forge: &Forge,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let card = self.card(card_id).await?;
        let task_id = card.task_id;
        if decision_answer(&card) == Some(FINISH_OPTION) {
            let state = self.local().state(task_id).await?;
            let (url, head) = merged_pull_request(&state.events).ok_or_else(|| {
                AssistantToolError::Internal(format!(
                    "card {card_id} finishes a merged pull request, but no merge is recorded"
                ))
            })?;
            return self.answer_merged(task_id, url, &head).await;
        }
        let outcome = forge
            .merge_answered(card_id)
            .await
            .map_err(|error| map_forge_error(&error))?;
        match outcome {
            MergeOutcome::Merged { url, head } => self.answer_merged(task_id, url, &head).await,
            MergeOutcome::Discard { url } => self.discard(forge, &card, &url).await,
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
        card: &Card,
        url: &str,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let local = self.local();
        let task_id = card.task_id;
        match local.discard_pull_request_task(card.id, url).await? {
            LocalMergeAnswer::Discarded | LocalMergeAnswer::Landed => {
                Ok(PullRequestAnswer::Discarded {
                    url: url.to_owned(),
                })
            }
            LocalMergeAnswer::Refused | LocalMergeAnswer::NotLocal => {
                let state = local.state(task_id).await?;
                let reason = local_refusal_reason(&state.events, card.id)
                    .unwrap_or_else(|| "it was not carried out".to_owned());
                if let MergeCardOutcome::Merged { url, head } = forge
                    .merge_card(task_id, None)
                    .await
                    .map_err(|error| map_forge_error(&error))?
                {
                    return self.answer_merged(task_id, url, &head).await;
                }
                Ok(PullRequestAnswer::Refused { reason })
            }
        }
    }

    async fn finish_merged(
        &self,
        task_id: TaskId,
        url: &str,
        merged: &str,
        action: Option<AssistantAction>,
    ) -> Result<MergedFinish, AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        let approved = approved_head(&state.events, &state.cards);
        let newer_head = approved.clone().filter(|head| head != merged);
        if is_finished(state.task.state) {
            return Ok(MergedFinish::Finished { newer_head });
        }
        let git = local.git(&state.project);
        let mut local_head = merged.to_owned();
        for crew_closed in [false, true] {
            let work = local_work(&git, task_id, merged).await;
            let agreed = work.head == merged || approved.as_deref() == Some(work.head.as_str());
            if work.blocked.is_some() || !agreed {
                return self.hold(&state, url, merged, work, action).await;
            }
            local_head = work.head;
            if !crew_closed {
                local.close_crew(&state.sessions).await?;
            }
        }
        let kept = [Some(merged), newer_head.as_deref()];
        if let Err(error) = clean_up(&git, task_id, &kept, &local_head).await {
            let work = LocalWork {
                head: local_head,
                blocked: Some(error_chain(&error)),
            };
            return self.hold(&state, url, merged, work, action).await;
        }
        crewdeck_types::crash_point("assistant.pull-request.after-cleanup");
        let newer = newer_head.as_ref().map_or_else(String::new, |head| {
            format!(
                "<p>The newer commits up to <code>{}</code> were not merged. They are kept at the same place.</p>",
                escape_html(head)
            )
        });
        let body = format!(
            "<p>The pull request is merged on GitHub.</p>{}<p>The task worktree and branch on this computer were cleaned up. Your own checkout was not changed; pull to get the merged work.</p><p>The task's commits are also kept at <code>{}</code>. The branch on GitHub was not deleted by crewdeck.</p>{newer}",
            address_html(url),
            escape_html(&Git::kept_ref(task_id)),
        );
        local
            .settle_done(task_id, "Merged", "the pull request was merged", body)
            .await?;
        Ok(MergedFinish::Finished { newer_head })
    }

    async fn hold(
        &self,
        state: &LocalState,
        url: &str,
        merged: &str,
        work: LocalWork,
        action: Option<AssistantAction>,
    ) -> Result<MergedFinish, AssistantToolError> {
        let task_id = state.task.id;
        let has_newer = work.head != merged;
        let reason = held_reason(merged, &work);
        let title = if has_newer {
            format!("Merged without the newer commits: {}", state.task.title)
        } else {
            format!("Merged, but not cleaned up: {}", state.task.title)
        };
        let body = held_body(&state.events, task_id, url, merged, &work);
        let shape = finish_shape(has_newer);
        let open = open_merge_card(&state.events, &state.cards);
        if let Some(card) = open
            && card.title == title
            && card.body_html == body
            && card.shape == shape
        {
            return Ok(MergedFinish::Held {
                card: Box::new(card.clone()),
                posted: false,
                reason,
            });
        }
        let details = PullRequestCardDetails {
            url: url.to_owned(),
            head: work.head,
            base: shown_base(&state.events).unwrap_or_else(|| "unknown".to_owned()),
            checks: Vec::new(),
        };
        let writer = self.store.writer();
        let (card, posted) = match open {
            Some(open) => {
                let replaced = writer
                    .replace_open_pull_request_merge_card(
                        open.id,
                        title,
                        body,
                        shape,
                        details,
                        "the pull request was merged on GitHub, and this card no longer applies",
                    )
                    .await
                    .map_err(map_store_error)?;
                let card = replaced.ok_or_else(|| {
                    AssistantToolError::Refused(
                        "the user just answered the pull request card, and crewdeck is about to carry it out".to_owned(),
                    )
                })?;
                (card, false)
            }
            None => {
                let card = writer
                    .emit_pull_request_merge_card(task_id, title, body, shape, details, action)
                    .await
                    .map_err(map_store_error)?;
                (card, true)
            }
        };
        Ok(MergedFinish::Held {
            card: Box::new(card),
            posted,
            reason,
        })
    }

    async fn settle_merged(
        &self,
        task_id: TaskId,
        url: &str,
        head: &str,
        action: Option<AssistantAction>,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        match self.finish_merged(task_id, url, head, action).await? {
            MergedFinish::Finished { .. } => self.finished(task_id).await,
            MergedFinish::Held {
                card,
                posted,
                reason,
            } => Ok(PreparePullRequest::Held {
                task: self.local().ensure_waiting(task_id).await?,
                card,
                posted,
                reason,
            }),
        }
    }

    async fn answer_merged(
        &self,
        task_id: TaskId,
        url: String,
        head: &str,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        Ok(match self.finish_merged(task_id, &url, head, None).await? {
            MergedFinish::Finished { newer_head } => PullRequestAnswer::Merged { url, newer_head },
            MergedFinish::Held { reason, .. } => PullRequestAnswer::Held { reason },
        })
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

fn merged_pull_request(events: &[TaskEvent]) -> Option<(String, String)> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMerged { url, head } => Some((url.clone(), head.clone())),
        _ => None,
    })
}

fn opened_branch(events: &[TaskEvent]) -> Option<&str> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestOpened { branch, .. } => Some(branch.as_str()),
        _ => None,
    })
}

fn shown_base(events: &[TaskEvent]) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted { base, .. } => base.clone(),
        _ => None,
    })
}

fn approved_head(events: &[TaskEvent], cards: &[Card]) -> Option<String> {
    let (card_id, head) = events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted { card_id, head, .. } => Some((*card_id, head)),
        _ => None,
    })?;
    cards
        .iter()
        .any(|card| card.id == card_id && decision_answer(card) == Some(FINISH_OPTION))
        .then(|| head.clone())
}

fn open_merge_card<'a>(events: &[TaskEvent], cards: &'a [Card]) -> Option<&'a Card> {
    events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::PullRequestMergeCardPosted { card_id, .. } => cards
            .iter()
            .find(|card| card.id == *card_id && is_open_decision(card)),
        _ => None,
    })
}

async fn local_work(git: &Git, task_id: TaskId, merged: &str) -> LocalWork {
    let head = match git.validate_discard(task_id, merged).await {
        Ok(()) => merged.to_owned(),
        Err(error) => match moved_actual_head(&error) {
            Some(actual) => actual.to_owned(),
            None => {
                return LocalWork {
                    head: merged.to_owned(),
                    blocked: Some(error_chain(&error)),
                };
            }
        },
    };
    let blocked = match has_uncommitted_changes(git, task_id).await {
        Ok(false) => None,
        Ok(true) => Some("the task worktree has uncommitted changes".to_owned()),
        Err(error) => Some(error_chain(&error)),
    };
    LocalWork { head, blocked }
}

async fn has_uncommitted_changes(git: &Git, task_id: TaskId) -> crewdeck_git::Result<bool> {
    let worktree = match git.open_worktree(task_id).await {
        Ok(worktree) => worktree,
        Err(crewdeck_git::Error::NotFound(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(!git.inspect(&worktree).await?.dirty_files.is_empty())
}

async fn clean_up(
    git: &Git,
    task_id: TaskId,
    kept: &[Option<&str>],
    local_head: &str,
) -> crewdeck_git::Result<()> {
    for head in kept.iter().flatten() {
        git.keep(task_id, head).await?;
    }
    git.discard_task(task_id, local_head, DiscardUncommitted::No)
        .await?;
    Ok(())
}

fn held_reason(merged: &str, work: &LocalWork) -> String {
    let mut reason = format!("The pull request was merged on GitHub at commit {merged}.");
    if work.head != merged {
        reason.push_str(&format!(
            " The task branch is now at commit {}, and its newer commits are not merged.",
            work.head
        ));
    }
    if let Some(blocked) = &work.blocked {
        reason.push_str(&format!(
            " crewdeck cannot clean up the task on this computer: {blocked}."
        ));
    }
    reason
}

fn held_body(
    events: &[TaskEvent],
    task_id: TaskId,
    url: &str,
    merged: &str,
    work: &LocalWork,
) -> String {
    let branch = opened_branch(events).unwrap_or("the task branch");
    let mut body = format!(
        "<p>The pull request was merged on GitHub at commit <code>{}</code>.</p>",
        escape_html(merged)
    );
    if work.head != merged {
        body.push_str(&format!(
            "<p>Newer commits exist on <code>{}</code>, now at commit <code>{}</code>. They are not merged, and crewdeck does not open a second pull request for them.</p>",
            escape_html(branch),
            escape_html(&work.head)
        ));
    }
    if let Some(blocked) = &work.blocked {
        body.push_str(&format!(
            "<p>crewdeck cannot clean up the task on this computer yet: {}. It checks again about once a minute.</p>",
            escape_html(blocked)
        ));
    }
    body.push_str(&address_html(url));
    body.push_str(&format!(
        "<p>The crewmate can go on until you choose. Finishing closes it, keeps the task's commits at <code>{}</code>, and removes the task worktree and branch on this computer. Uncommitted changes are never removed.</p>",
        escape_html(&Git::kept_ref(task_id))
    ));
    body
}

fn finish_shape(has_newer: bool) -> CardShape {
    let label = if has_newer {
        "Finish and keep the newer commits"
    } else {
        "Finish"
    };
    CardShape::Decision {
        options: vec![DecisionOption {
            id: FINISH_OPTION.to_owned(),
            label: label.to_owned(),
            recommended: false,
        }],
        answer: None,
        expired_at_ms: None,
    }
}

fn not_opened(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(format!(
        "the pull request is not ready, and the task stays open: {error} If only the user can fix this, tell them with post_card what to do; call settle_task with outcome done again after it is fixed"
    ))
}

fn map_forge_error(error: &crewdeck_forge::Error) -> AssistantToolError {
    AssistantToolError::Refused(error.to_string())
}
