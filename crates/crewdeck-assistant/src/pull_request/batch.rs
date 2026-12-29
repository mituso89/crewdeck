use std::collections::BTreeMap;

use crewdeck_acp::AgentRuntime;
use crewdeck_forge::{
    EndingKind, Forge, HostWords, JointMerge, MERGE_OPTION_ID, MergeOutcome, OfferedMerge,
    offered_merge,
};
use crewdeck_git::Git;
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{BatchState, BatchTask, ClosingNote, MergeBatch};
use crewdeck_types::{
    CardId, CardShape, CareLevel, CheckStanding, FinishMode, Project, ProjectId, Task,
    TaskEventKind, TaskId, unsettled_move, verified_review_at,
};

use super::{PullRequestAnswer, PullRequestFinish, map_forge_error, request_words};
use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::finish::{
    CHANGED_REASON, Candidate, LocalState, NOT_TOGETHER_REASON, Together, answered_at, batches_of,
    decision_answer, key_of, listed, map_git_error, short, unfinished_tasks,
};
use crate::prompt::JointOutcome;
use crate::{lock, on_heap};

const NOT_OFFERED_REASON: &str =
    "its own card does not offer Merge for the commit on the shared card any more";

struct Member {
    state: LocalState,
    head: String,
}

impl Member {
    fn key(&self) -> String {
        key_of(&self.state)
    }

    fn is_merged(&self) -> bool {
        self.state.events.iter().any(|event| {
            matches!(&event.kind, TaskEventKind::PullRequestMerged { head, .. } if *head == self.head)
        })
    }

    fn was_tried_since(&self, pressed: i64) -> bool {
        self.state.events.iter().any(|event| {
            event.seq > pressed
                && matches!(
                    &event.kind,
                    TaskEventKind::PullRequestMergeSent { head, .. }
                        | TaskEventKind::PullRequestMerged { head, .. }
                        if *head == self.head
                )
        })
    }

    fn refused_since(&self, pressed: i64) -> Option<String> {
        self.state
            .events
            .iter()
            .find_map(|event| match &event.kind {
                TaskEventKind::PullRequestMergeRefused {
                    expected_head,
                    reason,
                    ..
                } if event.seq > pressed && *expected_head == self.head => Some(reason.clone()),
                _ => None,
            })
    }

