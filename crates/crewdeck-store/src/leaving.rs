use std::fmt::Debug;
use std::pin::Pin;
use std::sync::Arc;

use crewdeck_types::{TaskId, TaskState};
use rusqlite::{Connection, Transaction};

use crate::queries::{self, collect, parse};
use crate::writer::{resume_when_clear, transition_task_in_tx};
use crate::{Reader, Result, Store, Writer};

const HELD_BACK: &str = "its crewmate works in the cloud";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct StaysHere(pub String);

pub type Leaving<'a> =
    Pin<Box<dyn Future<Output = std::result::Result<(), StaysHere>> + Send + 'a>>;

pub trait ExitGuard: Debug + Send + Sync {
    fn may_leave(&self) -> Leaving<'_>;
    fn before_leaving(&self) -> Leaving<'_>;
}

impl Store {
    pub fn guard_exit(&self, guard: Arc<dyn ExitGuard>) {
        let _ = self.exit.set(guard);
    }

    pub async fn may_leave(&self) -> std::result::Result<(), StaysHere> {
        match self.exit.get() {
            Some(guard) => guard.may_leave().await,
            None => Ok(()),
        }
    }

    pub async fn before_leaving(&self) -> std::result::Result<(), StaysHere> {
        match self.exit.get() {
            Some(guard) => guard.before_leaving().await,
            None => Ok(()),
        }
    }
}

impl Reader {
    pub fn held_back_tasks(&self) -> Result<Vec<TaskId>> {
        held_back(&self.conn)
    }
}

impl Writer {
    pub async fn hold_back_task(&self, task_id: TaskId, stays: &StaysHere) -> Result<()> {
        let reason = format!("{HELD_BACK}, and {stays}");
        self.write_if_changed(move |tx, now| {
            let task = queries::require_task(tx, task_id)?;
            if !queries::open_decisions(tx, task_id)?.is_empty()
                || held_back(tx)?.contains(&task_id)
            {
                return Ok(false);
            }
            if task.state == TaskState::Waiting {
                transition_task_in_tx(tx, task_id, TaskState::Running, None, now)?;
            }
            transition_task_in_tx(tx, task_id, TaskState::Waiting, Some(reason), now)?;
            Ok(true)
        })
        .await
    }

    pub async fn let_tasks_go_on(&self) -> Result<()> {
        self.write_if_changed(let_tasks_go_on_in_tx).await
    }
}

pub(crate) fn let_tasks_go_on_in_tx(tx: &Transaction<'_>, now: i64) -> Result<bool> {
    let held = held_back(tx)?;
    for task_id in &held {
        resume_when_clear(tx, *task_id, now)?;
    }
    Ok(!held.is_empty())
}

fn held_back(conn: &Connection) -> Result<Vec<TaskId>> {
    collect(
        conn,
        "SELECT id FROM tasks WHERE state = 'waiting' AND (
             SELECT json_extract(body, '$.reason') FROM task_events
             WHERE task_id = tasks.id AND json_extract(body, '$.type') = 'stateChanged'
             ORDER BY seq DESC LIMIT 1
         ) LIKE ?1 || '%'",
        [HELD_BACK],
        |row| parse(row, 0),
    )
}
