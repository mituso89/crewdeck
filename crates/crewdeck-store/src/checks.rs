use std::time::Duration;

use crewdeck_types::{
    CheckCommand, CheckId, CheckResult, CheckRun, CommitIntoTarget, ProjectCheck, ProjectId,
    RequiredCheck, RequiredChecks, TaskEventKind, TaskId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::queries::{self, collect, parse, parse_optional};
use crate::{Error, Reader, Result};

pub(crate) const MINUTE_MS: i64 = 60_000;

const SELECT_CHECK: &str = "SELECT project_checks.id, project_checks.project_id, project_checks.command, project_checks.time_limit_ms FROM project_checks";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingCheck {
    pub id: Uuid,
    pub change: CommitIntoTarget,
    pub repo_path: String,
    pub command: CheckCommand,
    pub time_limit: Duration,
}

pub(crate) struct StoredCheck {
    pub(crate) id: CheckId,
    pub(crate) project_id: ProjectId,
    pub(crate) command: CheckCommand,
    time_limit_ms: i64,
}

impl StoredCheck {
    pub(crate) fn view(self) -> ProjectCheck {
        ProjectCheck {
            id: self.id,
            project_id: self.project_id,
            command: self.command.to_string(),
            minutes: u32::try_from((self.time_limit_ms / MINUTE_MS).max(1)).unwrap_or(u32::MAX),
        }
    }
}

pub(crate) fn command_json(command: &CheckCommand) -> Result<String> {
    serde_json::to_string(command).map_err(|error| Error::Invalid(error.to_string()))
}

fn command_from(row: &Row<'_>, index: usize) -> rusqlite::Result<CheckCommand> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn check_row(row: &Row<'_>) -> rusqlite::Result<StoredCheck> {
    Ok(StoredCheck {
        id: parse(row, 0)?,
        project_id: parse(row, 1)?,
        command: command_from(row, 2)?,
        time_limit_ms: row.get(3)?,
    })
}

pub(crate) fn of_project(conn: &Connection, project_id: ProjectId) -> Result<Vec<StoredCheck>> {
    collect(
        conn,
        &format!("{SELECT_CHECK} WHERE project_id = ?1 ORDER BY position"),
        [project_id.to_string()],
        check_row,
    )
}

pub(crate) fn require(conn: &Connection, id: CheckId) -> Result<StoredCheck> {
    conn.query_row(
        &format!("{SELECT_CHECK} WHERE id = ?1"),
        [id.to_string()],
        check_row,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound {
        kind: "required check",
        id: id.to_string(),
    })
}

fn run_row(row: &Row<'_>) -> rusqlite::Result<CheckRun> {
    let result: Option<CheckResult> = parse_optional(row, 0)?;
    let started: i64 = row.get(2)?;
    let ended: Option<i64> = row.get(3)?;
    let last_output = row.get(1)?;
    Ok(result.map_or(CheckRun::Waiting, |result| CheckRun::Ended {
        result,
        took_ms: ended.map_or(0, |ended| ended - started),
        last_output,
    }))
}

pub(crate) fn required(conn: &Connection, change: &CommitIntoTarget) -> Result<RequiredChecks> {
    let mut statement = conn.prepare_cached(
        "SELECT result, last_output, started_at_ms, ended_at_ms FROM check_runs
         WHERE project_id = ?1 AND head = ?2 AND command = ?3
           AND base = ?4 AND base_head = ?5
         ORDER BY rowid DESC LIMIT 1",
    )?;
    let mut checks = Vec::new();
    for StoredCheck { command, .. } in of_project(conn, change.project_id)? {
        let run = statement
            .query_row(
                params![
                    change.project_id.to_string(),
                    change.head,
                    command_json(&command)?,
                    change.base,
                    change.base_head,
                ],
                run_row,
            )
            .optional()?
            .unwrap_or(CheckRun::Missing);
        checks.push(RequiredCheck { command, run });
    }
    Ok(RequiredChecks(checks))
}

pub(crate) fn has_waiting_run(conn: &Connection, change: &CommitIntoTarget) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM check_runs WHERE project_id = ?1 AND base = ?2
             AND base_head = ?3 AND head = ?4 AND result IS NULL)",
        params![
            change.project_id.to_string(),
            change.base,
            change.base_head,
            change.head
        ],
        |row| row.get(0),
    )?)
}

pub(crate) fn open_rounds(
    conn: &Connection,
    project_id: ProjectId,
    task_id: TaskId,
) -> Result<Vec<CommitIntoTarget>> {
    let mut rounds = Vec::<CommitIntoTarget>::new();
    for event in queries::events(conn, task_id)? {
        let change = |base, base_head, head| CommitIntoTarget {
            project_id,
            base,
            base_head,
            head,
        };
        match event.kind {
            TaskEventKind::ChecksStarted {
                base,
                base_head,
                head,
                ..
            } => {
                let started = change(base, base_head, head);
                if !rounds.contains(&started) {
                    rounds.push(started);
                }
            }
            TaskEventKind::ChecksEnded {
                base,
                base_head,
                head,
                ..
            }
            | TaskEventKind::ChecksStopped {
                base,
                base_head,
                head,
            } => {
                let ended = change(base, base_head, head);
                rounds.retain(|round| *round != ended);
            }
            _ => {}
        }
    }
    Ok(rounds)
}

fn waiting_row(row: &Row<'_>) -> rusqlite::Result<WaitingCheck> {
    let time_limit_ms: i64 = row.get(7)?;
    Ok(WaitingCheck {
        id: parse(row, 0)?,
        change: CommitIntoTarget {
            project_id: parse(row, 1)?,
            base: row.get(2)?,
            base_head: row.get(3)?,
            head: row.get(4)?,
        },
        repo_path: row.get(5)?,
        command: command_from(row, 6)?,
        time_limit: Duration::from_millis(time_limit_ms.unsigned_abs()),
    })
}

impl Reader {
    pub fn project_checks(&self) -> Result<Vec<ProjectCheck>> {
        let sql = format!(
            "{SELECT_CHECK} JOIN projects ON projects.id = project_checks.project_id
             WHERE projects.removed_at_ms IS NULL
             ORDER BY project_checks.project_id, project_checks.position"
        );
        Ok(collect(&self.conn, &sql, [], check_row)?
            .into_iter()
            .map(StoredCheck::view)
            .collect())
    }

    pub fn has_required_checks(&self, project_id: ProjectId) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM project_checks WHERE project_id = ?1)",
            [project_id.to_string()],
            |row| row.get(0),
        )?)
    }

    pub fn required_checks(&self, change: &CommitIntoTarget) -> Result<RequiredChecks> {
        required(&self.conn, change)
    }

    pub fn next_waiting_check(&self) -> Result<Option<WaitingCheck>> {
        Ok(self
            .conn
            .query_row(
                "SELECT check_runs.id, check_runs.project_id, check_runs.base,
                        check_runs.base_head, check_runs.head, projects.repo_path,
                        check_runs.command, project_checks.time_limit_ms
                 FROM check_runs
                 JOIN projects ON projects.id = check_runs.project_id
                 JOIN project_checks ON project_checks.project_id = check_runs.project_id
                                    AND project_checks.command = check_runs.command
                 WHERE check_runs.result IS NULL
                 ORDER BY check_runs.rowid LIMIT 1",
                [],
                waiting_row,
            )
            .optional()?)
    }

    pub fn is_waiting_check(&self, id: Uuid) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM check_runs WHERE id = ?1 AND result IS NULL)",
            [id.to_string()],
            |row| row.get(0),
        )?)
    }
}
