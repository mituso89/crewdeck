use std::path::{Path, PathBuf};

use crewdeck_acp::AgentRuntime;
use crewdeck_forge::{
    Ending, EndingKind, FirstPullRequest, Forge, MergeCardOutcome, MergeOutcome, address_html,
};
use crewdeck_git::{
    Delivered, Git, Inspection, SecondCommit, SecondCommitMade, SecondFix, SecondWork,
};
use crewdeck_mcp::AssistantToolError;
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardId, CardShape, CareLevel, CheckStanding, CommitIntoTarget,
    DecisionOption, ProjectId, PullRequestNeed, SecondTarget, TESTER_CONFIRMED_OPTION,
    TESTER_PROBLEM_OPTION, TaskEvent, TaskEventKind, TaskId, TaskPullRequest, TaskPullRequestState,
    second_target_events,
};

use super::{
    EndedFinish, PreparePullRequest, PullRequestAnswer, PullRequestFinish, map_forge_error,
    not_opened, open_merge_card, refresh_card, request_words,
};
use crate::backend::{
    ChecksNews, escape_html, is_finished, map_store_error, read_store, works_in_cloud,
};
use crate::finish::{
    ChecksOutcome, LocalMergeAnswer, LocalState, SecondChange, decision_answer, is_open_decision,
    latest_ended_change, local_refusal_reason, map_git_error, review_html_at,
};
use crate::on_heap;
use crate::prompt::TESTER_PROBLEM_GUIDANCE;

const BACK_TO_TESTER: &str = "this task's work goes to the tester again first";

pub(crate) struct SecondReview {
    pub(crate) dir: PathBuf,
    pub(crate) git: Git,
    pub(crate) change: CommitIntoTarget,
}

struct Second {
    state: LocalState,
    setting: SecondTarget,
    requests: Vec<TaskPullRequest>,
    git: Git,
    dir: PathBuf,
    inspection: Inspection,
}

impl Second {
    fn target(&self) -> &str {
        &self.setting.branch
    }

    fn delivered(&self) -> Option<&TaskPullRequest> {
        self.requests
            .iter()
            .rev()
            .find(|request| request.state == TaskPullRequestState::Merged)
    }

    fn message(&self) -> String {
        let title = crewdeck_forge::short_public_line(&self.state.task.title, &[]);
        let key = self.state.project.task_key(self.state.task.number);
        format!(
            "{title}\n\nThe change of task {key} alone, for {}.",
            self.target()
        )
    }

    fn wanted<'a>(&'a self, message: &'a str) -> crewdeck_git::SecondTarget<'a> {
        let task_id = self.state.task.id;
        let own_branch = Git::second_branch_name(task_id);
        crewdeck_git::SecondTarget {
            task_id,
            first: &self.inspection.base,
            second: self.target(),
            head: &self.inspection.head,
            delivered: self.delivered().map(|request| Delivered {
                task_head: &request.task_head,
                commit: &request.head,
                tester_answered: tester_card(request, &self.state.cards)
                    .and_then(decision_answer)
                    .is_some(),
            }),
            on_own_branch: self
                .requests
                .iter()
                .any(|request| request.branch == own_branch),
            message,
        }
    }

    fn change(&self, commit: &SecondCommit) -> CommitIntoTarget {
        CommitIntoTarget {
            project_id: self.state.project.id,
            base: self.target().to_owned(),
            base_head: commit.target.clone(),
            head: commit.head.clone(),
        }
    }
}

pub(super) fn first_pull_request(setting: &SecondTarget) -> FirstPullRequest {
    FirstPullRequest {
        draft: setting.first_draft,
        label: setting.first_label.clone(),
        assignee: setting.first_assignee.clone(),
    }
}

pub(super) fn is_in_second_stage(
    events: &[TaskEvent],
    cards: &[Card],
    requests: &[TaskPullRequest],
) -> bool {
    latest_second(events, requests).is_some_and(|request| {
        request.state == TaskPullRequestState::Open || open_tester_card(request, cards).is_some()
    })
}

