use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardId, CardPurpose, CardShape, FinishMode, LocalMergeAction, Task,
    TaskEventKind, TaskId, TaskState,
};
use rusqlite::{Transaction, params};
use uuid::Uuid;

use super::{
    AnswerFrom, CardDraft, Writer, answer_decision_in_tx, check_required, expire_decision_in_tx,
    insert_card, moving, required, validate_card_shape,
};
use crate::batches::{self, BatchState, BatchTask, MergeBatch, NewMergeBatch};
use crate::queries::{self, CardOrigin};
use crate::{Error, Result};

pub const LANDED_TOGETHER_REASON: &str =
    "the task already landed together with other tasks through their shared card";

const CHECKED_AGAIN_REASON: &str = "the required checks ran again";
const MOVED_AWAY_REASON: &str = "a task on this card moved to another computer";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosingNote {
    pub task_id: TaskId,
    pub title: String,
    pub body_html: String,
}

impl Writer {
    pub async fn open_merge_batch(
        &self,
        new: NewMergeBatch,
        replaced: impl Into<String>,
    ) -> Result<Option<MergeBatch>> {
        let replaced = required("replacement reason", replaced.into())?;
        check_required("merge batch target", &new.change.base)?;
        check_required("merge batch target head", &new.change.base_head)?;
        check_required("merge batch head", &new.change.head)?;
        let joined = new.tasks.iter().take_while(|task| task.left_out.is_none());
        let joined = joined.count();
        if joined < 2 || new.tasks.iter().skip(joined).any(|t| t.left_out.is_none()) {
            return Err(Error::Invalid(
                "a merge batch needs at least two tasks, listed before the ones left out"
                    .to_owned(),
            ));
        }
        self.write_batch(move |tx, now| {
            for task in &new.tasks {
                if queries::require_task(tx, task.task_id)?.project_id != new.change.project_id {
                    return Err(Error::Invalid(format!(
                        "task {} belongs to another project",
                        task.task_id
                    )));
                }
                if task.left_out.is_none() && moving::is_leaving(tx, task.task_id)? {
                    return Ok(None);
                }
            }
            for old in batches::open_batches(tx, new.change.project_id)? {
                if old.change.base != new.change.base {
                    continue;
                }
                if waits_to_land(tx, &old)? {
                    return Ok(None);
                }
                close_in_tx(tx, &old, BatchState::Replaced, &replaced, now)?;
            }
            insert_in_tx(tx, &new, now).map(Some)
        })
        .await
    }

