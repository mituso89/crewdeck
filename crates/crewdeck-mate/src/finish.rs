use std::sync::Arc;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::{DirtyFile, DiscardUncommitted, Git};
use crewdeck_mcp::MateToolError;
use crewdeck_store::{LocalMergeDetails, Store};
use crewdeck_types::{
    AgentSession, Card, CardId, CardShape, DecisionOption, Project, Task, TaskEvent, TaskEventKind,
    TaskId, TaskState,
};

use crate::backend::{
    error_chain, escape_html, map_crew_error, map_store_error, open_session, read_store,
};

pub(crate) const LAND_OPTION: &str = "land";
pub(crate) const DISCARD_OPTION: &str = "discard";
pub(crate) const KEEP_OPTION: &str = "keep";
const SHORT_HEAD_CHARS: usize = 12;
const MAX_LISTED_COMMITS: usize = 4;
const MAX_LISTED_DIRTY_FILES: usize = 5;

pub(crate) enum PrepareLocalMerge {
    Ready,
    Waiting {
        task: Task,
        card: Box<Card>,
        posted: bool,
    },
    DirtyWorktree {
        files: Vec<DirtyFile>,
    },
    Finished {
        task: Task,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalMergeAnswer {
    NotLocal,
    Kept,
    Landed,
    Discarded,
    Refused,
}

struct LocalState {
    task: Task,
    project: Project,
    sessions: Vec<AgentSession>,
    cards: Vec<Card>,
    events: Vec<TaskEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalMergeCard {
    card_id: CardId,
    branch: String,
    base: String,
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
    ) -> Result<PrepareLocalMerge, MateToolError> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => {
                if git
                    .task_branch_exists(task_id)
                    .await
                    .map_err(|error| map_git_error(&error))?
                {
                    return Err(MateToolError::Refused(format!(
                        "the task worktree is missing but its branch still exists for task {task_id}; restore the worktree or remove the branch before settling"
                    )));
                }
                return Ok(PrepareLocalMerge::Ready);
            }
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        if let Some(card_id) = answered_without_outcome(&state, &inspection.head) {
            return self.finish_answered(task_id, card_id).await;
        }
        if !inspection.dirty_files.is_empty() {
            return Ok(PrepareLocalMerge::DirtyWorktree {
                files: inspection.dirty_files,
            });
        }
        if inspection.landed {
            return Ok(PrepareLocalMerge::Ready);
        }
        if inspection.ahead_of_base == 0 {
            return Ok(PrepareLocalMerge::Ready);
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
        let current = open
            .iter()
            .rev()
            .find(|(_, record)| record.head == inspection.head)
            .map(|(card, _)| card.id);
        let mut waiting_card = None;
        for (card, record) in open {
            if Some(card.id) == current {
                waiting_card = Some(Box::new(card));
            } else {
                let reason = if record.head == inspection.head {
                    "a newer local merge card replaced this one"
                } else {
                    "the task branch moved after this card was posted"
                };
                self.store
                    .writer()
                    .expire_decision(card.id, reason.to_owned())
                    .await
                    .map_err(map_store_error)?;
            }
        }
        if let Some(card) = waiting_card {
            let task = self.ensure_waiting(state.task).await?;
            return Ok(PrepareLocalMerge::Waiting {
                task,
                card,
                posted: false,
            });
        }

        let summary = git
            .change_summary(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        let card = self
            .store
            .writer()
            .emit_local_merge_card(
                task_id,
                format!("Merge {}?", state.task.title),
                merge_card_body(
                    &inspection.base,
                    &inspection.branch,
                    &inspection.head,
                    &summary,
                ),
                merge_card_shape(),
                LocalMergeDetails {
                    branch: inspection.branch.clone(),
                    base: inspection.base.clone(),
                    head: inspection.head.clone(),
                },
            )
            .await
            .map_err(map_store_error)?;
        let task = self.ensure_waiting(state.task).await?;
        Ok(PrepareLocalMerge::Waiting {
            task,
            card: Box::new(card),
            posted: true,
        })
    }

    async fn finish_answered(
        &self,
        task_id: TaskId,
        card_id: CardId,
    ) -> Result<PrepareLocalMerge, MateToolError> {
        let answer = self.answer_card(card_id).await?;
        let state = self.state(task_id).await?;
        if matches!(
            answer,
            LocalMergeAnswer::Landed | LocalMergeAnswer::Discarded
        ) {
            return Ok(PrepareLocalMerge::Finished { task: state.task });
        }
        let reason = local_refusal_reason(&state.events, card_id)
            .unwrap_or_else(|| "it was not carried out".to_owned());
        Err(MateToolError::Refused(format!(
            "the user already answered local merge card {card_id}, but crewdeck could not do it: {reason}"
        )))
    }

    pub(crate) async fn cleanup_landed(&self, task_id: TaskId) -> Result<(), MateToolError> {
        let state = self.state(task_id).await?;
        let git = self.git(&state.project);
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(crewdeck_git::Error::NotFound(_)) => return Ok(()),
            Err(error) => return Err(map_git_error(&error)),
        };
        let inspection = git
            .inspect(&worktree)
            .await
            .map_err(|error| map_git_error(&error))?;
        if inspection.landed {
            git.keep(task_id, &inspection.head)
                .await
                .map_err(|error| map_git_error(&error))?;
            if inspection.dirty_files.is_empty() {
                git.discard(&worktree, DiscardUncommitted::No)
                    .await
                    .map_err(|error| map_git_error(&error))?;
            }
        }
        Ok(())
    }

    pub(crate) async fn answer_card(
        &self,
        card_id: CardId,
    ) -> Result<LocalMergeAnswer, MateToolError> {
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
            return Err(MateToolError::Internal(format!(
                "local merge card {card_id} has not been answered"
            )));
        };
        match answer {
            KEEP_OPTION => {
                self.ensure_waiting(state.task).await?;
                Ok(LocalMergeAnswer::Kept)
            }
            LAND_OPTION | DISCARD_OPTION if has_local_refusal(&state.events, card_id) => {
                Ok(LocalMergeAnswer::Refused)
            }
            LAND_OPTION => self.land_answered(state, &card, &record).await,
            DISCARD_OPTION => self.discard_answered(state, &card, &record).await,
            other => Err(MateToolError::Internal(format!(
                "local merge card {card_id} has unexpected answer `{other}`"
            ))),
        }
    }

    async fn land_answered(
        &self,
        state: LocalState,
        card: &Card,
        record: &LocalMergeCard,
    ) -> Result<LocalMergeAnswer, MateToolError> {
        let git = self.git(&state.project);
        if !has_local_merged(&state.events, card.id) {
            let missing_cleanup = matches!(
                git.open_worktree(state.task.id).await,
                Err(crewdeck_git::Error::NotFound(_))
            ) && !git
                .task_branch_exists(state.task.id)
                .await
                .map_err(|error| map_git_error(&error))?;
            let already_merged = missing_cleanup
                && matches!(
                    git.base_contains(&record.base, &record.head).await,
                    Ok(true)
                );
            if !already_merged {
                let prepared = self
                    .prepare_answered_worktree(&git, state.task.id, record, true)
                    .await;
                let (worktree, inspection) = match prepared {
                    Ok(prepared) => prepared,
                    Err((reason, actual_head)) => {
                        return self.refuse(&state, card, record, actual_head, reason).await;
                    }
                };
                if let Err(error) = git.land_at(&worktree, &record.head).await {
                    let reason = error_chain(&error);
                    return self
                        .refuse(&state, card, record, Some(inspection.head), reason)
                        .await;
                }
            }
            git.keep(state.task.id, &record.head)
                .await
                .map_err(|error| {
                    MateToolError::Internal(format!(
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
        self.close_crew(&state.sessions).await?;
        remove_landed_worktree(&git, state.task.id).await?;
        self.settle_land(state.task.id).await?;
        Ok(LocalMergeAnswer::Landed)
    }

    async fn discard_answered(
        &self,
        state: LocalState,
        card: &Card,
        record: &LocalMergeCard,
    ) -> Result<LocalMergeAnswer, MateToolError> {
        let existing = local_discarded_kept_ref(&state.events, card.id);
        let kept_ref = if let Some(kept_ref) = existing {
            self.close_crew(&state.sessions).await?;
            kept_ref
        } else {
            let git = self.git(&state.project);
            let missing_cleanup = matches!(
                git.open_worktree(state.task.id).await,
                Err(crewdeck_git::Error::NotFound(_))
            ) && !git
                .task_branch_exists(state.task.id)
                .await
                .map_err(|error| map_git_error(&error))?;
            if missing_cleanup
                && let Some(kept) = git
                    .kept_containing(state.task.id, &record.head)
                    .await
                    .map_err(|error| map_git_error(&error))?
            {
                self.store
                    .writer()
                    .record_local_discarded(
                        state.task.id,
                        card.id,
                        local_merge_details(record),
                        kept.reference.clone(),
                    )
                    .await
                    .map_err(map_store_error)?;
                self.close_crew(&state.sessions).await?;
                self.settle_discard(state.task.id, &kept.reference).await?;
                return Ok(LocalMergeAnswer::Discarded);
            }
            let prepared = self
                .prepare_answered_worktree(&git, state.task.id, record, false)
                .await;
            let report = match prepared {
                Ok((worktree, _)) => {
                    if let Err(error) = self.close_crew(&state.sessions).await {
                        let reason = match error {
                            MateToolError::Refused(reason) | MateToolError::Internal(reason) => {
                                reason
                            }
                        };
                        return self
                            .refuse(&state, card, record, Some(record.head.clone()), reason)
                            .await;
                    }
                    match git
                        .discard_at(&worktree, &record.head, DiscardUncommitted::Yes)
                        .await
                    {
                        Ok(report) => report,
                        Err(error) => {
                            let reason = error_chain(&error);
                            return self
                                .refuse(&state, card, record, Some(record.head.clone()), reason)
                                .await;
                        }
                    }
                }
                Err((reason, actual_head)) => {
                    return self.refuse(&state, card, record, actual_head, reason).await;
                }
            };
            let kept_ref = report.kept.reference;
            self.store
                .writer()
                .record_local_discarded(
                    state.task.id,
                    card.id,
                    local_merge_details(record),
                    kept_ref.clone(),
                )
                .await
                .map_err(map_store_error)?;
            kept_ref
        };
        self.settle_discard(state.task.id, &kept_ref).await?;
        Ok(LocalMergeAnswer::Discarded)
    }

    async fn prepare_answered_worktree(
        &self,
        git: &Git,
        task_id: TaskId,
        record: &LocalMergeCard,
        require_clean: bool,
    ) -> Result<(crewdeck_git::TaskWorktree, crewdeck_git::Inspection), (String, Option<String>)>
    {
        let worktree = match git.open_worktree(task_id).await {
            Ok(worktree) => worktree,
            Err(error) => return Err((error_chain(&error), None)),
        };
        let inspection = match git.inspect(&worktree).await {
            Ok(inspection) => inspection,
            Err(error) => return Err((error_chain(&error), None)),
        };
        if inspection.head != record.head {
            return Err((
                "the task branch moved after this card was posted; ask the first mate to review the new head before landing or discarding it".to_owned(),
                Some(inspection.head),
            ));
        }
        if require_clean && !inspection.dirty_files.is_empty() {
            return Err((
                format!(
                    "the task worktree has uncommitted changes: {}",
                    dirty_file_list(&inspection.dirty_files)
                ),
                Some(inspection.head),
            ));
        }
        Ok((worktree, inspection))
    }

    async fn refuse(
        &self,
        state: &LocalState,
        card: &Card,
        record: &LocalMergeCard,
        actual_head: Option<String>,
        reason: String,
    ) -> Result<LocalMergeAnswer, MateToolError> {
        self.store
            .writer()
            .record_local_merge_refused(
                state.task.id,
                card.id,
                local_merge_details(record),
                actual_head,
                reason.clone(),
            )
            .await
            .map_err(map_store_error)?;
        let body = format!(
            "<p>{}</p><p>Nothing was merged or deleted. The task stays waiting, and its worktree and branch were left alone. The first mate was told and will ask again once the branch is ready.</p>",
            escape_html(&reason)
        );
        self.store
            .writer()
            .emit_card_without_resume(
                state.task.id,
                format!("Could not merge {}", state.task.title),
                body,
                CardShape::Note,
            )
            .await
            .map_err(map_store_error)?;
        self.ensure_waiting(state.task.clone()).await?;
        Ok(LocalMergeAnswer::Refused)
    }

    async fn close_crew(&self, sessions: &[AgentSession]) -> Result<(), MateToolError> {
        if let Some(session) = open_session(sessions) {
            match self.crew.close(session.id).await {
                Ok(()) | Err(crewdeck_crew::Error::SessionClosed(_)) => {}
                Err(error) => return Err(map_crew_error(error)),
            }
        }
        Ok(())
    }

    async fn settle_land(&self, task_id: TaskId) -> Result<(), MateToolError> {
        let body = format!(
            "<p>The task branch was fast-forwarded into the target branch on this machine, and the task worktree was cleaned up.</p><p>The landed work is also kept at <code>{}</code>.</p>",
            escape_html(&Git::kept_ref(task_id))
        );
        self.settle_done(task_id, "Merged", "the user chose Land", body)
            .await
    }

    async fn settle_discard(&self, task_id: TaskId, kept_ref: &str) -> Result<(), MateToolError> {
        let body = format!(
            "<p>The task worktree and branch were removed without merging them.</p><p>Recover the work, including any uncommitted changes, from kept ref <code>{}</code>.</p>",
            escape_html(kept_ref)
        );
        self.settle_done(task_id, "Discarded", "the user chose Discard", body)
            .await
    }

    async fn settle_done(
        &self,
        task_id: TaskId,
        receipt_kind: &str,
        reason: &str,
        body: String,
    ) -> Result<(), MateToolError> {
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

    async fn ensure_waiting(&self, task: Task) -> Result<Task, MateToolError> {
        match task.state {
            TaskState::Waiting => Ok(task),
            TaskState::Running => self
                .store
                .writer()
                .transition_task(
                    task.id,
                    TaskState::Waiting,
                    Some("the work is ready for a local merge decision".to_owned()),
                )
                .await
                .map_err(map_store_error),
            state => Err(MateToolError::Refused(format!(
                "task {} is {state} and cannot wait for a local merge decision",
                task.id
            ))),
        }
    }

    async fn state(&self, task_id: TaskId) -> Result<LocalState, MateToolError> {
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
            })
        })
        .await
    }

    async fn card_state(
        &self,
        card_id: CardId,
    ) -> Result<Option<(Card, LocalState)>, MateToolError> {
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
                },
            )))
        })
        .await
    }

    fn git(&self, project: &Project) -> Git {
        Git::new(
            project.repo_path.clone(),
            self.crew.worktrees_dir().to_path_buf(),
        )
    }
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
                head,
            } => Some(LocalMergeCard {
                card_id: *card_id,
                branch: branch.clone(),
                base: base.clone(),
                head: head.clone(),
            }),
            _ => None,
        })
        .collect()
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