fn latest_second<'a>(
    events: &[TaskEvent],
    requests: &'a [TaskPullRequest],
) -> Option<&'a TaskPullRequest> {
    let latest = second_target_events(events)
        .into_iter()
        .rev()
        .find_map(|event| match event.kind {
            TaskEventKind::PullRequestOpened { url, .. } => Some(url),
            _ => None,
        })?;
    requests
        .iter()
        .find(|request| request.url.as_ref() == Some(&latest))
}

fn tester_card<'a>(request: &TaskPullRequest, cards: &'a [Card]) -> Option<&'a Card> {
    let id = request.tester_card_id?;
    cards.iter().find(|card| card.id == id)
}

fn open_tester_card<'a>(request: &TaskPullRequest, cards: &'a [Card]) -> Option<&'a Card> {
    tester_card(request, cards).filter(|card| is_open_decision(card))
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(super) async fn second_target(
        &self,
        project_id: ProjectId,
        first: &str,
    ) -> Result<Option<SecondTarget>, AssistantToolError> {
        let setting =
            read_store(&self.store, move |reader| reader.second_target(project_id)).await?;
        Ok(setting.filter(|setting| setting.branch != first))
    }

    async fn requests(&self, task_id: TaskId) -> Result<Vec<TaskPullRequest>, AssistantToolError> {
        read_store(&self.store, move |reader| {
            reader.task_pull_requests(task_id)
        })
        .await
    }

    async fn second(&self, task_id: TaskId) -> Result<Option<Second>, AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        let git = local.git(&state.project);
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(None),
            Err(error) => return Err(map_git_error(&error)),
        };
        let Some(setting) = self.second_target(state.project.id, &worktree.base).await? else {
            return Ok(None);
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        let mut requests = self.requests(task_id).await?;
        requests.retain(|request| request.target == setting.branch);
        Ok(Some(Second {
            state,
            setting,
            requests,
            git,
            dir: worktree.path,
            inspection,
        }))
    }

    pub(super) async fn offer_second(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        self.follow_second(forge, task_id).await?;
        let Some(second) = self.second(task_id).await? else {
            return Ok(None);
        };
        let message = second.message();
        let wanted = second.wanted(&message);
        let work = second
            .git
            .second_work(&wanted)
            .await
            .map_err(|error| map_git_error(&error))?;
        let commit = match work {
            SecondWork::NothingNew => return self.nothing_new(&second).await,
            SecondWork::Ready(commit) => {
                self.withdraw_older_cards(&second).await?;
                commit
            }
            SecondWork::Conflict(fix) => {
                self.withdraw_older_cards(&second).await?;
                return Err(AssistantToolError::Refused(conflict_guidance(
                    second.target(),
                    &second.dir,
                    &fix,
                    works_in_cloud(
                        &second.state.project,
                        &second.state.sessions,
                        &second.state.events,
                    ),
                )));
            }
        };
        if let Some(step) = on_heap(|| self.not_ready_for_second(&second, &commit)).await? {
            return Ok(Some(step));
        }
        self.open_second(forge, &second, &commit).await
    }

    async fn nothing_new(
        &self,
        second: &Second,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let open = second
            .requests
            .iter()
            .find(|request| request.state == TaskPullRequestState::Open);
        if let Some(open) = open {
            let words = request_words(&second.state.events);
            return Err(AssistantToolError::Refused(format!(
                "`{}` already has this task's work, so the open {} {} brings nothing new. Ask the user with post_card to close it on {}, and call settle_task with outcome done again after that",
                second.target(),
                words.request,
                open.url.as_deref().unwrap_or_default(),
                words.host
            )));
        }
        match second.delivered() {
            Some(delivered) => self.with_tester(second, delivered).await,
            None => Ok(None),
        }
    }

    async fn withdraw_older_cards(&self, second: &Second) -> Result<(), AssistantToolError> {
        let Second {
            state, requests, ..
        } = second;
        let first = open_merge_card(&state.events, &state.cards);
        let testers = requests
            .iter()
            .filter_map(|request| open_tester_card(request, &state.cards));
        for card in testers.chain(first) {
            self.expire(card.id, BACK_TO_TESTER).await?;
        }
        Ok(())
    }

    async fn not_ready_for_second(
        &self,
        second: &Second,
        commit: &SecondCommit,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let change = second.change(commit);
        let checks = self.look_at_second_checks(second, change.clone()).await?;
        if !matches!(checks, ChecksOutcome::Pass(_)) {
            return Ok(Some(PreparePullRequest::SecondChecks(checks)));
        }
        let needs_review = commit.made == SecondCommitMade::ByCrewmate
            && second.state.project.care == CareLevel::Default
            && review_html_at(&second.state, &commit.head).is_none();
        Ok(needs_review.then(|| {
            PreparePullRequest::SecondReview(Box::new(SecondReview {
                dir: second.dir.clone(),
                git: second.git.clone(),
                change,
            }))
        }))
    }

    async fn look_at_second_checks(
        &self,
        second: &Second,
        change: CommitIntoTarget,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let local = self.local();
        let state = local.state(second.state.task.id).await?;
        local
            .look_at_second_checks(SecondChange {
                state,
                git: second.git.clone(),
                inspection: second.inspection.clone(),
                change,
            })
            .await
    }

    async fn open_second(
        &self,
        forge: &Forge,
        second: &Second,
        commit: &SecondCommit,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let task_id = second.state.task.id;
        let opened = forge
            .open_second_pr(task_id, second.target(), &second.inspection.head, commit)
            .await
            .map_err(|error| not_opened(&error))?;
        for event in &second.state.events {
            if let TaskEventKind::OnSecondTarget { step } = &event.kind
                && let TaskEventKind::PullRequestMergeCardPosted { card_id, url, .. } =
                    step.as_ref()
                && *url != opened.url
                && let Some(card) = second.state.cards.iter().find(|card| card.id == *card_id)
                && is_open_decision(card)
            {
                let reason = format!("a newer {} replaced this one", opened.words.request);
                self.expire(card.id, &reason).await?;
            }
        }
        let shown = forge
            .on_second_target()
            .merge_card(task_id, None)
            .await
            .map_err(|error| map_forge_error(&error))?;
        match shown {
            MergeCardOutcome::Waiting { card, problem, .. } => {
                Ok(Some(PreparePullRequest::Waiting {
                    task: self.local().ensure_waiting(task_id).await?,
                    card: Box::new(card),
                    posted: false,
                    problem,
                    host: opened.words.host,
                    second_target: Some(second.target().to_owned()),
                }))
            }
            MergeCardOutcome::Finish(_) => {
                self.follow_second(forge, task_id).await?;
                self.shown_to_tester(task_id).await.map(Some)
            }
            MergeCardOutcome::Answered(card) => {
                match on_heap(|| self.carry_out(forge, card.id)).await? {
                    PullRequestAnswer::WithTester { .. } => {
                        self.shown_to_tester(task_id).await.map(Some)
                    }
                    answer => self.after_answer(task_id, card.id, answer).await.map(Some),
                }
            }
        }
    }

    async fn shown_to_tester(
        &self,
        task_id: TaskId,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        if let Some(second) = self.second(task_id).await?
            && let Some(delivered) = second.delivered()
            && let Some(step) = self.with_tester(&second, delivered).await?
        {
            return Ok(step);
        }
        Err(AssistantToolError::Refused(
            "the pull request into the second target ended just now; call settle_task with outcome done again"
                .to_owned(),
        ))
    }

    async fn with_tester(
        &self,
        second: &Second,
        delivered: &TaskPullRequest,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let shown = tester_card(delivered, &second.state.cards);
        match shown.and_then(decision_answer) {
            Some(TESTER_CONFIRMED_OPTION) => return Ok(None),
            Some(_) => {
                return Err(AssistantToolError::Refused(format!(
                    "the tester found a problem in the work that is merged into `{}`, and the task has no newer change yet. {TESTER_PROBLEM_GUIDANCE}",
                    second.target(),
                )));
            }
            None => {}
        }
        let posted = open_tester_card(delivered, &second.state.cards).is_none();
        let card = self.post_tester_card(&second.state, delivered).await?;
        Ok(Some(PreparePullRequest::WithTester {
            task: self.local().ensure_waiting(second.state.task.id).await?,
            card: Box::new(card),
            posted,
            target: second.target().to_owned(),
        }))
    }

    async fn post_tester_card(
        &self,
        state: &LocalState,
        delivered: &TaskPullRequest,
    ) -> Result<Card, AssistantToolError> {
        let url = delivered.url.clone().unwrap_or_default();
        self.store
            .writer()
            .emit_tester_card(
                state.task.id,
                url.clone(),
                format!("With the tester: {}", state.task.title),
                tester_card_body(
                    request_words(&state.events).request,
                    &delivered.target,
                    &url,
                    &delivered.head,
                ),
                tester_card_shape(),
            )
            .await
            .map_err(map_store_error)
    }

    async fn expire(&self, card_id: CardId, reason: &str) -> Result<(), AssistantToolError> {
        self.store
            .writer()
            .expire_decision(card_id, reason.to_owned())
            .await
            .map(drop)
            .map_err(map_store_error)
    }

    async fn follow_second(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<(), AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let requests = self.requests(task_id).await?;
        let Some(latest) = latest_second(&state.events, &requests) else {
            return Ok(());
        };
        if latest.state == TaskPullRequestState::Open {
            let ended = forge
                .on_second_target()
                .ended_card(task_id, None, None)
                .await
                .map_err(|error| map_forge_error(&error))?;
            let Some(MergeCardOutcome::Finish(ending)) = ended else {
                return Ok(());
            };
            if ending.kind == EndingKind::Closed {
                self.withdraw_second_card(&state, ending.words.closed_reason)
                    .await?;
                return self.closed_before_the_test(&state, latest, &ending).await;
            }
        }
        let requests = self.requests(task_id).await?;
        if let Some(delivered) = latest_second(&state.events, &requests)
            && delivered.state == TaskPullRequestState::Merged
        {
            let never_asked = delivered.tester_card_id.is_none();
            let words = request_words(&state.events);
            self.withdraw_second_card(&state, words.merged_reason)
                .await?;
            if never_asked {
                self.post_tester_card(&state, delivered).await?;
            }
        }
        Ok(())
    }

    async fn withdraw_second_card(
        &self,
        state: &LocalState,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        match open_merge_card(&second_target_events(&state.events), &state.cards) {
            Some(card) => self.expire(card.id, reason).await,
            None => Ok(()),
        }
    }

    async fn closed_before_the_test(
        &self,
        state: &LocalState,
        closed: &TaskPullRequest,
        ending: &Ending,
    ) -> Result<(), AssistantToolError> {
        let task_id = state.task.id;
        self.store
            .writer()
            .record_pull_request_closed(task_id, ending.url.clone())
            .await
            .map_err(map_store_error)?;
        let reason = format!(
            "The {} {} into {} was closed on {} without merging, so this work did not reach the tester. Tell the assistant to offer it again, or what to do instead.",
            ending.words.request, ending.url, closed.target, ending.words.host
        );
        self.post_note(task_id, "Closed before the test", &reason)
            .await
    }

    pub(super) async fn is_second_merge_card(
        &self,
        card_id: CardId,
    ) -> Result<bool, AssistantToolError> {
        self.store_forge()
            .on_second_target()
            .is_merge_card(card_id)
            .await
            .map_err(|error| map_forge_error(&error))
    }

    pub(super) async fn carry_out_second(
        &self,
        forge: &Forge,
        card: &Card,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let task_id = card.task_id;
        let on_second = forge.on_second_target();
        if decision_answer(card) == Some(CHECK_AGAIN_OPTION)
            && let Err(error) = self.check_second_commit(task_id, true).await
        {
            tracing::warn!(?error, %task_id, "running the required checks for the second target again failed");
        }
        let outcome = on_second
            .merge_answered(card.id)
            .await
            .map_err(|error| map_forge_error(&error))?;
        match outcome {
            MergeOutcome::Merged { .. }
            | MergeOutcome::Ended
            | MergeOutcome::MergedElsewhere { .. } => {
                self.follow_second(forge, task_id).await?;
                self.second_ended_as(task_id).await
            }
            MergeOutcome::Discard { url } => {
                on_heap(|| self.discard_second(forge, card, &url)).await
            }
            MergeOutcome::CheckedAgain => {
                match on_heap(|| self.refresh_second(forge, task_id)).await {
                    Err(AssistantToolError::Refused(reason)) => {
                        Ok(PullRequestAnswer::SecondRefused { reason })
                    }
                    Err(error) => Err(error),
                    Ok(_) => Ok(PullRequestAnswer::CheckedAgain {
                        ready_to_push: false,
                    }),
                }
            }
            MergeOutcome::Refused { reason } => {
                self.post_note(task_id, "Not merged", &reason).await?;
                Ok(PullRequestAnswer::SecondRefused { reason })
            }
            MergeOutcome::Unclear { reason } => {
                self.post_note(task_id, "Merge not confirmed", &reason)
                    .await?;
                Ok(PullRequestAnswer::SecondRefused { reason })
            }
        }
    }

    async fn second_ended_as(
        &self,
        task_id: TaskId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let requests = self.requests(task_id).await?;
        let words = request_words(&state.events);
        Ok(match latest_second(&state.events, &requests) {
            Some(request) if request.state == TaskPullRequestState::Merged => {
                PullRequestAnswer::WithTester {
                    target: request.target.clone(),
                }
            }
            _ => PullRequestAnswer::SecondRefused {
                reason: format!(
                    "the {} is not merged on {}, so this work did not reach the tester",
                    words.request, words.host
                ),
            },
        })
    }

    async fn discard_second(
        &self,
        forge: &Forge,
        card: &Card,
        url: &str,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let local = self.local();
        let answer = on_heap(|| local.discard_pull_request_task(card.id, url)).await?;
        if matches!(
            answer,
            LocalMergeAnswer::Discarded
                | LocalMergeAnswer::Landed
                | LocalMergeAnswer::LandedTogether
        ) {
            return Ok(PullRequestAnswer::Discarded {
                url: url.to_owned(),
            });
        }
        let state = local.state(card.task_id).await?;
        let reason = local_refusal_reason(&state.events, card.id)
            .unwrap_or_else(|| "it was not carried out".to_owned());
        forge
            .on_second_target()
            .merge_card(card.task_id, None)
            .await
            .map_err(|error| map_forge_error(&error))?;
        self.follow_second(forge, card.task_id).await?;
        Ok(PullRequestAnswer::SecondRefused { reason })
    }

    pub(super) async fn refresh_second(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<bool, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let requests = self.requests(task_id).await?;
        if is_finished(state.task.state)
            || !is_in_second_stage(&state.events, &state.cards, &requests)
        {
            return Ok(false);
        }
        if !matches!(
            self.finish_ended(forge, task_id, None).await?,
            EndedFinish::StillOpen
        ) {
            return Ok(true);
        }
        let on_second = forge.on_second_target();
        let mut shown = refresh_card(&on_second, task_id).await?;
        if !matches!(shown, Some(MergeCardOutcome::Waiting { .. })) {
            self.follow_second(forge, task_id).await?;
            return Ok(shown.is_some());
        }
        if self.check_second_commit(task_id, false).await? {
            shown = refresh_card(&on_second, task_id).await?;
        }
        if self.second_card_need(task_id).await? == Some(PullRequestNeed::Conflict) {
            on_heap(|| self.offer_second(forge, task_id)).await?;
        }
        Ok(shown.is_some())
    }

    async fn check_second_commit(
        &self,
        task_id: TaskId,
        again: bool,
    ) -> Result<bool, AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        let requests = self.requests(task_id).await?;
        let Some(open) = latest_second(&state.events, &requests)
            .filter(|request| request.state == TaskPullRequestState::Open)
        else {
            return Ok(false);
        };
        if !local.has_required_checks(&state).await? {
            return Ok(false);
        }
        let change = CommitIntoTarget {
            project_id: state.project.id,
            base: open.target.clone(),
            base_head: local
                .git(&state.project)
                .target_on_origin(&open.target)
                .await
                .map_err(|error| map_git_error(&error))?,
            head: open.head.clone(),
        };
        if !again && local.required_checks(&change).await?.standing() != CheckStanding::Missing {
            return Ok(false);
        }
        self.store
            .writer()
            .start_checks(task_id, change, again)
            .await
            .map_err(map_store_error)?;
        Ok(true)
    }

    async fn second_card_need(
        &self,
        task_id: TaskId,
    ) -> Result<Option<PullRequestNeed>, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        Ok(second_target_events(&state.events)
            .into_iter()
            .rev()
            .find_map(|event| match event.kind {
                TaskEventKind::PullRequestMergeCardPosted { need, .. } => Some(need),
                _ => None,
            })
            .flatten())
    }

    pub(crate) async fn second_checks_ended(
        &self,
        task_id: TaskId,
        head: &str,
    ) -> Result<Option<ChecksNews>, AssistantToolError> {
        let local = self.local();
        let state = local.state(task_id).await?;
        let Some(change) = latest_ended_change(&state, |change| change.head == head) else {
            return Ok(None);
        };
        if is_finished(state.task.state) {
            return Ok(None);
        }
        let Some(second) = self
            .second(task_id)
            .await?
            .filter(|second| second.target() == change.base)
        else {
            return Ok(None);
        };
        let on_card = open_merge_card(&second_target_events(&state.events), &state.cards).is_some();
        let news = match local.required_checks(&change).await?.standing() {
            CheckStanding::Passed if on_card => ChecksNews::Handled,
            CheckStanding::Passed => ChecksNews::Passed,
            CheckStanding::Missing | CheckStanding::Waiting => ChecksNews::Handled,
            CheckStanding::Failed => match self.look_at_second_checks(&second, change).await? {
                ChecksOutcome::Failed(failed) => ChecksNews::Failed(failed),
                ChecksOutcome::Pass(_) | ChecksOutcome::Waiting { .. } => ChecksNews::Handled,
            },
        };
        if on_card {
            self.show_checks(task_id).await?;
        }
        Ok(Some(news))
    }

    pub(super) async fn answer_tester_card(
        &self,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let card = self.card(card_id).await?;
        let task_id = card.task_id;
        let requests = self.requests(task_id).await?;
        let Some(tested) = requests
            .iter()
            .find(|request| request.tester_card_id == Some(card_id))
        else {
            return Ok(PullRequestAnswer::NotPullRequest);
        };
        if decision_answer(&card) != Some(TESTER_CONFIRMED_OPTION) {
            return Ok(PullRequestAnswer::TesterProblem {
                target: tested.target.clone(),
            });
        }
        if is_finished(self.local().state(task_id).await?.task.state) {
            return Ok(PullRequestAnswer::TesterConfirmed);
        }
        let forge = self.forge().await;
        on_heap(|| self.offer_first_after_test(&forge, task_id)).await
    }

    async fn offer_first_after_test(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        match self.finish_ended(forge, task_id, None).await? {
            EndedFinish::StillOpen => {}
            EndedFinish::Finished(ending) => return Ok(PullRequestAnswer::Finished(ending)),
            EndedFinish::Held { reason, .. } => return Ok(PullRequestAnswer::Held { reason }),
        }
        self.mark_first_ready(forge, task_id).await?;
        forge
            .merge_card(task_id, None)
            .await
            .map_err(|error| map_forge_error(&error))?;
        self.refresh_in_turn(forge, task_id).await?;
        Ok(PullRequestAnswer::TesterConfirmed)
    }

    pub(super) async fn mark_first_ready(
        &self,
        forge: &Forge,
        task_id: TaskId,
    ) -> Result<(), AssistantToolError> {
        if self
            .requests(task_id)
            .await?
            .iter()
            .any(|request| request.draft && request.state == TaskPullRequestState::Open)
        {
            forge
                .mark_first_pr_ready(task_id)
                .await
                .map_err(|error| map_forge_error(&error))?;
        }
        Ok(())
    }
}