    pub async fn close_merge_batch(&self, id: Uuid, reason: impl Into<String>) -> Result<bool> {
        let reason = required("closing reason", reason.into())?;
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            if batch.state != BatchState::Open || waits_to_land(tx, &batch)? {
                return Ok(false);
            }
            close_in_tx(tx, &batch, BatchState::Replaced, &reason, now)?;
            Ok(true)
        })
        .await
    }

    pub async fn post_merge_batch_card(
        &self,
        id: Uuid,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
    ) -> Result<Option<Card>> {
        let title = required("card title", title.into())?;
        let body_html = body_html.into();
        let (kind, options) = validate_card_shape(&shape)?;
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            if batch.state != BatchState::Open {
                return Ok(None);
            }
            if let Some(shown) = batch.card_id {
                if !queries::card(tx, shown)?.is_some_and(|card| card.offers(CHECK_AGAIN_OPTION)) {
                    return Ok(None);
                }
                expire_decision_in_tx(tx, shown, CHECKED_AGAIN_REASON, now)?;
            }
            let card = insert_card(
                tx,
                CardDraft {
                    id: CardId::new(),
                    task_id: lead_of(&batch)?,
                    title,
                    body_html,
                    shape,
                    kind,
                    options,
                    posted_by: CardOrigin::Assistant,
                    purpose: CardPurpose::Merge,
                    remember_command: None,
                    resume_on_resolve: false,
                },
                now,
            )?;
            tx.execute(
                "UPDATE merge_batches SET card_id = ?1 WHERE id = ?2",
                params![card.id.to_string(), id.to_string()],
            )?;
            queries::card(tx, card.id)
        })
        .await
    }

    pub async fn record_merge_batch_landed(&self, id: Uuid) -> Result<()> {
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            if batch.state == BatchState::Landed {
                return Ok(());
            }
            let card_id = require_card(&batch)?;
            set_state(tx, id, BatchState::Landed)?;
            for task in batch.joined() {
                queries::append_event(
                    tx,
                    task.task_id,
                    now,
                    TaskEventKind::LocalMerged {
                        card_id,
                        branch: task.branch.clone(),
                        base: batch.change.base.clone(),
                        head: task.head.clone(),
                    },
                )?;
                refuse_waiting_answers(tx, task.task_id, now)?;
                for card in queries::open_decisions(tx, task.task_id)? {
                    if card.purpose == CardPurpose::Merge {
                        expire_decision_in_tx(tx, card.id, LANDED_TOGETHER_REASON, now)?;
                    }
                }
            }
            Ok(())
        })
        .await
    }

    pub async fn record_merge_batch_refused(
        &self,
        id: Uuid,
        actual_head: Option<String>,
        reason: impl Into<String>,
    ) -> Result<()> {
        let reason = required("merge refusal reason", reason.into())?;
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            if matches!(batch.state, BatchState::Landed | BatchState::Refused) {
                return Err(Error::Invalid(format!(
                    "the batch on this card is already {}",
                    batch.state.as_str()
                )));
            }
            set_state(tx, id, BatchState::Refused)?;
            let lead = batch
                .joined()
                .next()
                .ok_or_else(|| Error::Corrupt(format!("merge batch {id} joins no task")))?;
            queries::append_event(
                tx,
                lead.task_id,
                now,
                TaskEventKind::LocalMergeRefused {
                    card_id: require_card(&batch)?,
                    branch: lead.branch.clone(),
                    base: batch.change.base.clone(),
                    expected_head: batch.change.head.clone(),
                    actual_head,
                    reason,
                    action: LocalMergeAction::Land,
                },
            )?;
            Ok(())
        })
        .await
    }

    pub async fn answer_card_in_batch(
        &self,
        id: Uuid,
        card_id: CardId,
        option_id: &'static str,
    ) -> Result<Card> {
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            let card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
                kind: "card",
                id: card_id.to_string(),
            })?;
            if batch.state != BatchState::Open
                || !waits_to_land(tx, &batch)?
                || !batch.joins(card.task_id)
            {
                return Err(Error::Invalid(format!(
                    "the shared card does not answer card {card_id}"
                )));
            }
            answer_decision_in_tx(
                tx,
                card_id,
                option_id.to_owned(),
                AnswerFrom::SharedCard,
                None,
                now,
            )
        })
        .await
    }

    pub async fn end_pull_request_batch(
        &self,
        id: Uuid,
        all_merged: bool,
        note: Option<ClosingNote>,
    ) -> Result<()> {
        self.write_batch(move |tx, now| {
            let batch = require_batch(tx, id)?;
            if batch.finish_mode != FinishMode::PullRequest {
                return Err(Error::Invalid(format!(
                    "merge batch {id} does not merge pull requests"
                )));
            }
            if batch.state != BatchState::Open {
                return Ok(());
            }
            let ended = if all_merged {
                BatchState::Landed
            } else {
                BatchState::Refused
            };
            set_state(tx, id, ended)?;
            if let Some(note) = note {
                queries::require_task(tx, note.task_id)?;
                let (kind, options) = validate_card_shape(&CardShape::Note)?;
                insert_card(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id: note.task_id,
                        title: note.title,
                        body_html: note.body_html,
                        shape: CardShape::Note,
                        kind,
                        options,
                        posted_by: CardOrigin::App,
                        purpose: CardPurpose::Note,
                        remember_command: None,
                        resume_on_resolve: false,
                    },
                    now,
                )?;
            }
            Ok(())
        })
        .await
    }

    async fn write_batch<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(op, move |_| {
            cards_version.send_modify(|version| *version += 1);
            inbox_version.send_modify(|version| *version += 1);
        })
        .await
    }
}

