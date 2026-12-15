use std::str::FromStr;

use crewdeck_types::{
    AgentSession, AgentSessionId, Card, CardId, CardShape, DecisionOption, Project, ProjectId,
    Task, TaskEvent, TaskEventKind, TaskId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Error, Result};

const PROJECT_COLUMNS: &str = "id, name, repo_path, created_at_ms";
const TASK_COLUMNS: &str = "id, project_id, title, brief, state, created_at_ms, updated_at_ms";
const EVENT_COLUMNS: &str = "seq, task_id, at_ms, body";
const CARD_COLUMNS: &str = "id, task_id, title, body_html, kind, options, answer, created_at_ms";
const SESSION_COLUMNS: &str = "id, task_id, agent, model, mode, acp_session_id, created_at_ms";

fn parse<T: FromStr>(row: &Row<'_>, index: usize) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text: String = row.get(index)?;
    text.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn json<T: serde::de::DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: parse(row, 0)?,
        name: row.get(1)?,
        repo_path: row.get(2)?,
        created_at_ms: row.get(3)?,
    })
}

fn task_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: parse(row, 0)?,
        project_id: parse(row, 1)?,
        title: row.get(2)?,
        brief: row.get(3)?,
        state: parse(row, 4)?,
        created_at_ms: row.get(5)?,
        updated_at_ms: row.get(6)?,
    })
}

fn event_row(row: &Row<'_>) -> rusqlite::Result<TaskEvent> {
    Ok(TaskEvent {
        seq: row.get(0)?,
        task_id: parse(row, 1)?,
        at_ms: row.get(2)?,
        kind: json(row, 3)?,
    })
}

fn card_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    let kind: String = row.get(4)?;
    let shape = match kind.as_str() {
        "note" => CardShape::Note,
        "decision" => CardShape::Decision {
            options: json::<Vec<DecisionOption>>(row, 5)?,
            answer: row.get(6)?,
        },
        other => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                Box::new(crewdeck_types::UnknownVariant(other.to_owned())),
            ));
        }
    };
    Ok(Card {
        id: parse(row, 0)?,
        task_id: parse(row, 1)?,
        title: row.get(2)?,
        body_html: row.get(3)?,
        shape,
        created_at_ms: row.get(7)?,
    })
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<AgentSession> {
    Ok(AgentSession {
        id: parse(row, 0)?,
        task_id: parse(row, 1)?,
        agent: parse(row, 2)?,
        model: row.get(3)?,
        mode: row.get(4)?,
        acp_session_id: row.get(5)?,
        created_at_ms: row.get(6)?,
    })
}

pub fn project(conn: &Connection, id: ProjectId) -> Result<Option<Project>> {
    let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], project_row)
        .optional()?)
}

pub fn projects(conn: &Connection) -> Result<Vec<Project>> {
    let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects ORDER BY created_at_ms, id");
    collect(conn, &sql, [], project_row)
}

pub fn task(conn: &Connection, id: TaskId) -> Result<Option<Task>> {
    let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], task_row)
        .optional()?)
}

pub fn require_task(conn: &Connection, id: TaskId) -> Result<Task> {
    task(conn, id)?.ok_or_else(|| Error::NotFound {
        kind: "task",
        id: id.to_string(),
    })
}

pub fn tasks(conn: &Connection, project_id: ProjectId) -> Result<Vec<Task>> {
    let sql = format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE project_id = ?1 ORDER BY created_at_ms, id"
    );
    collect(conn, &sql, [project_id.to_string()], task_row)
}

pub fn events(conn: &Connection, task_id: TaskId) -> Result<Vec<TaskEvent>> {
    let sql = format!("SELECT {EVENT_COLUMNS} FROM task_events WHERE task_id = ?1 ORDER BY seq");
    collect(conn, &sql, [task_id.to_string()], event_row)
}

pub fn card(conn: &Connection, id: CardId) -> Result<Option<Card>> {
    let sql = format!("SELECT {CARD_COLUMNS} FROM cards WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], card_row)
        .optional()?)
}

pub fn cards(conn: &Connection, task_id: TaskId) -> Result<Vec<Card>> {
    let sql =
        format!("SELECT {CARD_COLUMNS} FROM cards WHERE task_id = ?1 ORDER BY created_at_ms, id");
    collect(conn, &sql, [task_id.to_string()], card_row)
}

pub fn session(conn: &Connection, id: AgentSessionId) -> Result<Option<AgentSession>> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM agent_sessions WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], session_row)
        .optional()?)
}

pub fn sessions(conn: &Connection, task_id: TaskId) -> Result<Vec<AgentSession>> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM agent_sessions WHERE task_id = ?1 ORDER BY created_at_ms, id"
    );
    collect(conn, &sql, [task_id.to_string()], session_row)
}

pub fn append_event(
    conn: &Connection,
    task_id: TaskId,
    at_ms: i64,
    kind: TaskEventKind,
) -> Result<TaskEvent> {
    let body = serde_json::to_string(&kind).map_err(|e| Error::Corrupt(e.to_string()))?;
    conn.execute(
        "INSERT INTO task_events (task_id, at_ms, body) VALUES (?1, ?2, ?3)",
        params![task_id.to_string(), at_ms, body],
    )?;
    Ok(TaskEvent {
        seq: conn.last_insert_rowid(),
        task_id,
        at_ms,
        kind,
    })
}

fn collect<T, P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map(params, map)?;
    Ok(rows.collect::<rusqlite::Result<Vec<T>>>()?)
}
