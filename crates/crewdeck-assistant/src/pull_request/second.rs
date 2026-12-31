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
    DecisionOption, OPEN_FOR_TESTER_OPTION, ProjectId, SecondTarget, TESTER_CONFIRMED_OPTION,
    TESTER_PROBLEM_OPTION, TaskEvent, TaskEventKind, TaskId, TaskPullRequest, TaskPullRequestState,
    UntestedCard, WITHOUT_TESTER_OPTION, second_target_events, untested_cards,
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
    latest_ended_change, local_refusal_reason, map_git_error, pushed, review_html_at, short,
};
use crate::on_heap;
use crate::prompt::TESTER_PROBLEM_GUIDANCE;

const ASKED_AGAIN: &str = "the task or its second target changed after this card was shown";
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

pub(super) enum SecondRefresh {
    NotShown,
    Shown,
    ReadyToSettle,
    HeldBack { reason: String },
    Conflict { reason: String, guidance: String },
}

impl SecondRefresh {
    fn of(card: Option<&MergeCardOutcome>) -> Self {
        if card.is_some() {
            Self::Shown
        } else {
            Self::NotShown
        }
    }
}

impl Second {
    fn target(&self) -> &str {
        &self.setting.branch
    }

    fn unfinished_work(&self) -> Option<String> {
        let head = &self.inspection.head;
        (!pushed(&self.state.events, head)).then(|| {
            let request = request_words(&self.state.events).request;
            format!(
                "The task has newer work at commit {} that is not finished yet. The {request} into {} stays as it is until that work has passed its checks and review and is in the task's first {request}.",
                short(head),
                self.target()
            )
        })
    }

    fn delivered(&self) -> Option<&TaskPullRequest> {
        self.requests
            .iter()
            .rev()
            .find(|request| request.state == TaskPullRequestState::Merged)
    }

    fn untested_card(&self) -> Option<&Card> {
        untested_cards(&self.state.events, &self.state.cards)
            .find(|asked| asked.target == self.target() && asked.head == self.inspection.head)
            .map(|asked| asked.card)
    }

    fn open_request(&self) -> Option<&TaskPullRequest> {
        latest_second(&self.state.events, &self.requests)
            .filter(|request| request.state == TaskPullRequestState::Open)
    }

    fn card_shows(&self, commit: &str) -> bool {
        self.open_request()
            .is_some_and(|request| request.head == commit)
            && open_merge_card(&second_target_events(&self.state.events), &self.state.cards)
                .is_some()
    }

    fn choice_without_test(&self) -> Option<&str> {
        self.untested_card().and_then(decision_answer)
    }

    fn goes_on_with(&self, commit: &SecondCommit) -> bool {
        self.choice_without_test() == Some(OPEN_FOR_TESTER_OPTION)
            || self.requests.iter().any(|request| {
                request.state == TaskPullRequestState::Open && request.head == commit.head
            })
    }

    fn message(&self) -> String {
        let title = crewdeck_forge::short_public_line(&self.state.task.title, &[]);
        let key = self.state.project.task_key(self.state.task.number);
        format!(
            "{title}\n\nThe change of task {key} alone, for {}.",
            self.target()
        )
    }

    fn already_open(&self, commit: &SecondCommit) -> bool {
        self.open_request()
            .is_some_and(|request| request.head == commit.head)
    }

    fn wanted<'a>(
        &'a self,
        message: &'a str,
        refused: Option<&'a str>,
    ) -> crewdeck_git::SecondTarget<'a> {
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
                tester_confirmed: tester_card(request, &self.state.cards).and_then(decision_answer)
                    == Some(TESTER_CONFIRMED_OPTION),
            }),
            on_own_branch: self
                .requests
                .iter()
                .any(|request| request.branch == own_branch),
            refused,
            message,
        }
    }

    fn conflict_guidance(&self, fix: &SecondFix) -> String {
        conflict_guidance(
            self.target(),
            &self.dir,
            fix,
            works_in_cloud(
                &self.state.project,
                &self.state.sessions,
                &self.state.events,
            ),
        )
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
    }) || open_untested_cards(events, cards).next().is_some()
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