pub(super) fn refuse_answer_while_moving(tx: &Transaction<'_>, card_id: CardId) -> Result<()> {
    let Some(batch) = batches::batch_on_card(tx, card_id)? else {
        return Ok(());
    };
    for task in batch.joined() {
        if moving::is_leaving(tx, task.task_id)? {
            return Err(Error::Invalid(
                "a task on this card is on its way to another computer, so nothing can be done with these tasks together now"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

pub(super) fn is_landing_together(tx: &Transaction<'_>, task: &Task) -> Result<bool> {
    for batch in batches::open_batches(tx, task.project_id)? {
        if batch.joins(task.id) && waits_to_land(tx, &batch)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn close_batches_of(tx: &Transaction<'_>, task: &Task, now: i64) -> Result<()> {
    for batch in batches::open_batches(tx, task.project_id)? {
        if batch.joins(task.id) {
            close_in_tx(tx, &batch, BatchState::Replaced, MOVED_AWAY_REASON, now)?;
        }
    }
    Ok(())
}

fn require_batch(tx: &Transaction<'_>, id: Uuid) -> Result<MergeBatch> {
    batches::batch(tx, id)?.ok_or_else(|| Error::NotFound {
        kind: "merge batch",
        id: id.to_string(),
    })
}

fn require_card(batch: &MergeBatch) -> Result<CardId> {
    batch
        .card_id
        .ok_or_else(|| Error::Invalid(format!("merge batch {} has no card yet", batch.id)))
}

fn lead_of(batch: &MergeBatch) -> Result<TaskId> {
    batch
        .lead()
        .ok_or_else(|| Error::Corrupt(format!("merge batch {} joins no task", batch.id)))
}

fn set_state(tx: &Transaction<'_>, id: Uuid, state: BatchState) -> Result<()> {
    tx.execute(
        "UPDATE merge_batches SET state = ?1 WHERE id = ?2",
        params![state.as_str(), id.to_string()],
    )?;
    Ok(())
}

fn refuse_waiting_answers(tx: &Transaction<'_>, task_id: TaskId, now: i64) -> Result<()> {
    let events = queries::events(tx, task_id)?;
    for event in &events {
        let TaskEventKind::LocalMergeCardPosted {
            card_id,
            branch,
            base,
            head,
            ..
        } = &event.kind
        else {
            continue;
        };
        let has_outcome = events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::LocalMerged { card_id: ended, .. }
                    | TaskEventKind::LocalMergeRefused { card_id: ended, .. }
                    | TaskEventKind::LocalDiscarded { card_id: ended, .. }
                    if ended == card_id
            )
        });
        if has_outcome {
            continue;
        }
        let Some(CardShape::Decision {
            answer: Some(answer),
            ..
        }) = queries::card(tx, *card_id)?.map(|card| card.shape)
        else {
            continue;
        };
        let Some(action) = [LocalMergeAction::Land, LocalMergeAction::Discard]
            .into_iter()
            .find(|action| action.option_id() == answer)
        else {
            continue;
        };
        queries::append_event(
            tx,
            task_id,
            now,
            TaskEventKind::LocalMergeRefused {
                card_id: *card_id,
                branch: branch.clone(),
                base: base.clone(),
                expected_head: head.clone(),
                actual_head: None,
                reason: LANDED_TOGETHER_REASON.to_owned(),
                action,
            },
        )?;
    }
    Ok(())
}

fn waits_to_land(tx: &Transaction<'_>, batch: &MergeBatch) -> Result<bool> {
    let Some(card_id) = batch.card_id else {
        return Ok(false);
    };
    let answered = queries::card(tx, card_id)?.is_some_and(|card| {
        matches!(
            card.shape,
            CardShape::Decision {
                answer: Some(answer),
                ..
            } if answer != CHECK_AGAIN_OPTION
        )
    });
    if !answered || batch.finish_mode == FinishMode::PullRequest {
        return Ok(answered);
    }
    for task in batch.joined() {
        if matches!(
            queries::require_task(tx, task.task_id)?.state,
            TaskState::Done | TaskState::Failed | TaskState::Cancelled
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn close_in_tx(
    tx: &Transaction<'_>,
    batch: &MergeBatch,
    state: BatchState,
    reason: &str,
    now: i64,
) -> Result<()> {
    set_state(tx, batch.id, state)?;
    if let Some(card_id) = batch.card_id {
        expire_decision_in_tx(tx, card_id, reason, now)?;
    }
    Ok(())
}

fn insert_in_tx(tx: &Transaction<'_>, new: &NewMergeBatch, now: i64) -> Result<MergeBatch> {
    let id = Uuid::now_v7();
    tx.execute(
        "INSERT INTO merge_batches (id, project_id, base, base_head, head, state, created_at_ms, finish_mode)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id.to_string(),
            new.change.project_id.to_string(),
            new.change.base,
            new.change.base_head,
            new.change.head,
            BatchState::Open.as_str(),
            now,
            new.finish_mode.as_str()
        ],
    )?;
    for (position, task) in (0_i64..).zip(&new.tasks) {
        let BatchTask {
            task_id,
            branch,
            head,
            left_out,
        } = task;
        tx.execute(
            "INSERT INTO merge_batch_tasks (batch_id, position, task_id, branch, head, left_out)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.to_string(),
                position,
                task_id.to_string(),
                branch,
                head,
                left_out
            ],
        )?;
    }
    require_batch(tx, id)
}
