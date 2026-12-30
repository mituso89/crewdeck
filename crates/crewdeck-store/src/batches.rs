use crewdeck_types::{
    AgentSession, CardId, CommitIntoTarget, FinishMode, ProjectId, SessionModels, TaskId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::queries::{self, collect, parse, parse_optional};
use crate::{Reader, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchState {
    Open,
    Landed,
    Refused,
    Replaced,
}

impl BatchState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Landed => "landed",
            Self::Refused => "refused",
            Self::Replaced => "replaced",
        }
    }
}

impl std::str::FromStr for BatchState {
    type Err = crewdeck_types::UnknownVariant;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [Self::Open, Self::Landed, Self::Refused, Self::Replaced]
            .into_iter()
            .find(|state| state.as_str() == value)
            .ok_or_else(|| crewdeck_types::UnknownVariant(value.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchTask {
    pub task_id: TaskId,
    pub branch: String,
    pub head: String,
    pub left_out: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMergeBatch {
    pub finish_mode: FinishMode,
    pub change: CommitIntoTarget,
    pub tasks: Vec<BatchTask>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeBatch {
    pub id: Uuid,
    pub finish_mode: FinishMode,
    pub change: CommitIntoTarget,
    pub state: BatchState,
    pub card_id: Option<CardId>,
    pub tasks: Vec<BatchTask>,
}

impl MergeBatch {
    pub fn joined(&self) -> impl Iterator<Item = &BatchTask> {
        self.tasks.iter().filter(|task| task.left_out.is_none())
    }

    #[must_use]
    pub fn lead(&self) -> Option<TaskId> {
        self.joined().next().map(|task| task.task_id)
    }

    #[must_use]
    pub fn joins(&self, task_id: TaskId) -> bool {
        self.joined().any(|task| task.task_id == task_id)
    }

    #[must_use]
    pub fn offers_the_same_as(&self, other: &NewMergeBatch) -> bool {
        self.finish_mode == other.finish_mode
            && self.change == other.change
            && self.tasks == other.tasks
    }
}

const SELECT: &str =
    "SELECT id, project_id, base, base_head, head, state, card_id, finish_mode FROM merge_batches";

fn batch_row(row: &Row<'_>) -> rusqlite::Result<MergeBatch> {
    Ok(MergeBatch {
        id: parse(row, 0)?,
        change: CommitIntoTarget {
            project_id: parse(row, 1)?,
            base: row.get(2)?,
            base_head: row.get(3)?,
            head: row.get(4)?,
        },
        state: parse(row, 5)?,
        card_id: parse_optional(row, 6)?,
        finish_mode: parse(row, 7)?,
        tasks: Vec::new(),
    })
}

fn batch_task_row(row: &Row<'_>) -> rusqlite::Result<BatchTask> {
    Ok(BatchTask {
        task_id: parse(row, 0)?,
        branch: row.get(1)?,
        head: row.get(2)?,
        left_out: row.get(3)?,
    })
}

fn with_tasks(conn: &Connection, mut batch: MergeBatch) -> Result<MergeBatch> {
    batch.tasks = collect(
        conn,
        "SELECT task_id, branch, head, left_out FROM merge_batch_tasks
         WHERE batch_id = ?1 ORDER BY position",
        [batch.id.to_string()],
        batch_task_row,
    )?;
    Ok(batch)
}

pub(crate) fn batch(conn: &Connection, id: Uuid) -> Result<Option<MergeBatch>> {
    conn.query_row(
        &format!("{SELECT} WHERE id = ?1"),
        [id.to_string()],
        batch_row,
    )
    .optional()?
    .map(|batch| with_tasks(conn, batch))
    .transpose()
}

pub(crate) fn batch_on_card(conn: &Connection, card_id: CardId) -> Result<Option<MergeBatch>> {
    conn.query_row(
        &format!("{SELECT} WHERE card_id = ?1"),
        [card_id.to_string()],
        batch_row,
    )
    .optional()?
    .map(|batch| with_tasks(conn, batch))
    .transpose()
}

pub(crate) fn open_batches(conn: &Connection, project_id: ProjectId) -> Result<Vec<MergeBatch>> {
    collect(
        conn,
        &format!("{SELECT} WHERE project_id = ?1 AND state = 'open' ORDER BY base"),
        [project_id.to_string()],
        batch_row,
    )?
    .into_iter()
    .map(|batch| with_tasks(conn, batch))
    .collect()
}

pub(crate) fn batch_led_by(
    conn: &Connection,
    lead: TaskId,
    head: &str,
) -> Result<Option<MergeBatch>> {
    conn.query_row(
        &format!(
            "{SELECT} WHERE head = ?2 AND id IN (
                 SELECT batch_id FROM merge_batch_tasks WHERE task_id = ?1 AND position = 0
             ) ORDER BY state = 'open' DESC, rowid DESC LIMIT 1"
        ),
        params![lead.to_string(), head],
        batch_row,
    )
    .optional()?
    .map(|batch| with_tasks(conn, batch))
    .transpose()
}

pub(crate) fn review_builders(
    conn: &Connection,
    task_id: TaskId,
    head: &str,
) -> Result<(Vec<AgentSession>, SessionModels)> {
    let built_by = batch_led_by(conn, task_id, head)?.map_or_else(
        || vec![task_id],
        |batch| batch.joined().map(|task| task.task_id).collect(),
    );
    let mut sessions = Vec::new();
    let mut models = SessionModels::default();
    for task_id in built_by {
        sessions.extend(queries::sessions(conn, task_id)?);
        queries::add_model_identities(conn, task_id, &mut models)?;
    }
    Ok((sessions, models))
}

impl Reader {
    pub fn open_merge_batches(&self, project_id: ProjectId) -> Result<Vec<MergeBatch>> {
        open_batches(&self.conn, project_id)
    }

    pub fn tasks_ever_batched(&self, project_id: ProjectId, base: &str) -> Result<Vec<BatchTask>> {
        collect(
            &self.conn,
            "SELECT task_id, branch, head, left_out FROM merge_batch_tasks
             WHERE batch_id IN (
                 SELECT id FROM merge_batches
                 WHERE project_id = ?1 AND base = ?2 AND finish_mode = ?3
             )",
            params![
                project_id.to_string(),
                base,
                FinishMode::PullRequest.as_str()
            ],
            batch_task_row,
        )
    }

    pub fn merge_batch_on_card(&self, card_id: CardId) -> Result<Option<MergeBatch>> {
        batch_on_card(&self.conn, card_id)
    }

    pub fn merge_batch_led_by(&self, lead: TaskId, head: &str) -> Result<Option<MergeBatch>> {
        batch_led_by(&self.conn, lead, head)
    }

    pub fn review_builders(
        &self,
        task_id: TaskId,
        head: &str,
    ) -> Result<(Vec<AgentSession>, SessionModels)> {
        review_builders(&self.conn, task_id, head)
    }
}