    fn offer(&self, base: &str) -> Option<OfferedMerge> {
        offered_merge(&self.state.events, &self.state.cards)
            .filter(|offer| offer.head == self.head && offer.base == base)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    AfterNews,
    AfterReview,
    ByTheClock,
}

pub(crate) enum BatchPress {
    NotRequests,
    Paused,
    Ended(JointOutcome),
}

enum Step {
    Merged { problem: Option<String> },
    Stopped { reason: String },
}

struct Stop {
    merged: usize,
    who: Option<usize>,
    reason: String,
}

impl<C> PullRequestFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) async fn offer_batches(
        &self,
        project_id: ProjectId,
        look: Look,
    ) -> Result<Vec<String>, AssistantToolError> {
        let (project, tasks, open) = read_store(&self.store, move |reader| {
            Ok((
                reader.project(project_id)?,
                unfinished_tasks(reader, project_id)?,
                reader.open_merge_batches(project_id)?,
            ))
        })
        .await?;
        let Some(project) = project else {
            return Ok(Vec::new());
        };
        let open = batches_of(open, FinishMode::PullRequest);
        let local = self.local();
        let mut waiting = BTreeMap::<String, Vec<(LocalState, OfferedMerge)>>::new();
        if project.finish_mode == FinishMode::PullRequest {
            for task in tasks {
                let state = local.state(task.id).await?;
                if unsettled_move(&state.events).is_some() {
                    continue;
                }
                if let Some(offer) =
                    offered_merge(&state.events, &state.cards).filter(|offer| !offer.answered)
                {
                    waiting
                        .entry(offer.base.clone())
                        .or_default()
                        .push((state, offer));
                }
            }
        }
        waiting.retain(|_, members| members.len() > 1);
        let git = local.git(&project);
        for batch in &open {
            if !waiting.contains_key(&batch.change.base) {
                local.withdraw(&git, batch, NOT_TOGETHER_REASON).await?;
            }
        }
        let mut news = Vec::new();
        for (base, members) in waiting {
            let current = open.iter().find(|batch| batch.change.base == base);
            match on_heap(|| self.offer_requests(&project, &git, &base, members, current, look))
                .await
            {
                Ok(offered) => news.extend(offered),
                Err(error) => {
                    tracing::warn!(?error, %project_id, base, "offering pull requests together failed");
                }
            }
        }
        Ok(news)
    }

    async fn offer_requests(
        &self,
        project: &Project,
        git: &Git,
        base: &str,
        members: Vec<(LocalState, OfferedMerge)>,
        current: Option<&MergeBatch>,
        look: Look,
    ) -> Result<Option<String>, AssistantToolError> {
        let local = self.local();
        let forge = self.forge().await;
        let together = Together::Merge(
            members
                .first()
                .map_or(HostWords::GITHUB, |(state, _)| request_words(&state.events)),
        );
        let target = git
            .target_from_origin(base)
            .await
            .map_err(|error| map_git_error(&error))?;
        let mut candidates = Vec::new();
        let mut offers = Vec::new();
        for (state, offer) in members {
            match git.open_worktree(state.task.id).await {
                Ok(worktree) => {
                    candidates.push(Candidate::of_request(state, worktree, &offer, &target));
                    offers.push(offer);
                }
                Err(error) => {
                    tracing::warn!(%error, task_id = %state.task.id, "a finished task could not be checked for merging together");
                }
            }
        }
        if !current.is_some_and(|batch| Candidate::are_all_of(&candidates, batch)) {
            candidates = self.with_passed_checks(candidates).await?;
        }
        if candidates.len() < 2 {
            local.withdraw_any(git, current).await?;
            return Ok(None);
        }
        if let Some(batch) = current {
            candidates = match Candidate::split_as(candidates, batch) {
                Ok((joined, left_out)) => {
                    let first_time = lock(&self.carried).insert(batch.id);
                    if look == Look::ByTheClock && !first_time {
                        return Ok(None);
                    }
                    return local
                        .advance(project, git, together, batch, &joined, &left_out)
                        .await
                        .map(Some);
                }
                Err(candidates) => candidates,
            };
        }
        let apart = forge
            .keeps_apart(project, &offers, &target)
            .await
            .map_err(|error| map_forge_error(&error))?;
        if let Some(reason) = apart {
            local.withdraw_any(git, current).await?;
            if let Some(first) = candidates.first() {
                self.note_kept_apart(project, &first.state, base, &reason)
                    .await?;
            }
            return Ok(Some(format!(
                "crewdeck offers no shared card for these tasks. {reason} Each task keeps its own merge card."
            )));
        }
        if look != Look::AfterNews
            && project.care == CareLevel::Default
            && !self.any_newly_ready(project.id, base, &candidates).await?
        {
            if let Some(batch) = current {
                local.withdraw(git, batch, CHANGED_REASON).await?;
            }
            return Ok(None);
        }
        let news = local
            .offer_batch(project, git, together, candidates, Vec::new(), current)
            .await?;
        let project_id = project.id;
        let open = read_store(&self.store, move |reader| {
            reader.open_merge_batches(project_id)
        })
        .await?;
        lock(&self.carried).extend(
            open.iter()
                .filter(|batch| batch.change.base == base)
                .map(|batch| batch.id),
        );
        Ok(news)
    }

    async fn with_passed_checks(
        &self,
        candidates: Vec<Candidate>,
    ) -> Result<Vec<Candidate>, AssistantToolError> {
        let local = self.local();
        let mut passed = Vec::new();
        for candidate in candidates {
            let checks = local.required_checks(&candidate.change()).await?;
            if checks.standing() == CheckStanding::Passed {
                passed.push(candidate);
            }
        }
        Ok(passed)
    }

    async fn any_newly_ready(
        &self,
        project_id: ProjectId,
        base: &str,
        candidates: &[Candidate],
    ) -> Result<bool, AssistantToolError> {
        let base = base.to_owned();
        let batched = read_store(&self.store, move |reader| {
            reader.tasks_ever_batched(project_id, &base)
        })
        .await?;
        Ok(candidates
            .iter()
            .any(|candidate| !batched.iter().any(|task| candidate.is_on(task))))
    }

    async fn note_kept_apart(
        &self,
        project: &Project,
        first: &LocalState,
        base: &str,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        let HostWords { request, .. } = request_words(&first.events);
        let title = format!("No shared card for {request}s into {base}");
        let body = format!(
            "<p>{}</p><p>Every task keeps its own card with Merge. crewdeck says this once for each target branch.</p>",
            escape_html(reason)
        );
        let project_id = project.id;
        let shown = title.clone();
        let known = read_store(&self.store, move |reader| {
            for task in reader.tasks(project_id)? {
                if reader
                    .cards(task.id)?
                    .iter()
                    .any(|card| card.title == shown)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await?;
        if !known {
            self.store
                .writer()
                .emit_card_without_resume(first.task.id, title, body, CardShape::Note)
                .await
                .map_err(map_store_error)?;
        }
        Ok(())
    }

    pub(crate) async fn finish_answered_batch(
        &self,
        task_id: TaskId,
    ) -> Result<Option<Task>, AssistantToolError> {
        let Some(card_id) = self.pressed_batch_card(task_id).await? else {
            return Ok(None);
        };
        self.answer_batch(card_id, || false).await?;
        let task = self.local().state(task_id).await?.task;
        Ok(is_finished(task.state).then_some(task))
    }

    pub(super) async fn pressed_batch_card(
        &self,
        task_id: TaskId,
    ) -> Result<Option<CardId>, AssistantToolError> {
        read_store(&self.store, move |reader| {
            let Some(task) = reader.task(task_id)? else {
                return Ok(None);
            };
            for batch in batches_of(
                reader.open_merge_batches(task.project_id)?,
                FinishMode::PullRequest,
            ) {
                if batch.joins(task_id)
                    && let Some(card_id) = batch.card_id
                    && let Some(card) = reader.card(card_id)?
                    && decision_answer(&card) == Some(MERGE_OPTION_ID)
                {
                    return Ok(Some(card_id));
                }
            }
            Ok(None)
        })
        .await
    }

    pub(crate) async fn answer_batch(
        &self,
        card_id: CardId,
        quitting: impl Fn() -> bool,
    ) -> Result<BatchPress, AssistantToolError> {
        let found = read_store(&self.store, move |reader| {
            Ok((reader.merge_batch_on_card(card_id)?, reader.card(card_id)?))
        })
        .await?;
        let (Some(batch), Some(card)) = found else {
            return Ok(BatchPress::NotRequests);
        };
        if batch.finish_mode != FinishMode::PullRequest
            || decision_answer(&card) != Some(MERGE_OPTION_ID)
        {
            return Ok(BatchPress::NotRequests);
        }
        let _turn = self.turn().await;
        let members = self.members(&batch).await?;
        let Some(lead) = members.first() else {
            return Err(AssistantToolError::Internal(format!(
                "the card {card_id} names no pull request to merge"
            )));
        };
        let pressed = members
            .iter()
            .find_map(|member| answered_at(&member.state.events, card_id))
            .unwrap_or_default();
        if batch.state != BatchState::Open {
            return Ok(BatchPress::Ended(recalled(&batch, &members, pressed)));
        }
        let forge = self.forge().await;
        let mut problems = Vec::new();
        let mut stop = on_heap(|| self.problem_before(&forge, &batch, &members, pressed)).await?;
        if stop.is_none() {
            for (at, task) in batch.joined().enumerate() {
                if quitting() {
                    return Ok(BatchPress::Paused);
                }
                let joint = JointMerge {
                    change: batch.change.clone(),
                    merged: at,
                    total: members.len(),
                };
                let step =
                    on_heap(|| self.merge_member(&forge, &batch, task, &joint, pressed)).await;
                match step {
                    Ok(Step::Merged { problem }) => problems.extend(problem),
                    Ok(Step::Stopped { reason })
                    | Err(
                        AssistantToolError::Refused(reason) | AssistantToolError::Internal(reason),
                    ) => {
                        stop = Some(Stop {
                            merged: at,
                            who: Some(at),
                            reason,
                        });
                        break;
                    }
                }
            }
        }
        if let Some(stop) = &stop {
            let reason = stop.explained(&members);
            for member in &members[stop.merged..] {
                on_heap(|| self.take_back_merge(&forge, member.state.task.id, &reason)).await?;
            }
        }
        let note = match &stop {
            Some(stop) => Some(stopped_note(lead, &members, stop)),
            None => self.result_note(&forge, &batch, &members).await,
        };
        self.store
            .writer()
            .end_pull_request_batch(batch.id, stop.is_none(), note)
            .await
            .map_err(map_store_error)?;
        let git = self.local().git(&lead.state.project);
        self.local().let_go(&git, &batch, None).await;
        let Some(stop) = stop else {
            return Ok(BatchPress::Ended(JointOutcome::Merged { problems }));
        };
        for member in &members[stop.merged..] {
            let task_id = member.state.task.id;
            if let Err(error) = on_heap(|| self.refresh_in_turn(&forge, task_id)).await {
                tracing::warn!(?error, %task_id, "refreshing a pull request card failed");
            }
        }
        Ok(BatchPress::Ended(JointOutcome::Stopped {
            merged: stop.merged,
            reason: stop.explained(&members),
            problems,
        }))
    }

    async fn take_back_merge(
        &self,
        forge: &Forge,
        task_id: TaskId,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        if is_finished(self.local().state(task_id).await?.task.state) {
            return Ok(());
        }
        let outcome = forge
            .take_back_merge(task_id, reason)
            .await
            .map_err(|error| map_forge_error(&error))?;
        if matches!(
            outcome,
            Some(MergeOutcome::Merged { .. } | MergeOutcome::Ended)
        ) && let Err(error) = self.finish_ended(forge, task_id, None).await
        {
            tracing::warn!(?error, %task_id, "finishing a task whose pull request ended failed");
        }
        Ok(())
    }

    async fn members(&self, batch: &MergeBatch) -> Result<Vec<Member>, AssistantToolError> {
        let mut members = Vec::new();
        for task in batch.joined() {
            members.push(self.member(task).await?);
        }
        Ok(members)
    }

    async fn member(&self, task: &BatchTask) -> Result<Member, AssistantToolError> {
        Ok(Member {
            state: self.local().state(task.task_id).await?,
            head: task.head.clone(),
        })
    }

    async fn problem_before(
        &self,
        forge: &Forge,
        batch: &MergeBatch,
        members: &[Member],
        pressed: i64,
    ) -> Result<Option<Stop>, AssistantToolError> {
        if members.iter().any(|member| member.was_tried_since(pressed)) {
            return Ok(None);
        }
        if let Some(lead) = members.first()
            && lead.state.project.care == CareLevel::Default
            && !self.is_reviewed(batch, lead).await?
        {
            return Ok(Some(Stop {
                merged: 0,
                who: None,
                reason: format!(
                    "The combined commit {} has no matching review.",
                    short(&batch.change.head)
                ),
            }));
        }
        let joint = JointMerge {
            change: batch.change.clone(),
            merged: 0,
            total: members.len(),
        };
        for (at, member) in members.iter().enumerate() {
            if let Some(reason) = member.refused_since(pressed) {
                return Ok(Some(Stop {
                    merged: 0,
                    who: Some(at),
                    reason,
                }));
            }
            let problem = match member.offer(&batch.change.base) {
                Some(offer) => forge
                    .joint_merge_problem(offer.card_id, &joint)
                    .await
                    .map_err(|error| map_forge_error(&error))?,
                None => Some(NOT_OFFERED_REASON.to_owned()),
            };
            if let Some(reason) = problem {
                return Ok(Some(Stop {
                    merged: 0,
                    who: Some(at),
                    reason,
                }));
            }
        }
        Ok(None)
    }

    async fn is_reviewed(
        &self,
        batch: &MergeBatch,
        lead: &Member,
    ) -> Result<bool, AssistantToolError> {
        let (lead_id, head) = (lead.state.task.id, batch.change.head.clone());
        let (sessions, models) = read_store(&self.store, move |reader| {
            reader.review_builders(lead_id, &head)
        })
        .await?;
        Ok(
            verified_review_at(&lead.state.events, &sessions, &models, &batch.change.head)
                .is_some(),
        )
    }

    async fn merge_member(
        &self,
        forge: &Forge,
        batch: &MergeBatch,
        task: &BatchTask,
        joint: &JointMerge,
        pressed: i64,
    ) -> Result<Step, AssistantToolError> {
        let member = self.member(task).await?;
        if !member.is_merged() {
            if let Some(reason) = member.refused_since(pressed) {
                return Ok(Step::Stopped { reason });
            }
            if is_finished(member.state.task.state) {
                return Ok(Step::Stopped {
                    reason: "the task is already finished".to_owned(),
                });
            }
            let Some(offer) = member.offer(&batch.change.base) else {
                return Ok(Step::Stopped {
                    reason: NOT_OFFERED_REASON.to_owned(),
                });
            };
            if !offer.answered {
                self.store
                    .writer()
                    .answer_card_in_batch(batch.id, offer.card_id, MERGE_OPTION_ID)
                    .await
                    .map_err(map_store_error)?;
                crewdeck_types::crash_point("assistant.batch.after-answer");
            }
            let outcome = forge
                .merge_jointly(offer.card_id, joint)
                .await
                .map_err(|error| map_forge_error(&error))?;
            match outcome {
                MergeOutcome::Merged { .. } | MergeOutcome::Ended => {}
                MergeOutcome::Refused { reason }
                | MergeOutcome::MergedElsewhere { reason }
                | MergeOutcome::Unclear { reason } => return Ok(Step::Stopped { reason }),
                MergeOutcome::Discard { .. } | MergeOutcome::CheckedAgain => {
                    return Ok(Step::Stopped {
                        reason: NOT_OFFERED_REASON.to_owned(),
                    });
                }
            }
        }
        if is_finished(member.state.task.state) {
            return Ok(Step::Merged { problem: None });
        }
        let ended = self.answer_ended(forge, task.task_id).await;
        let reason = match ended {
            Ok(PullRequestAnswer::Finished(ending)) if ending.kind == EndingKind::Closed => {
                return Ok(Step::Stopped {
                    reason: ending.summary(),
                });
            }
            Ok(PullRequestAnswer::Held { reason } | PullRequestAnswer::Refused { reason })
            | Err(AssistantToolError::Refused(reason) | AssistantToolError::Internal(reason)) => {
                reason
            }
            Ok(_) => return Ok(Step::Merged { problem: None }),
        };
        if !self.member(task).await?.is_merged() {
            return Ok(Step::Stopped { reason });
        }
        Ok(Step::Merged {
            problem: Some(named(&member, &reason)),
        })
    }

    async fn result_note(
        &self,
        forge: &Forge,
        batch: &MergeBatch,
        members: &[Member],
    ) -> Option<ClosingNote> {
        let last = members.last()?;
        let base = &batch.change.base;
        let words = request_words(&last.state.events);
        let HostWords { host, request, .. } = words;
        let found = forge
            .target_has_files_of(&last.state.project, base, &batch.change.head, words)
            .await;
        let (title, text) = match found {
            Ok(true) => return None,
            Ok(false) => (
                format!("{base} has other changes too"),
                format!(
                    "{base} on {host} is not exactly the combined result {} that this card showed. Someone else changed {base} while crewdeck merged. Nobody checked that mix yet, so run your tests on {base}.",
                    short(&batch.change.head)
                ),
            ),
            Err(error) => (
                format!("Could not compare {base} with the combined result"),
                format!(
                    "crewdeck could not see whether {base} on {host} holds exactly the combined result {} that this card showed. {error}",
                    short(&batch.change.head)
                ),
            ),
        };
        Some(ClosingNote {
            task_id: last.state.task.id,
            title,
            body_html: format!(
                "<p>All {} {request}s are merged: {}.</p><p>{}</p>",
                members.len(),
                escape_html(&keys(members)),
                escape_html(&text)
            ),
        })
    }
}

fn keys(members: &[Member]) -> String {
    listed(&members.iter().map(Member::key).collect::<Vec<_>>())
}

fn named(member: &Member, reason: &str) -> String {
    let reason = reason
        .strip_prefix("Nothing was merged. ")
        .unwrap_or(reason);
    format!("{}: {reason}", member.key())
}

fn blamed(members: &[Member], member: &Member, reason: &str) -> String {
    if members
        .iter()
        .any(|other| reason.starts_with(&format!("{}: ", other.key())))
    {
        reason.to_owned()
    } else {
        named(member, reason)
    }
}

fn recalled(batch: &MergeBatch, members: &[Member], pressed: i64) -> JointOutcome {
    if batch.state == BatchState::Landed {
        return JointOutcome::Merged {
            problems: still_open(members),
        };
    }
    let merged = members.iter().take_while(|member| member.is_merged());
    let merged = merged.count();
    let reason = members
        .get(merged)
        .and_then(|member| Some(blamed(members, member, &member.refused_since(pressed)?)))
        .unwrap_or_else(|| "a note on one of these tasks says why".to_owned());
    JointOutcome::Stopped {
        merged,
        reason,
        problems: still_open(&members[..merged]),
    }
}

fn still_open(merged: &[Member]) -> Vec<String> {
    merged
        .iter()
        .filter(|member| !is_finished(member.state.task.state))
        .map(|member| named(member, "it is merged, but the task is still open"))
        .collect()
}

impl Stop {
    fn explained(&self, members: &[Member]) -> String {
        match self.who.and_then(|at| members.get(at)) {
            Some(member) => blamed(members, member, &self.reason),
            None => self.reason.clone(),
        }
    }
}

fn stopped_note(lead: &Member, members: &[Member], stop: &Stop) -> ClosingNote {
    let (merged, rest) = members.split_at(stop.merged);
    let done = if merged.is_empty() {
        "<p>Nothing was merged.</p>".to_owned()
    } else {
        format!("<p>Merged: {}.</p>", escape_html(&keys(merged)))
    };
    let untried = match rest {
        [_, untried @ ..] if !merged.is_empty() && !untried.is_empty() => {
            format!(
                "<p>Not tried after that: {}.</p>",
                escape_html(&keys(untried))
            )
        }
        _ => String::new(),
    };
    ClosingNote {
        task_id: rest.first().unwrap_or(lead).state.task.id,
        title: format!(
            "{} of {} {}s merged",
            merged.len(),
            members.len(),
            request_words(&lead.state.events).request
        ),
        body_html: format!(
            "{done}<p>{}</p>{untried}<p>Every task that is not merged stays open and keeps its own card. If two or more of them can still be merged together, a new card offers it.</p>",
            escape_html(&stop.explained(members))
        ),
    }
}