fn answered_without_outcome(state: &LocalState, head: &str) -> Option<CardId> {
    local_merge_cards(&state.events)
        .into_iter()
        .rev()
        .filter(|record| record.head == head && !has_local_outcome(&state.events, record.card_id))
        .find(|record| {
            state.cards.iter().any(|card| {
                card.id == record.card_id
                    && matches!(decision_answer(card), Some(LAND_OPTION | DISCARD_OPTION))
            })
        })
        .map(|record| record.card_id)
}

fn local_refusal_reason(events: &[TaskEvent], card_id: CardId) -> Option<String> {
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

fn is_open_decision(card: &Card) -> bool {
    matches!(
        &card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: None,
            ..
        }
    )
}

fn decision_answer(card: &Card) -> Option<&str> {
    match &card.shape {
        CardShape::Decision {
            answer: Some(answer),
            ..
        } => Some(answer),
        _ => None,
    }
}

fn merge_card_shape() -> CardShape {
    CardShape::Decision {
        options: vec![
            DecisionOption {
                id: LAND_OPTION.to_owned(),
                label: "Land".to_owned(),
                recommended: true,
            },
            DecisionOption {
                id: DISCARD_OPTION.to_owned(),
                label: "Discard".to_owned(),
                recommended: false,
            },
            DecisionOption {
                id: KEEP_OPTION.to_owned(),
                label: "Keep for later".to_owned(),
                recommended: false,
            },
        ],
        answer: None,
        expired_at_ms: None,
    }
}

