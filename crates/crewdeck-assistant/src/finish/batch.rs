use std::collections::BTreeMap;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::error_chain;
use crewdeck_forge::{HostWords, MERGE_OPTION_ID, OfferedMerge};
use crewdeck_git::{Combined, Git, JoinOutcome, Joining, TaskWorktree};
use crewdeck_mcp::AssistantToolError;
use crewdeck_store::{BatchState, BatchTask, MergeBatch, NewMergeBatch};
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardId, CardShape, CareLevel, CheckStanding, CommitIntoTarget,
    DecisionOption, FinishMode, Project, ProjectId, RequiredChecks, ReviewVerdict, SessionRole,
    SessionState, Task, TaskEvent, TaskEventKind, TaskId, verified_review_at,
};

use super::checks::failed_card_shape;
use super::{
    DISCARD_OPTION, LAND_OPTION, LocalFinish, LocalMergeAnswer, LocalMergeCard, LocalState,
    MAX_LISTED_DIRTY_FILES, PrepareFailure, SHORT_HEAD_CHARS, decision_answer, has_local_outcome,
    is_internal_git_error, is_open_decision, local_merge_cards, map_git_error, offers_land,
    open_local_merge_card, plural, review_html_at, unfinished_tasks,
};
use crate::backend::{escape_html, is_finished, map_store_error, read_store};
use crate::prompt::batch_reviewer_brief;
use crate::review::{GateOutcome, ReviewGate, ReviewSubject};

pub(crate) const CHANGED_REASON: &str =
    "the tasks that can go together, or their target branch, changed after this card was posted";
pub(crate) const NOT_TOGETHER_REASON: &str =
    "fewer than two of these tasks can go together now; each task has its own card";

pub(crate) struct Candidate {
    pub(crate) state: LocalState,
    record: LocalMergeCard,
    base_head: String,
    worktree: TaskWorktree,
    request: Option<u64>,
}

pub(crate) struct LeftOut {
    candidate: Candidate,
    reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Together {
    Land,
    Merge(HostWords),
}

impl Together {
    fn finish_mode(self) -> FinishMode {
        match self {
            Self::Land => FinishMode::Land,
            Self::Merge(_) => FinishMode::PullRequest,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::Merge(_) => "merge",
        }
    }

    fn option_id(self) -> &'static str {
        match self {
            Self::Land => LAND_OPTION,
            Self::Merge(_) => MERGE_OPTION_ID,
        }
    }

    fn title(self, count: usize) -> String {
        match self {
            Self::Land => format!("Land these {count} tasks together?"),
            Self::Merge(words) => format!("Merge these {count} {}s?", words.request),
        }
    }

    fn label(self, count: usize) -> String {
        match self {
            Self::Land => format!("Land {count} tasks"),
            Self::Merge(words) => format!("Merge {count} {}s", words.request),
        }
    }
}

impl Candidate {
    pub(crate) fn of_request(
        state: LocalState,
        worktree: TaskWorktree,
        offer: &OfferedMerge,
        target: &str,
    ) -> Self {
        Self {
            record: LocalMergeCard {
                card_id: offer.card_id,
                posted_seq: 0,
                branch: worktree.branch.clone(),
                base: offer.base.clone(),
                base_head: Some(target.to_owned()),
                head: offer.head.clone(),
            },
            base_head: target.to_owned(),
            worktree,
            request: Some(offer.number),
            state,
        }
    }

    pub(crate) fn are_all_of(candidates: &[Self], batch: &MergeBatch) -> bool {
        candidates.len() == batch.tasks.len()
            && candidates.iter().all(|one| {
                one.base_head == batch.change.base_head
                    && batch.tasks.iter().any(|task| one.is_on(task))
            })
    }

    pub(crate) fn change(&self) -> CommitIntoTarget {
        CommitIntoTarget {
            project_id: self.state.project.id,
            base: self.record.base.clone(),
            base_head: self.base_head.clone(),
            head: self.record.head.clone(),
        }
    }