fn tester_card_shape() -> CardShape {
    let option = |id: &str, label: &str| DecisionOption {
        id: id.to_owned(),
        label: label.to_owned(),
        recommended: false,
    };
    CardShape::Decision {
        options: vec![
            option(TESTER_CONFIRMED_OPTION, "Tester confirmed"),
            option(TESTER_PROBLEM_OPTION, "Tester found a problem"),
        ],
        answer: None,
        expired_at_ms: None,
    }
}

fn tester_card_body(request: &str, target: &str, url: &str, head: &str) -> String {
    let target = escape_html(target);
    format!(
        "<p>This work is merged into <code>{target}</code>, so the tester can try it there.</p>{}<p class=\"faint\">commit <code>{}</code></p><p><strong>Tester confirmed</strong> shows the card that merges the first {request}. Nothing is merged before you press Merge there.</p><p><strong>Tester found a problem</strong> sends your note to the crewmate, so write what the tester saw. When it is fixed, crewdeck opens a new {request} into <code>{target}</code>.</p>",
        address_html(url),
        escape_html(head),
    )
}

fn conflict_guidance(target: &str, folder: &Path, fix: &SecondFix, in_cloud: bool) -> String {
    let SecondFix {
        target: target_commit,
        own_change,
        branch,
        task_branch,
        files,
    } = fix;
    let who = if in_cloud {
        "This task's crewmate runs in Devin's cloud and cannot do this, because the commits are only on this computer. Give the user these steps with post_card".to_owned()
    } else {
        "Have the crewmate do exactly these steps with steer_crewmate (recover_crewmate if it stopped, or spawn_crewmate if the task has no crewmate)".to_owned()
    };
    format!(
        "the task's change conflicts with the second target `{target}`, so it needs a solution made by hand, on a branch for that target only. The task branch stays as it is. Files in conflict: {}.\n\
         {who}. The task folder is `{}`:\n\
         1. `git switch --no-track -c {branch} {target_commit}`\n\
         2. `git cherry-pick {own_change}`, then solve the conflicts: keep what `{target}` has and add only this task's change.\n\
         3. If Git stopped, `git add` the solved files and run `git -c core.editor=true commit --allow-empty`. Commit also when nothing is left to add, because `{target}` then has the whole change already and crewdeck reads that from the empty commit.\n\
         4. Run the project's tests, and commit a fix on this branch if one is needed.\n\
         5. `git switch {task_branch}`\n\
         Then call settle_task with outcome done again; crewdeck checks that solution, has it reviewed when the project asks for review, and opens the pull request. Never merge or rebase `{target}` into the task branch, and never push a branch.",
        files.join(", "),
        folder.display(),
    )
}
