use crewdeck_types::{
    CHECK_AGAIN_OPTION, CardId, CardShape, InboxMessageBody, InboxRecipient, MoveStart, MovedHere,
    ProjectId, Task, TaskEvent, TaskEventKind, TaskId, TaskState, moved_here, unsettled_move,
};
use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{batches, insert_task_in_tx, required, settle_task_in_tx, transition_task_in_tx};
use crate::{AttachmentFile, Error, Reader, Result, Writer, attachments, queries};

const MOVED_REASON: &str = "the user moved it to another computer";

pub struct NewMovedTask {
    pub project_id: ProjectId,
    pub title: String,
    pub brief: String,
    pub moved: MovedHere,
    pub files: Vec<AttachmentFile>,
}

fn latest_step(conn: &Connection, task_id: TaskId) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(body, '$.type') FROM task_events
             WHERE task_id = ?1
               AND json_extract(body, '$.type') IN ('moveStarted', 'moveStopped', 'movedAway')
             ORDER BY seq DESC LIMIT 1",
            [task_id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?)
}

pub(super) fn is_leaving(conn: &Connection, task_id: TaskId) -> Result<bool> {
    let latest = latest_step(conn, task_id)?;
    Ok(matches!(
        latest.as_deref(),
        Some("moveStarted" | "movedAway")
    ))
}

pub(super) fn refuse_while_moving(conn: &Connection, task_id: TaskId) -> Result<()> {
    if latest_step(conn, task_id)?.as_deref() == Some("moveStarted") {
        return Err(Error::TaskMoving(task_id));
    }
    Ok(())
}

fn is_finished(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    )
}

fn merge_answer_is_pending(tx: &Transaction<'_>, events: &[TaskEvent]) -> Result<bool> {
    let refused = |card: CardId| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::LocalMergeRefused { card_id, .. } if *card_id == card
            )
        })
    };
    let carried_out = |card: CardId| {
        events.iter().any(|event| {
            matches!(
                &event.kind,
                TaskEventKind::LocalMerged { card_id, .. }
                | TaskEventKind::LocalDiscarded { card_id, .. } if *card_id == card
            )
        })
    };
    let mut replaced = false;
    for event in events.iter().rev() {
        if !replaced && matches!(event.kind, TaskEventKind::LocalMerged { .. }) {
            return Ok(true);
        }
        let TaskEventKind::LocalMergeCardPosted { card_id, .. } = &event.kind else {
            continue;
        };
        let answered = queries::card(tx, *card_id)?.is_some_and(|card| {
            matches!(
                card.shape,
                CardShape::Decision {
                    answer: Some(answer),
                    ..
                } if answer != CHECK_AGAIN_OPTION
            )
        });
        if answered && !refused(*card_id) && !(replaced && carried_out(*card_id)) {
            return Ok(true);
        }
        replaced = true;
    }
    Ok(false)
}

fn opened_from(conn: &Connection, version: &MovedHere) -> Result<Option<Task>> {
    for task in queries::tasks_moved_from(conn, version.saved.from_task_id)? {
        if moved_here(&queries::events(conn, task.id)?) != Some(version) {
            continue;
        }
        let never_started =
            task.state == TaskState::Cancelled && queries::sessions(conn, task.id)?.is_empty();
        if !never_started {
            return Ok(Some(task));
        }
    }
    Ok(None)
}

impl Reader {
    pub fn task_opened_from(&self, version: &MovedHere) -> Result<Option<Task>> {
        opened_from(&self.conn, version)
    }

    pub fn tasks_moved_from(&self, from: TaskId) -> Result<Vec<Task>> {
        queries::tasks_moved_from(&self.conn, from)
    }

    pub fn task_carried_as(&self, from: TaskId, commit: &str) -> Result<Option<Task>> {
        for task in queries::tasks_moved_from(&self.conn, from)? {
            let events = queries::events(&self.conn, task.id)?;
            let carried_as = moved_here(&events).and_then(|moved| moved.carried_as.as_deref());
            if carried_as == Some(commit) {
                return Ok(Some(task));
            }
        }
        Ok(None)
    }
}

impl Writer {
    pub async fn start_move(&self, task_id: TaskId, start: MoveStart) -> Result<()> {
        self.write(move |tx, now| {
            let task = queries::require_task(tx, task_id)?;
            if is_finished(task.state) {
                return Err(Error::Invalid(format!(
                    "the task is already {}",
                    task.state
                )));
            }
            if merge_answer_is_pending(tx, &queries::events(tx, task_id)?)?
                || batches::is_landing_together(tx, &task)?
            {
                return Err(Error::Invalid(
                    "the answer to its merge card is still being carried out; try again in a moment"
                        .to_owned(),
                ));
            }
            queries::append_event(tx, task_id, now, TaskEventKind::MoveStarted { start })?;
            Ok(())
        })
        .await
    }

    pub async fn stop_move(&self, task_id: TaskId, reason: impl Into<String>) -> Result<()> {
        let reason = required("reason", reason.into())?;
        self.write(move |tx, now| {
            if unsettled_move(&queries::events(tx, task_id)?).is_some() {
                queries::append_event(tx, task_id, now, TaskEventKind::MoveStopped { reason })?;
            }
            Ok(())
        })
        .await
    }

    pub async fn record_moved_away(
        &self,
        task_id: TaskId,
        repo: String,
        kept_ref: String,
        computer: Option<String>,
        receipt_title: String,
        receipt_body_html: String,
    ) -> Result<Task> {
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let task = queries::require_task(tx, task_id)?;
                queries::append_event(
                    tx,
                    task_id,
                    now,
                    TaskEventKind::MovedAway {
                        repo,
                        kept_ref,
                        computer,
                    },
                )?;
                batches::close_batches_of(tx, &task, now)?;
                if is_finished(task.state) {
                    return Ok(task);
                }
                if task.state == TaskState::Queued {
                    transition_task_in_tx(
                        tx,
                        task_id,
                        TaskState::Running,
                        Some(MOVED_REASON.to_owned()),
                        now,
                    )?;
                }
                let (task, _) = settle_task_in_tx(
                    tx,
                    task_id,
                    TaskState::Done,
                    MOVED_REASON,
                    receipt_title,
                    receipt_body_html,
                    now,
                )?;
                Ok(task)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn open_moved_task(&self, new: NewMovedTask) -> Result<(Task, bool)> {
        let NewMovedTask {
            project_id,
            title,
            brief,
            moved,
            files,
        } = new;
        let title = required("task title", title)?;
        let files = tokio::task::spawn_blocking(move || attachments::check_task_files(files))
            .await
            .map_err(|error| {
                Error::Invalid(format!("the attachments could not be checked: {error}"))
            })??;
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                if let Some(task) = opened_from(tx, &moved)? {
                    return Ok((task, false));
                }
                let task = insert_task_in_tx(tx, project_id, title, brief, None, now)?;
                queries::append_event(tx, task.id, now, TaskEventKind::MovedHere { moved })?;
                let message = queries::insert_inbox_message(
                    tx,
                    &InboxRecipient::Assistant,
                    InboxMessageBody::TaskStartedAgain { task_id: task.id },
                    now,
                )?;
                attachments::store_moved(tx, task.id, message.id, &files, now)?;
                Ok((task, true))
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }
}