    pub(crate) fn split_as(
        candidates: Vec<Self>,
        batch: &MergeBatch,
    ) -> Result<(Vec<Self>, Vec<LeftOut>), Vec<Self>> {
        if !Self::are_all_of(&candidates, batch) {
            return Err(candidates);
        }
        let known = |candidate: &Self| batch.tasks.iter().find(|task| candidate.is_on(task));
        let (mut joined, mut left_out) = (Vec::new(), Vec::new());
        for candidate in candidates {
            match known(&candidate).and_then(|task| task.left_out.clone()) {
                Some(reason) => left_out.push(LeftOut { candidate, reason }),
                None => joined.push(candidate),
            }
        }
        Ok((joined, left_out))
    }

    pub(crate) fn is_on(&self, task: &BatchTask) -> bool {
        task.task_id == self.state.task.id && task.head == self.record.head
    }

    fn key(&self) -> String {
        key_of(&self.state)
    }

    fn batch_task(&self, left_out: Option<String>) -> BatchTask {
        BatchTask {
            task_id: self.state.task.id,
            branch: self.record.branch.clone(),
            head: self.record.head.clone(),
            left_out,
        }
    }
}

pub(crate) fn key_of(state: &LocalState) -> String {
    state.project.task_key(state.task.number)
}

pub(crate) fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl<C> LocalFinish<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    pub(crate) async fn offer_batches(
        &self,
        project_id: ProjectId,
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
        let git = self.git(&project);
        let mut waiting = BTreeMap::<String, Vec<Candidate>>::new();
        let open = batches_of(open, FinishMode::Land);
        if project.finish_mode == FinishMode::Land {
            for task in tasks {
                let state = self.state(task.id).await?;
                match candidate(&git, state).await {
                    Ok(Some(found)) => waiting
                        .entry(found.record.base.clone())
                        .or_default()
                        .push(found),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, task_id = %task.id, "a finished task could not be checked for landing together");
                    }
                }
            }
        }
        for batch in &open {
            if !waiting.contains_key(&batch.change.base) {
                self.withdraw(&git, batch, NOT_TOGETHER_REASON).await?;
            }
        }
        let mut news = Vec::new();
        for (base, candidates) in waiting {
            let current = open.iter().find(|batch| batch.change.base == base);
            let mut joining = Vec::new();
            let mut left_out = Vec::new();
            for candidate in candidates {
                match git
                    .check_landable(&candidate.worktree, &candidate.record.head)
                    .await
                {
                    Ok(()) => joining.push(candidate),
                    Err(error) => left_out.push(LeftOut {
                        candidate,
                        reason: error_chain(&error),
                    }),
                }
            }
            match self
                .offer_batch(&project, &git, Together::Land, joining, left_out, current)
                .await
            {
                Ok(offered) => news.extend(offered),
                Err(error) => {
                    tracing::warn!(?error, %project_id, base, "offering finished tasks to land together failed");
                }
            }
        }
        Ok(news)
    }

    pub(crate) async fn offer_batch(
        &self,
        project: &Project,
        git: &Git,
        together: Together,
        joining: Vec<Candidate>,
        mut left_out: Vec<LeftOut>,
        current: Option<&MergeBatch>,
    ) -> Result<Option<String>, AssistantToolError> {
        let combined = match combine(git, together, &joining).await {
            Ok(combined) => combined,
            Err(error) => {
                self.withdraw_any(git, current).await?;
                return Ok(Some(format!(
                    "The finished tasks could not be offered on one card: {}. Each task keeps its own merge card.",
                    error_chain(&error)
                )));
            }
        };
        let Some(Combined { head, outcomes }) = combined else {
            self.withdraw_any(git, current).await?;
            return Ok(None);
        };
        let mut joined = Vec::new();
        for (candidate, outcome) in joining.into_iter().zip(outcomes) {
            match outcome {
                JoinOutcome::Joined => joined.push(candidate),
                JoinOutcome::Conflicts(files) => left_out.push(LeftOut {
                    candidate,
                    reason: conflict_reason(&files),
                }),
            }
        }
        let [lead, _, ..] = joined.as_slice() else {
            self.withdraw_any(git, current).await?;
            return Ok(None);
        };
        let new = NewMergeBatch {
            finish_mode: together.finish_mode(),
            change: CommitIntoTarget {
                project_id: project.id,
                base: lead.record.base.clone(),
                base_head: lead.base_head.clone(),
                head,
            },
            tasks: joined
                .iter()
                .map(|candidate| candidate.batch_task(None))
                .chain(
                    left_out
                        .iter()
                        .map(|left| left.candidate.batch_task(Some(left.reason.clone()))),
                )
                .collect(),
        };
        let batch = match current.filter(|batch| batch.offers_the_same_as(&new)) {
            Some(batch) => batch.clone(),
            None => {
                git.keep_batch(&new.change.head)
                    .await
                    .map_err(|error| map_git_error(&error))?;
                let head = new.change.head.clone();
                let opened = self
                    .store
                    .writer()
                    .open_merge_batch(new, CHANGED_REASON)
                    .await
                    .map_err(map_store_error)?;
                let Some(batch) = opened else {
                    if current.is_none_or(|batch| batch.change.head != head) {
                        git.release_batch(&head)
                            .await
                            .map_err(|error| map_git_error(&error))?;
                    }
                    return Ok(None);
                };
                if let Some(old) = current {
                    self.let_go(git, old, Some(&batch.change.head)).await;
                }
                batch
            }
        };
        self.advance(project, git, together, &batch, &joined, &left_out)
            .await
            .map(Some)
    }

    pub(crate) async fn advance(
        &self,
        project: &Project,
        git: &Git,
        together: Together,
        batch: &MergeBatch,
        joined: &[Candidate],
        left_out: &[LeftOut],
    ) -> Result<String, AssistantToolError> {
        let keys = listed(&joined.iter().map(Candidate::key).collect::<Vec<_>>());
        let verb = together.verb();
        let offers = |card: &Card| card.offers(together.option_id());
        let [lead, ..] = joined else {
            return Err(AssistantToolError::Internal(
                "a merge batch without tasks cannot be offered".to_owned(),
            ));
        };
        let offered = match batch.card_id {
            Some(card_id) => read_store(&self.store, move |reader| reader.card(card_id))
                .await?
                .filter(|card| offers(card) || is_open_decision(card)),
            None => None,
        };
        let needs_card = !offered.as_ref().is_some_and(offers);
        let mut checks_html = String::new();
        if needs_card {
            let (checks, _) = self
                .store
                .writer()
                .start_checks(lead.state.task.id, batch.change.clone(), false)
                .await
                .map_err(map_store_error)?;
            match checks.standing() {
                CheckStanding::Passed => checks_html = checks.html(),
                CheckStanding::Missing | CheckStanding::Waiting => {
                    return Ok(format!(
                        "crewdeck now runs the required checks of this project on {keys} joined into one commit. When they pass, it goes on to offer one card to {verb} them together. Each task keeps its own merge card. You need to do nothing for this."
                    ));
                }
                CheckStanding::Failed => {
                    let body = failed_batch_body(verb, batch, joined, &checks);
                    if offered.is_none_or(|card| card.body_html != body) {
                        self.store
                            .writer()
                            .post_merge_batch_card(
                                batch.id,
                                format!("These {} tasks do not pass together", joined.len()),
                                body,
                                failed_card_shape(false),
                            )
                            .await
                            .map_err(map_store_error)?;
                    }
                    return Ok(format!(
                        "The required checks did not pass on {keys} joined into one commit, so these tasks cannot {verb} together now. A card tells the user. Each task keeps its own merge card. You need to do nothing for this."
                    ));
                }
            }
        }
        let mut review = None;
        if needs_card && project.care == CareLevel::Default {
            let lead_id = lead.state.task.id;
            let head = batch.change.head.clone();
            let (sessions, models) = read_store(&self.store, move |reader| {
                reader.review_builders(lead_id, &head)
            })
            .await?;
            let tasks = joined
                .iter()
                .map(|candidate| (candidate.key(), &candidate.state.task))
                .collect::<Vec<_>>();
            let passed_checks = self.required_checks(&batch.change).await?;
            let gate = ReviewGate::new(
                &self.crew,
                &self.store,
                project,
                &sessions,
                &lead.state.events,
                &models,
            );
            let outcome = gate
                .review_of(
                    ReviewSubject {
                        task: &lead.state.task,
                        git,
                        dir: &lead.worktree.path,
                        change: &batch.change,
                    },
                    |request, material| {
                        batch_reviewer_brief(&tasks, &passed_checks, request, material)
                    },
                )
                .await;
            match outcome {
                Ok(GateOutcome::Pass) => {}
                Ok(GateOutcome::Waiting(_)) => {
                    return Ok(format!(
                        "An independent review now looks at {keys} joined into one commit. When it reports, crewdeck posts one card to {verb} them together. Each task keeps its own merge card. You need to do nothing for this."
                    ));
                }
                Err(AssistantToolError::Refused(reason) | AssistantToolError::Internal(reason)) => {
                    return Ok(format!(
                        "{keys} could {verb} together, but crewdeck does not offer that yet: {reason}. Each task keeps its own merge card."
                    ));
                }
            }
            review = verified_review_at(&lead.state.events, &sessions, &models, &batch.change.head)
                .map(|(reviewer, review)| (review.summary_html(reviewer.agent), review.verdict));
        }
        if needs_card {
            let shown = review.as_ref().map(|(html, _)| html.as_str());
            let lead_html = format!("{}{checks_html}", shown.unwrap_or_default());
            let body = batch_card_body(git, together, batch, joined, left_out, &lead_html).await?;
            let recommended = review
                .as_ref()
                .is_none_or(|(_, verdict)| *verdict == ReviewVerdict::LooksGood);
            self.store
                .writer()
                .post_merge_batch_card(
                    batch.id,
                    together.title(joined.len()),
                    body,
                    batch_card_shape(together, joined.len(), recommended),
                )
                .await
                .map_err(map_store_error)?;
        }
        Ok(format!(
            "One card offers to {verb} {keys} together. Each task also keeps its own merge card, and the user picks. You need to do nothing for this."
        ))
    }

    pub(crate) async fn withdraw_any(
        &self,
        git: &Git,
        batch: Option<&MergeBatch>,
    ) -> Result<(), AssistantToolError> {
        match batch {
            Some(batch) => self.withdraw(git, batch, NOT_TOGETHER_REASON).await,
            None => Ok(()),
        }
    }

    pub(crate) async fn withdraw(
        &self,
        git: &Git,
        batch: &MergeBatch,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        let closed = self
            .store
            .writer()
            .close_merge_batch(batch.id, reason)
            .await
            .map_err(map_store_error)?;
        if closed {
            self.let_go(git, batch, None).await;
        }
        Ok(())
    }

    pub(super) async fn withdraw_batches(
        &self,
        project: &Project,
        base: &str,
        reason: &str,
    ) -> Result<(), AssistantToolError> {
        let project_id = project.id;
        let open = read_store(&self.store, move |reader| {
            reader.open_merge_batches(project_id)
        })
        .await?;
        let git = self.git(project);
        for batch in batches_of(open, FinishMode::Land)
            .iter()
            .filter(|batch| batch.change.base == base)
        {
            self.withdraw(&git, batch, reason).await?;
        }
        Ok(())
    }

    pub(crate) async fn let_go(&self, git: &Git, batch: &MergeBatch, still_used: Option<&str>) {
        if still_used == Some(batch.change.head.as_str()) {
            return;
        }
        if let Some(lead) = batch.lead()
            && let Err(error) = self
                .store
                .writer()
                .stop_checks(lead, batch.change.head.clone())
                .await
        {
            tracing::warn!(%error, batch_id = %batch.id, "the checks of a replaced merge batch could not be stopped");
        }
        if let Err(error) = self.stop_batch_review(batch).await {
            tracing::warn!(?error, batch_id = %batch.id, "the review of a replaced merge batch could not be stopped");
        }
        if let Err(error) = git.release_batch(&batch.change.head).await {
            tracing::warn!(%error, batch_id = %batch.id, "the ref of a finished merge batch could not be removed");
        }
    }

    async fn stop_batch_review(&self, batch: &MergeBatch) -> Result<(), AssistantToolError> {
        let Some(lead) = batch.lead() else {
            return Ok(());
        };
        let (events, mut sessions) = read_store(&self.store, move |reader| {
            Ok((reader.events(lead)?, reader.sessions(lead)?))
        })
        .await?;
        sessions.retain(|session| {
            session.role == SessionRole::Reviewer
                && session.state == SessionState::Active
                && events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::ReviewRequested { session_id, request }
                            if *session_id == session.id && request.head == batch.change.head
                    )
                })
        });
        self.close_crew(&sessions).await
    }

    pub(crate) async fn finish_answered_batch(
        &self,
        task_id: TaskId,
    ) -> Result<Option<Task>, AssistantToolError> {
        let answered = read_store(&self.store, move |reader| {
            let Some(task) = reader.task(task_id)? else {
                return Ok(None);
            };
            for batch in reader.open_merge_batches(task.project_id)? {
                if batch.joins(task_id)
                    && let Some(card_id) = batch.card_id
                    && let Some(card) = reader.card(card_id)?
                    && decision_answer(&card) == Some(LAND_OPTION)
                {
                    return Ok(Some(card_id));
                }
            }
            Ok(None)
        })
        .await?;
        let Some(card_id) = answered else {
            return Ok(None);
        };
        match self.answer_batch(card_id).await? {
            Some(LocalMergeAnswer::LandedTogether) => self.current_task(task_id).await.map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) async fn answer_batch(
        &self,
        card_id: CardId,
    ) -> Result<Option<LocalMergeAnswer>, AssistantToolError> {
        let found = read_store(&self.store, move |reader| {
            Ok((reader.merge_batch_on_card(card_id)?, reader.card(card_id)?))
        })
        .await?;
        let (Some(batch), Some(card)) = found else {
            return Ok(None);
        };
        if decision_answer(&card) == Some(CHECK_AGAIN_OPTION) {
            if batch.state == BatchState::Open
                && let Some(lead) = batch.lead()
            {
                self.store
                    .writer()
                    .start_checks(lead, batch.change, true)
                    .await
                    .map_err(map_store_error)?;
            }
            return Ok(Some(LocalMergeAnswer::CheckedAgain { waiting: true }));
        }
        if decision_answer(&card) != Some(LAND_OPTION) {
            return Err(AssistantToolError::Internal(format!(
                "the card {card_id} for landing tasks together has no answer that crewdeck knows"
            )));
        }
        if batch.state == BatchState::Refused {
            return Ok(Some(LocalMergeAnswer::Refused));
        }
        let mut members = Vec::new();
        for task in batch.joined() {
            members.push((self.state(task.task_id).await?, task.head.clone()));
        }
        let Some((lead, _)) = members.first() else {
            return Err(AssistantToolError::Internal(format!(
                "the card {card_id} names no task to land"
            )));
        };
        let git = self.git(&lead.project);
        if batch.state != BatchState::Landed {
            if let Some((reason, actual_head)) =
                self.land_batch(&git, &batch, &card, &members).await?
            {
                self.refuse_batch(&git, &batch, lead, reason, actual_head)
                    .await?;
                return Ok(Some(LocalMergeAnswer::Refused));
            }
            crewdeck_types::crash_point("assistant.land.after-merge");
            for (state, head) in &members {
                git.keep(state.task.id, head).await.map_err(|error| {
                    AssistantToolError::Internal(format!(
                        "the work merged but keeping its ref failed: {}",
                        error_chain(&error)
                    ))
                })?;
            }
            self.store
                .writer()
                .record_merge_batch_landed(batch.id)
                .await
                .map_err(map_store_error)?;
        }
        self.refresh_overtaken_cards(&lead.task, &batch.change.base)
            .await?;
        self.finish_members(&git, &members).await?;
        self.let_go(&git, &batch, None).await;
        Ok(Some(LocalMergeAnswer::LandedTogether))
    }

    async fn land_batch(
        &self,
        git: &Git,
        batch: &MergeBatch,
        card: &Card,
        members: &[(LocalState, String)],
    ) -> Result<Option<(String, Option<String>)>, AssistantToolError> {
        if matches!(
            git.base_contains(&batch.change.base, &batch.change.head)
                .await,
            Ok(true)
        ) {
            return Ok(None);
        }
        if batch.state == BatchState::Replaced {
            return Ok(Some((CHANGED_REASON.to_owned(), None)));
        }
        let land_answered = members
            .iter()
            .find_map(|(state, _)| answered_at(&state.events, card.id));
        if let Some((state, _)) = members.iter().find(|(state, _)| {
            discard_waits_since(state).is_some_and(|at| Some(at) < land_answered)
        }) {
            return Ok(Some((
                format!(
                    "{}: Discard was chosen on its own card before Land was chosen on this one, so these tasks cannot land together",
                    key_of(state)
                ),
                None,
            )));
        }
        let mut worktrees = Vec::new();
        for ((state, head), task) in members.iter().zip(batch.joined()) {
            let record = LocalMergeCard {
                card_id: card.id,
                posted_seq: 0,
                branch: task.branch.clone(),
                base: batch.change.base.clone(),
                base_head: Some(batch.change.base_head.clone()),
                head: head.clone(),
            };
            let prepared = self
                .prepare_answered_worktree(git, state.task.id, &record, state.project.care)
                .await;
            match prepared {
                Ok((worktree, _)) => worktrees.push((worktree, head.clone())),
                Err(PrepareFailure::Internal(reason)) => {
                    return Err(AssistantToolError::Internal(reason));
                }
                Err(PrepareFailure::Refused {
                    reason,
                    actual_head,
                }) => return Ok(Some((format!("{}: {reason}", key_of(state)), actual_head))),
            }
        }
        if let Some((lead, _)) = members.first()
            && lead.project.care == CareLevel::Default
        {
            let (lead_id, head) = (lead.task.id, batch.change.head.clone());
            let (sessions, models) = read_store(&self.store, move |reader| {
                reader.review_builders(lead_id, &head)
            })
            .await?;
            if verified_review_at(&lead.events, &sessions, &models, &batch.change.head).is_none() {
                return Ok(Some((
                    format!(
                        "the combined commit {} has no matching review; a new review is needed before the tasks can land together",
                        short(&batch.change.head)
                    ),
                    None,
                )));
            }
        }
        if let Some(reason) = self.held_back_by_checks(&batch.change).await? {
            return Ok(Some((reason, None)));
        }
        match git
            .land_batch(&worktrees, &batch.change.head, &batch.change.base_head)
            .await
        {
            Ok(_) => Ok(None),
            Err(error) if is_internal_git_error(&error) => {
                Err(AssistantToolError::Internal(error_chain(&error)))
            }
            Err(error) => Ok(Some((
                error_chain(&error),
                error.moved_head().map(str::to_owned),
            ))),
        }
    }

    async fn finish_members(
        &self,
        git: &Git,
        members: &[(LocalState, String)],
    ) -> Result<(), AssistantToolError> {
        let mut failed = Vec::new();
        for (state, head) in members {
            if is_finished(state.task.state) {
                continue;
            }
            let others = members
                .iter()
                .filter(|(other, _)| other.task.id != state.task.id)
                .map(|(other, _)| key_of(other))
                .collect::<Vec<_>>();
            if let Err(error) = self.finish_member(git, state, head, &others).await {
                let (AssistantToolError::Refused(reason) | AssistantToolError::Internal(reason)) =
                    error;
                failed.push(format!("{}: {reason}", key_of(state)));
            }
        }
        if failed.is_empty() {
            return Ok(());
        }
        Err(AssistantToolError::Internal(format!(
            "all the tasks on the card merged, but cleaning up after some of them failed: {}; call settle_task with outcome done for each of these tasks",
            failed.join("; ")
        )))
    }

    async fn finish_member(
        &self,
        git: &Git,
        state: &LocalState,
        head: &str,
        others: &[String],
    ) -> Result<(), AssistantToolError> {
        self.close_crew(&state.sessions).await?;
        git.discard_task(state.task.id, head, crewdeck_git::DiscardUncommitted::No)
            .await
            .map_err(|error| map_git_error(&error))?;
        let body = format!(
            "<p>The task landed together with {}. Its commits are now in the target branch on this machine, joined by a merge commit, and the task worktree was cleaned up.</p><p>The landed work is also kept at <code>{}</code>. Kept refs do not include ignored files; any present in the task worktree were removed with it.</p>",
            escape_html(&listed(others)),
            escape_html(&Git::kept_ref(state.task.id)),
        );
        self.settle_done(state.task.id, "Merged", "the user chose Land", body)
            .await
    }

    async fn refuse_batch(
        &self,
        git: &Git,
        batch: &MergeBatch,
        lead: &LocalState,
        reason: String,
        actual_head: Option<String>,
    ) -> Result<(), AssistantToolError> {
        let body = format!(
            "<p>{}</p><p>This card merged and deleted nothing. Every task on it that is not finished stays waiting, and you can still land or discard it on its own. If the waiting tasks can land together, a new card offers it.</p>",
            escape_html(&reason)
        );
        self.store
            .writer()
            .record_merge_batch_refused(batch.id, actual_head, reason)
            .await
            .map_err(map_store_error)?;
        self.let_go(git, batch, None).await;
        self.store
            .writer()
            .emit_card_without_resume(
                lead.task.id,
                format!("Could not land {} tasks together", batch.joined().count()),
                body,
                CardShape::Note,
            )
            .await
            .map_err(map_store_error)?;
        if !is_finished(lead.task.state) {
            self.ensure_waiting(lead.task.id).await?;
        }
        Ok(())
    }
}