fn merge_card_body(
    base: &str,
    branch: &str,
    head: &str,
    summary: &crewdeck_git::ChangeSummary,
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
    format!(
        "<p>The crewmate finished this work on its own branch. Landing fast-forwards <code>{}</code> on this machine. Discarding removes the task branch and worktree. Either way the work stays recoverable from a kept ref.</p><p>What changed: {} {} touching {} {}.</p><ul>{}</ul><p class=\"faint\">branch <code>{}</code> · +{} -{} · head <code>{}</code></p>",
        escape_html(base),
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

async fn remove_landed_worktree(git: &Git, task_id: TaskId) -> Result<(), MateToolError> {
    let removed = match git.open_worktree(task_id).await {
        Ok(worktree) => git
            .discard(&worktree, DiscardUncommitted::No)
            .await
            .map(drop),
        Err(crewdeck_git::Error::NotFound(_)) => Ok(()),
        Err(error) => Err(error),
    };
    removed.map_err(|error| {
        MateToolError::Internal(format!(
            "the work merged but cleaning the task worktree failed: {}",
            error_chain(&error)
        ))
    })
}

fn map_git_error(error: &crewdeck_git::Error) -> MateToolError {
    match error {
        crewdeck_git::Error::Process { .. } | crewdeck_git::Error::Io(_) => {
            MateToolError::Internal(error_chain(error))
        }
        _ => MateToolError::Refused(error_chain(error)),
    }
}