fn open_untested_cards<'a>(
    events: &'a [TaskEvent],
    cards: &'a [Card],
) -> impl Iterator<Item = &'a Card> {
    untested_cards(events, cards)
        .map(|asked| asked.card)
        .filter(|card| is_open_decision(card))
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
        is_settling: bool,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        self.follow_second(forge, task_id).await?;
        let Some(second) = self.second(task_id).await? else {
            return Ok(None);
        };
        if let Some(reason) = second.unfinished_work() {
            return Err(AssistantToolError::Refused(reason));
        }
        if second.choice_without_test() == Some(WITHOUT_TESTER_OPTION) {
            return Ok(None);
        }
        let refused = match second.open_request() {
            Some(_) => forge
                .refused_second_commit(task_id)
                .await
                .map_err(|error| map_forge_error(&error))?,
            None => None,
        };
        let message = second.message();
        let wanted = second.wanted(&message, refused.as_deref());
        let work = second
            .git
            .second_work(&wanted)
            .await
            .map_err(|error| map_git_error(&error))?;
        if !is_settling
            && let SecondWork::Ready(commit) | SecondWork::NothingToAdd(commit) = &work
            && second.already_open(commit)
        {
            return Ok(None);
        }
        let opens_anyway = matches!(work, SecondWork::NothingToAdd(_))
            && second.choice_without_test() == Some(OPEN_FOR_TESTER_OPTION);
        let commit = match work {
            SecondWork::NothingNew => return self.nothing_new(&second, is_settling).await,
            SecondWork::NothingToAdd(commit) if !second.goes_on_with(&commit) => {
                return self.ask_untested(&second, &commit, None).await.map(Some);
            }
            SecondWork::Ready(commit) | SecondWork::NothingToAdd(commit) => {
                self.withdraw_older_cards(&second).await?;
                commit
            }
            SecondWork::Conflict(fix) => {
                self.withdraw_older_cards(&second).await?;
                return Err(AssistantToolError::Refused(second.conflict_guidance(&fix)));
            }
        };
        if let Some(step) = on_heap(|| self.not_ready_for_second(&second, &commit)).await? {
            return Ok(Some(step));
        }
        self.open_second(forge, &second, &commit, opens_anyway)
            .await
    }

    async fn ask_untested(
        &self,
        second: &Second,
        commit: &SecondCommit,
        refused: Option<&crewdeck_forge::Error>,
    ) -> Result<PreparePullRequest, AssistantToolError> {
        let state = &second.state;
        let (task_id, target) = (state.task.id, second.target().to_owned());
        let open = second
            .untested_card()
            .filter(|card| is_open_decision(card))
            .cloned();
        let posted = open.is_none();
        let card = match open {
            Some(card) => card,
            None => {
                self.withdraw_older_cards(second).await?;
                self.withdraw_second_card(state, ASKED_AGAIN).await?;
                self.store
                    .writer()
                    .emit_untested_card(
                        task_id,
                        target.clone(),
                        second.inspection.head.clone(),
                        format!("No tester has this work: {}", state.task.title),
                        untested_card_body(second, commit, refused),
                        untested_card_shape(),
                    )
                    .await
                    .map_err(map_store_error)?
            }
        };
        Ok(PreparePullRequest::Untested {
            task: self.local().ensure_waiting(task_id).await?,
            card: Box::new(card),
            posted,
            target,
        })
    }

    async fn nothing_new(
        &self,
        second: &Second,
        is_settling: bool,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        self.withdraw_untested_cards(&second.state).await?;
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
        let delivered = second.delivered().ok_or_else(ended_just_now)?;
        self.with_tester(second, delivered, is_settling).await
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
        self.withdraw_untested_cards(state).await
    }

    async fn withdraw_untested_cards(&self, state: &LocalState) -> Result<(), AssistantToolError> {
        for card in open_untested_cards(&state.events, &state.cards) {
            self.expire(card.id, ASKED_AGAIN).await?;
        }
        Ok(())
    }

    async fn not_ready_for_second(
        &self,
        second: &Second,
        commit: &SecondCommit,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let change = second.change(commit);
        let checks = self
            .look_at_second_checks(second, change.clone(), false)
            .await?;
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
        again: bool,
    ) -> Result<ChecksOutcome, AssistantToolError> {
        let local = self.local();
        let state = local.state(second.state.task.id).await?;
        local
            .look_at_second_checks(SecondChange {
                state,
                git: second.git.clone(),
                inspection: second.inspection.clone(),
                has_request_card: second.card_shows(&change.head),
                change,
                again,
            })
            .await
    }

    async fn open_second(
        &self,
        forge: &Forge,
        second: &Second,
        commit: &SecondCommit,
        opens_anyway: bool,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let task_id = second.state.task.id;
        let opened = match forge
            .open_second_pr(task_id, second.target(), &second.inspection.head, commit)
            .await
        {
            Ok(opened) => opened,
            Err(error) if opens_anyway => {
                return self
                    .ask_untested(second, commit, Some(&error))
                    .await
                    .map(Some);
            }
            Err(error) => return Err(not_opened(&error)),
        };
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
            && let Some(step) = self.with_tester(&second, delivered, false).await?
        {
            return Ok(step);
        }
        Err(ended_just_now())
    }

    async fn with_tester(
        &self,
        second: &Second,
        delivered: &TaskPullRequest,
        is_settling: bool,
    ) -> Result<Option<PreparePullRequest>, AssistantToolError> {
        let shown = tester_card(delivered, &second.state.cards);
        let answer = shown.and_then(decision_answer);
        match answer {
            Some(TESTER_CONFIRMED_OPTION) => return Ok(None),
            Some(_) if !is_settling => {
                return Err(AssistantToolError::Refused(format!(
                    "the tester found a problem in the work that is merged into `{}`, and the task has no newer change yet. {TESTER_PROBLEM_GUIDANCE}",
                    second.target(),
                )));
            }
            _ => {}
        }
        let open = open_tester_card(delivered, &second.state.cards).cloned();
        let posted = open.is_none();
        let card = match open {
            Some(card) => card,
            None => {
                self.post_tester_card(&second.state, delivered, answer.is_some())
                    .await?
            }
        };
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
        had_problem: bool,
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
                    had_problem,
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
                self.withdraw_untested_cards(&state).await?;
                self.post_tester_card(&state, delivered, false).await?;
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
                match on_heap(|| self.refresh_second(forge, task_id, true)).await {
                    Err(AssistantToolError::Refused(reason)) => {
                        Ok(PullRequestAnswer::SecondRefused { reason })
                    }
                    Err(error) => Err(error),
                    Ok(SecondRefresh::HeldBack { reason }) => {
                        self.post_note(task_id, "Not updated yet", &reason).await?;
                        Ok(PullRequestAnswer::SecondRefused { reason })
                    }
                    Ok(SecondRefresh::Conflict { reason, guidance }) => {
                        self.post_note(task_id, "Not updated yet", &reason).await?;
                        Ok(PullRequestAnswer::SecondConflict { guidance })
                    }
                    Ok(refreshed) => Ok(PullRequestAnswer::CheckedAgain {
                        ready_to_push: matches!(refreshed, SecondRefresh::ReadyToSettle),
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
        again: bool,
    ) -> Result<SecondRefresh, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let requests = self.requests(task_id).await?;
        if is_finished(state.task.state)
            || !is_in_second_stage(&state.events, &state.cards, &requests)
        {
            return Ok(SecondRefresh::NotShown);
        }
        if !matches!(
            self.finish_ended(forge, task_id, None).await?,
            EndedFinish::StillOpen
        ) {
            return Ok(SecondRefresh::Shown);
        }
        let on_second = forge.on_second_target();
        let mut shown = refresh_card(&on_second, task_id).await?;
        let Some(MergeCardOutcome::Waiting { problem, .. }) = &shown else {
            self.follow_second(forge, task_id).await?;
            return Ok(SecondRefresh::of(shown.as_ref()));
        };
        let refused = match problem {
            Some(_) => forge
                .refused_second_commit(task_id)
                .await
                .map_err(|error| map_forge_error(&error))?,
            None => None,
        };
        if refused.is_none() && self.check_second_commit(task_id, false).await? {
            shown = refresh_card(&on_second, task_id).await?;
        }
        if (refused.is_some() || again)
            && let Some(second) = self.second(task_id).await?
        {
            if let Some(reason) = second.unfinished_work() {
                return Ok(SecondRefresh::HeldBack { reason });
            }
            let has_newer_work = second
                .open_request()
                .is_some_and(|request| request.task_head != second.inspection.head);
            if !again {
                on_heap(|| self.offer_second(forge, task_id, false)).await?;
            } else if refused.is_some() || has_newer_work {
                let looked =
                    on_heap(|| self.check_newest_work(&second, refused.as_deref())).await?;
                refresh_card(&on_second, task_id).await?;
                return Ok(looked);
            }
        }
        Ok(SecondRefresh::of(shown.as_ref()))
    }

    async fn check_newest_work(
        &self,
        second: &Second,
        refused: Option<&str>,
    ) -> Result<SecondRefresh, AssistantToolError> {
        let message = second.message();
        let work = second
            .git
            .second_work(&second.wanted(&message, refused))
            .await
            .map_err(|error| map_git_error(&error))?;
        let commit = match work {
            SecondWork::NothingNew => return Ok(SecondRefresh::ReadyToSettle),
            SecondWork::Conflict(fix) => {
                return Ok(SecondRefresh::Conflict {
                    guidance: second.conflict_guidance(&fix),
                    reason: format!(
                        "The task's work at commit {} conflicts with {} in {}. The conflict must be solved by hand before the checks can run.",
                        short(&second.inspection.head),
                        second.target(),
                        fix.files.join(", ")
                    ),
                });
            }
            SecondWork::Ready(commit) | SecondWork::NothingToAdd(commit) => commit,
        };
        if second.already_open(&commit) {
            return Ok(SecondRefresh::Shown);
        }
        let checks = self
            .look_at_second_checks(second, second.change(&commit), true)
            .await?;
        Ok(match checks {
            ChecksOutcome::Pass(_) => SecondRefresh::ReadyToSettle,
            ChecksOutcome::Waiting { .. } | ChecksOutcome::Failed(_) => SecondRefresh::Shown,
        })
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
        let git = local.git(&state.project);
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(false),
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        if inspection.head != open.task_head {
            return Ok(false);
        }
        let change = CommitIntoTarget {
            project_id: state.project.id,
            base: open.target.clone(),
            base_head: git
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
        let on_card = second.card_shows(head);
        let news = match local.required_checks(&change).await?.standing() {
            CheckStanding::Passed if on_card => ChecksNews::Handled,
            CheckStanding::Passed => ChecksNews::Passed,
            CheckStanding::Missing | CheckStanding::Waiting => ChecksNews::Handled,
            CheckStanding::Failed => {
                match self.look_at_second_checks(&second, change, false).await? {
                    ChecksOutcome::Failed(failed) => ChecksNews::Failed(failed),
                    ChecksOutcome::Pass(_) | ChecksOutcome::Waiting { .. } => ChecksNews::Handled,
                }
            }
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
        let has_problem = decision_answer(&card) == Some(TESTER_PROBLEM_OPTION);
        let replaced = || {
            requests
                .iter()
                .rev()
                .find(|request| has_problem && request.tester_card_id.is_some())
        };
        let Some(tested) = requests
            .iter()
            .find(|request| request.tester_card_id == Some(card_id))
            .or_else(replaced)
        else {
            return self.answer_untested_card(&card).await;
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
        on_heap(|| self.offer_first(&forge, task_id, PullRequestAnswer::TesterConfirmed)).await
    }

    async fn answer_untested_card(
        &self,
        card: &Card,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let task_id = card.task_id;
        let state = self.local().state(task_id).await?;
        let Some(UntestedCard { target, head, .. }) =
            untested_cards(&state.events, &state.cards).find(|asked| asked.card.id == card.id)
        else {
            return Ok(PullRequestAnswer::NotPullRequest);
        };
        if is_finished(state.task.state) {
            return Ok(PullRequestAnswer::WithoutTester);
        }
        let still_fits = self
            .second(task_id)
            .await?
            .is_some_and(|second| second.target() == target && second.inspection.head == head);
        if !still_fits {
            return Ok(PullRequestAnswer::SecondRefused {
                reason: format!(
                    "the answer is for commit {head} and `{target}`, and the task or its second target changed since; call settle_task with outcome done again"
                ),
            });
        }
        if decision_answer(card) != Some(WITHOUT_TESTER_OPTION) {
            return Ok(PullRequestAnswer::OpenForTester {
                target: target.to_owned(),
            });
        }
        let forge = self.forge().await;
        on_heap(|| self.offer_first(&forge, task_id, PullRequestAnswer::WithoutTester)).await
    }

    async fn offer_first(
        &self,
        forge: &Forge,
        task_id: TaskId,
        offered: PullRequestAnswer,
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
        Ok(offered)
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

fn ended_just_now() -> AssistantToolError {
    AssistantToolError::Refused(
        "the pull request into the second target ended just now; call settle_task with outcome done again"
            .to_owned(),
    )
}

fn question(options: [(&str, &str); 2]) -> CardShape {
    CardShape::Decision {
        options: options
            .map(|(id, label)| DecisionOption {
                id: id.to_owned(),
                label: label.to_owned(),
                recommended: false,
            })
            .to_vec(),
        answer: None,
        expired_at_ms: None,
    }
}

fn tester_card_shape() -> CardShape {
    question([
        (TESTER_CONFIRMED_OPTION, "Tester confirmed"),
        (TESTER_PROBLEM_OPTION, "Tester found a problem"),
    ])
}

fn untested_card_shape() -> CardShape {
    question([
        (OPEN_FOR_TESTER_OPTION, "Open it for the tester anyway"),
        (WITHOUT_TESTER_OPTION, "Go on without the tester"),
    ])
}

fn untested_card_body(
    second: &Second,
    commit: &SecondCommit,
    refused: Option<&crewdeck_forge::Error>,
) -> String {
    let request = request_words(&second.state.events).request;
    let target = escape_html(second.target());
    let why = if commit.made == SecondCommitMade::ByCrewmate {
        format!(
            "The change conflicts with <code>{target}</code>, and the solution a crewmate made by hand adds nothing there. crewdeck cannot tell whether <code>{target}</code> has this change, so it may be missing."
        )
    } else {
        format!(
            "crewdeck compared them: <code>{target}</code> already has the whole change of this task, so a {request} would show no difference."
        )
    };
    let refused = refused
        .map(|error| {
            format!(
                "<p>crewdeck could not open the {request} into <code>{target}</code>: {}</p>",
                escape_html(&error.to_string())
            )
        })
        .unwrap_or_default();
    let left_open = second
        .requests
        .iter()
        .filter(|request| request.state == TaskPullRequestState::Open)
        .filter_map(|request| request.url.as_deref())
        .map(|url| format!("<p>An older {request} into <code>{target}</code> is still open. Close it there if you go on without the tester.</p>{}", address_html(url)))
        .collect::<String>();
    format!(
        "{refused}<p>The tester has not seen this work.</p><p>{why}</p>{left_open}<p class=\"faint\">commit <code>{}</code></p><p><strong>Open it for the tester anyway</strong> opens a {request} into <code>{target}</code>, when the code host allows one without a difference.</p><p><strong>Go on without the tester</strong> shows the card that merges the first {request}. Nothing is merged before you press Merge there.</p>",
        escape_html(&second.inspection.head),
    )
}

fn tester_card_body(
    request: &str,
    target: &str,
    url: &str,
    head: &str,
    had_problem: bool,
) -> String {
    let target = escape_html(target);
    let state = if had_problem {
        format!(
            "The tester reported a problem in this work, which was merged into <code>{target}</code>. No code changed since then."
        )
    } else {
        format!("This work is merged into <code>{target}</code>, so the tester can try it there.")
    };
    format!(
        "<p>{state}</p>{}<p class=\"faint\">commit <code>{}</code></p><p><strong>Tester confirmed</strong> shows the card that merges the first {request}. Nothing is merged before you press Merge there.</p><p><strong>Tester found a problem</strong> sends your note to the crewmate, so write what the tester saw. When it is fixed, crewdeck opens a new {request} into <code>{target}</code>.</p>",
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
         3. If Git stopped, `git add` the solved files and run `git -c core.editor=true cherry-pick --continue`. Only if Git then says that the cherry-pick is empty, run `git cherry-pick --skip`; crewdeck asks the user how to go on, because no tester would see the work.\n\
         4. Run the project's tests, and commit a fix on this branch if one is needed.\n\
         5. `git switch {task_branch}`\n\
         Then call settle_task with outcome done again; crewdeck checks that solution, has it reviewed when the project asks for review, and opens the pull request. Never merge or rebase `{target}` into the task branch, and never push a branch.",
        files.join(", "),
        folder.display(),
    )
}