pub(crate) fn batches_of(mut open: Vec<MergeBatch>, mode: FinishMode) -> Vec<MergeBatch> {
    open.retain(|batch| batch.finish_mode == mode);
    open
}

fn failed_batch_body(
    verb: &str,
    batch: &MergeBatch,
    joined: &[Candidate],
    checks: &RequiredChecks,
) -> String {
    let tasks = joined
        .iter()
        .map(|candidate| {
            format!(
                "<li><b>{}</b> {}</li>",
                escape_html(&candidate.key()),
                escape_html(&candidate.state.task.title)
            )
        })
        .collect::<String>();
    let base = escape_html(&batch.change.base);
    format!(
        "<p>Each of these finished tasks is ready on its own card, but joined into one commit they do not pass every required check, so they cannot {verb} together:</p><ul>{tasks}</ul>{}<p class=\"faint\">combined commit <code>{}</code> · onto <code>{base}</code> at <code>{}</code></p><p>Check again runs the checks that did not pass once more. Or {verb} one task on its own card first; the next one is then checked together with it.</p>",
        checks.html(),
        escape_html(&short(&batch.change.head)),
        escape_html(&short(&batch.change.base_head)),
    )
}

pub(crate) fn answered_at(events: &[TaskEvent], card_id: CardId) -> Option<i64> {
    events.iter().find_map(|event| match &event.kind {
        TaskEventKind::DecisionAnswered {
            card_id: answered, ..
        } if *answered == card_id => Some(event.seq),
        _ => None,
    })
}

