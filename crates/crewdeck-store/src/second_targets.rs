use crewdeck_types::{ProjectId, SecondTarget, TaskId, TaskPullRequest};
use rusqlite::{Connection, Row};

use crate::queries::{collect, parse, parse_optional};
use crate::{Reader, Result};

const SELECT_TARGET: &str = "SELECT second_targets.project_id, second_targets.branch,
    second_targets.first_draft, second_targets.first_label, second_targets.first_assignee
    FROM second_targets";
const SELECT_REQUEST: &str = "SELECT target, branch, head, task_head, draft, url, state,
    tester_card_id FROM task_pull_requests";

fn target_row(row: &Row<'_>) -> rusqlite::Result<SecondTarget> {
    Ok(SecondTarget {
        project_id: parse(row, 0)?,
        branch: row.get(1)?,
        first_draft: row.get(2)?,
        first_label: row.get(3)?,
        first_assignee: row.get(4)?,
    })
}

fn request_row(row: &Row<'_>) -> rusqlite::Result<TaskPullRequest> {
    Ok(TaskPullRequest {
        target: row.get(0)?,
        branch: row.get(1)?,
        head: row.get(2)?,
        task_head: row.get(3)?,
        draft: row.get(4)?,
        url: row.get(5)?,
        state: parse(row, 6)?,
        tester_card_id: parse_optional(row, 7)?,
    })
}

pub(crate) fn of_project(conn: &Connection, project_id: ProjectId) -> Result<Option<SecondTarget>> {
    Ok(collect(
        conn,
        &format!("{SELECT_TARGET} WHERE project_id = ?1"),
        [project_id.to_string()],
        target_row,
    )?
    .pop())
}

pub(crate) fn of_task(conn: &Connection, task_id: TaskId) -> Result<Vec<TaskPullRequest>> {
    collect(
        conn,
        &format!("{SELECT_REQUEST} WHERE task_id = ?1 ORDER BY rowid"),
        [task_id.to_string()],
        request_row,
    )
}

impl Reader {
    pub fn second_targets(&self) -> Result<Vec<SecondTarget>> {
        collect(
            &self.conn,
            &format!(
                "{SELECT_TARGET} JOIN projects ON projects.id = second_targets.project_id
                 WHERE projects.removed_at_ms IS NULL ORDER BY second_targets.project_id"
            ),
            [],
            target_row,
        )
    }

    pub fn second_target(&self, project_id: ProjectId) -> Result<Option<SecondTarget>> {
        of_project(&self.conn, project_id)
    }

    pub fn task_pull_requests(&self, task_id: TaskId) -> Result<Vec<TaskPullRequest>> {
        of_task(&self.conn, task_id)
    }
}