fn discard_waits_since(state: &LocalState) -> Option<i64> {
    local_merge_cards(&state.events)
        .into_iter()
        .filter(|record| !has_local_outcome(&state.events, record.card_id))
        .filter(|record| {
            state.cards.iter().any(|card| {
                card.id == record.card_id && decision_answer(card) == Some(DISCARD_OPTION)
            })
        })
        .find_map(|record| answered_at(&state.events, record.card_id))
}

async fn candidate(git: &Git, state: LocalState) -> crewdeck_git::Result<Option<Candidate>> {
    let Some((_, record)) =
        open_local_merge_card(&state.cards, &state.events).filter(|(card, _)| offers_land(card))
    else {
        return Ok(None);
    };
    let worktree = git.open_worktree(state.task.id).await?;
    let inspection = git.inspect(&worktree).await?;
    let ready = !inspection.landed
        && inspection.can_fast_forward
        && inspection.dirty_files.is_empty()
        && inspection.head == record.head
        && inspection.base == record.base
        && record.base_head.as_deref() == Some(inspection.base_head.as_str())
        && (state.project.care == CareLevel::Quick
            || review_html_at(&state, &record.head).is_some());
    Ok(ready.then(|| Candidate {
        state,
        record,
        base_head: inspection.base_head,
        worktree,
        request: None,
    }))
}

async fn combine(
    git: &Git,
    together: Together,
    joining: &[Candidate],
) -> crewdeck_git::Result<Option<Combined>> {
    let [first, _, ..] = joining else {
        return Ok(None);
    };
    let tasks = joining
        .iter()
        .map(|candidate| {
            let title = candidate.state.task.title.split_whitespace();
            Joining {
                head: candidate.record.head.clone(),
                message: format!(
                    "Merge {}: {}",
                    candidate.key(),
                    title.collect::<Vec<_>>().join(" ")
                ),
            }
        })
        .collect::<Vec<_>>();
    match together {
        Together::Land => git.combine(&first.base_head, &tasks).await,
        Together::Merge(_) => git.combine_squashed(&first.base_head, &tasks).await,
    }
    .map(Some)
}

fn conflict_reason(files: &[String]) -> String {
    let mut shown = files
        .iter()
        .take(MAX_LISTED_DIRTY_FILES)
        .cloned()
        .collect::<Vec<_>>();
    if files.len() > MAX_LISTED_DIRTY_FILES {
        shown.push(format!("{} more", files.len() - MAX_LISTED_DIRTY_FILES));
    }
    if shown.is_empty() {
        "its changes conflict with the tasks above".to_owned()
    } else {
        format!(
            "its changes conflict with the tasks above in {}",
            listed(&shown)
        )
    }
}

pub(crate) fn short(commit: &str) -> String {
    commit.chars().take(SHORT_HEAD_CHARS).collect()
}

fn batch_card_shape(together: Together, count: usize, recommended: bool) -> CardShape {
    CardShape::Decision {
        options: vec![DecisionOption {
            id: together.option_id().to_owned(),
            label: together.label(count),
            recommended,
        }],
        answer: None,
        expired_at_ms: None,
    }
}

async fn batch_card_body(
    git: &Git,
    together: Together,
    batch: &MergeBatch,
    joined: &[Candidate],
    left_out: &[LeftOut],
    lead_html: &str,
) -> Result<String, AssistantToolError> {
    let mut tasks = String::new();
    for candidate in joined {
        let commits = git
            .commits(&batch.change.base_head, &candidate.record.head)
            .await
            .map_err(|error| map_git_error(&error))?;
        let commits = commits
            .iter()
            .map(|commit| {
                format!(
                    "<li><code>{}</code> {}</li>",
                    escape_html(&short(&commit.id)),
                    escape_html(&commit.subject)
                )
            })
            .collect::<String>();
        tasks.push_str(&format!(
            "<li><b>{}</b> {}{}<ul>{commits}</ul></li>",
            escape_html(&candidate.key()),
            escape_html(&candidate.state.task.title),
            match (together, candidate.request) {
                (Together::Merge(words), Some(number)) =>
                    format!(" · {} {}{number}", words.request, words.number_mark),
                _ => String::new(),
            },
        ));
    }
    let left_out = if left_out.is_empty() {
        String::new()
    } else {
        let items = left_out
            .iter()
            .map(|LeftOut { candidate, reason }| {
                format!(
                    "<li><b>{}</b> {}: {}</li>",
                    escape_html(&candidate.key()),
                    escape_html(&candidate.state.task.title),
                    escape_html(reason)
                )
            })
            .collect::<String>();
        format!("<p>Left out, still on their own cards:</p><ul>{items}</ul>")
    };
    let changed = git
        .changed_files(&batch.change.base_head, &batch.change.head)
        .await
        .map_err(|error| map_git_error(&error))?;
    let lines = |of: fn(&crewdeck_git::LineCounts) -> u64| {
        changed
            .iter()
            .filter_map(|file| file.counts.as_ref().map(of))
            .fold(0, u64::saturating_add)
    };
    let base = escape_html(&batch.change.base);
    let (lead, end) = match together {
        Together::Land => (
            format!(
                "These finished tasks fit together. Landing puts exactly these commits into <code>{base}</code>:"
            ),
            format!(
                "Each task gets one merge commit, and its own commits land unchanged. <code>{base}</code> moves forward on this machine, and every task then finishes with its own record. If anything on this card moved, nothing lands. To land or discard one task alone, use its own card."
            ),
        ),
        Together::Merge(HostWords { host, request, .. }) => (
            format!(
                "These {request}s fit together. One press merges exactly these commits into <code>{base}</code> on {host}, one {request} after another:"
            ),
            format!(
                "Each {request} becomes one squashed commit, in this order. If anything on this card moved before you press, nothing is merged. crewdeck stops at the first {request} that cannot be merged; the ones before it stay merged, and the rest keep their own cards. Your own checkout is not changed; pull to get the merged work. After its merge, each task's worktree and branch on this computer are removed, with any ignored files in them. To merge or discard one task alone, use its own card."
            ),
        ),
    };
    Ok(format!(
        "{lead_html}<p>{lead}</p><ul>{tasks}</ul>{left_out}<p class=\"faint\">{} {} · +{} -{} · combined commit <code>{}</code> · onto <code>{base}</code> at <code>{}</code></p><p>{end}</p>",
        changed.len(),
        plural(changed.len(), "file", "files"),
        lines(|counts| counts.added),
        lines(|counts| counts.removed),
        escape_html(&short(&batch.change.head)),
        escape_html(&short(&batch.change.base_head)),
    ))
}
