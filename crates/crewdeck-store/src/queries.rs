use std::str::FromStr;

use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Card, CardId, CardPurpose, CardShape, DecisionOption,
    Exchange, InboxMessage, InboxMessageBody, InboxMessageId, InboxRecipient, KeyBinding,
    KeyboardView, Project, ProjectId, RememberedCommand, Schedule, ScheduleId, SessionModels, Task,
    TaskEvent, TaskEventKind, TaskId, TaskState, TaskSummary, Timer, TimerId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    AssistantAction, Error, Result, StoredAssistantSession, StoredSettings, WaitingCard, batches,
};

const PROJECT_COLUMNS: &str = "id, name, repo_path, care, worker_location, reviewer_model, crew_agent, finish_mode, created_at_ms, claude_builder_model, share_cards";
const TASK_COLUMNS: &str =
    "id, project_id, title, brief, state, number, created_at_ms, updated_at_ms";
pub(crate) const EVENT_COLUMNS: &str = "seq, task_id, at_ms, body";
const CARD_COLUMNS: &str = "cards.id, cards.task_id, cards.title, cards.body_html, cards.kind, cards.options, cards.answer, cards.expired_at_ms, cards.created_at_ms, cards.resolved_at_ms, cards.purpose, cards.remember_command,
     (SELECT json_group_array(task_id) FROM (
         SELECT member.task_id FROM merge_batch_tasks AS member
         JOIN merge_batches ON merge_batches.id = member.batch_id
         WHERE merge_batches.card_id = cards.id AND member.left_out IS NULL
         ORDER BY member.position
     ))";
const SESSION_COLUMNS: &str = "id, task_id, agent, model, mode, acp_session_id, worktree_path, state, role, worker_location, created_at_ms, resolved_model";
const INBOX_COLUMNS: &str = "seq, id, recipient_kind, recipient_session_id, body, created_at_ms, acknowledged_at_ms, delivery_attempts";
const TIMER_COLUMNS: &str = "seq, id, recipient_kind, recipient_session_id, wake_at_ms, payload, created_at_ms, fired_at_ms";

pub(crate) fn parse<T: FromStr>(row: &Row<'_>, index: usize) -> rusqlite::Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text: String = row.get(index)?;
    text.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) fn parse_optional<T: FromStr>(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<T>>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let text: Option<String> = row.get(index)?;
    text.map(|text| {
        text.parse().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })
    })
    .transpose()
}

pub(crate) fn json<T: serde::de::DeserializeOwned>(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn recipient_row(
    row: &Row<'_>,
    kind_index: usize,
    session_index: usize,
) -> rusqlite::Result<InboxRecipient> {
    let kind: String = row.get(kind_index)?;
    let session_id: Option<String> = row.get(session_index)?;
    match (kind.as_str(), session_id) {
        ("assistant", None) => Ok(InboxRecipient::Assistant),
        ("crew_session", Some(session_id)) => {
            let session_id = session_id.parse::<AgentSessionId>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    session_index,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok(InboxRecipient::CrewSession { session_id })
        }
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            kind_index,
            rusqlite::types::Type::Text,
            Box::new(crewdeck_types::UnknownVariant(format!(
                "invalid inbox recipient {kind}"
            ))),
        )),
    }
}

pub(crate) fn recipient_parts(recipient: &InboxRecipient) -> (&'static str, Option<String>) {
    match recipient {
        InboxRecipient::Assistant => ("assistant", None),
        InboxRecipient::CrewSession { session_id } => {
            ("crew_session", Some(session_id.to_string()))
        }
    }
}

fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: parse(row, 0)?,
        name: row.get(1)?,
        repo_path: row.get(2)?,
        care: parse(row, 3)?,
        worker_location: parse(row, 4)?,
        reviewer_model: row.get(5)?,
        crew_agent: parse(row, 6)?,
        finish_mode: parse(row, 7)?,
        created_at_ms: row.get(8)?,
        claude_builder_model: row.get(9)?,
        share_cards: row.get(10)?,
    })
}

fn task_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: parse(row, 0)?,
        project_id: parse(row, 1)?,
        title: row.get(2)?,
        brief: row.get(3)?,
        state: parse(row, 4)?,
        number: row.get(5)?,
        created_at_ms: row.get(6)?,
        updated_at_ms: row.get(7)?,
    })
}

pub(crate) fn event_row(row: &Row<'_>) -> rusqlite::Result<TaskEvent> {
    Ok(TaskEvent {
        seq: row.get(0)?,
        task_id: parse_optional(row, 1)?,
        at_ms: row.get(2)?,
        kind: json(row, 3)?,
        combined_review: false,
    })
}

fn mark_combined_reviews(conn: &Connection, mut events: Vec<TaskEvent>) -> Result<Vec<TaskEvent>> {
    for event in &mut events {
        let head = match &event.kind {
            TaskEventKind::ReviewRequested { request, .. } => &request.head,
            TaskEventKind::Reviewed { review, .. } => &review.head,
            TaskEventKind::ChecksStarted { head, .. }
            | TaskEventKind::ChecksEnded { head, .. }
            | TaskEventKind::ChecksStopped { head, .. } => head,
            _ => continue,
        };
        if let Some(task_id) = event.task_id {
            event.combined_review = batches::batch_led_by(conn, task_id, head)?.is_some();
        }
    }
    Ok(events)
}

fn card_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    let kind: String = row.get(4)?;
    let shape = match kind.as_str() {
        "note" => CardShape::Note,
        "decision" => CardShape::Decision {
            options: json::<Vec<DecisionOption>>(row, 5)?,
            answer: row.get(6)?,
            expired_at_ms: row.get(7)?,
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
        purpose: {
            let value: String = row.get(10)?;
            CardPurpose::from_db_str(&value).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(crewdeck_types::UnknownVariant(value.clone())),
                )
            })?
        },
        remember_command: row.get(11)?,
        created_at_ms: row.get(8)?,
        resolved_at_ms: row.get(9)?,
        together: json(row, 12)?,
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
        worktree_path: row.get(6)?,
        state: parse(row, 7)?,
        role: parse(row, 8)?,
        worker_location: parse(row, 9)?,
        created_at_ms: row.get(10)?,
        used_model: row.get(11)?,
    })
}

fn inbox_message_row(row: &Row<'_>) -> rusqlite::Result<InboxMessage> {
    Ok(InboxMessage {
        seq: row.get(0)?,
        id: parse(row, 1)?,
        recipient: recipient_row(row, 2, 3)?,
        body: json(row, 4)?,
        created_at_ms: row.get(5)?,
        acknowledged_at_ms: row.get(6)?,
        delivery_attempts: row.get(7)?,
    })
}

fn timer_row(row: &Row<'_>) -> rusqlite::Result<Timer> {
    Ok(Timer {
        seq: row.get(0)?,
        id: parse(row, 1)?,
        recipient: recipient_row(row, 2, 3)?,
        wake_at_ms: row.get(4)?,
        payload: row.get(5)?,
        created_at_ms: row.get(6)?,
        fired_at_ms: row.get(7)?,
    })
}

pub fn project(conn: &Connection, id: ProjectId) -> Result<Option<Project>> {
    let sql =
        format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1 AND removed_at_ms IS NULL");
    Ok(conn
        .query_row(&sql, [id.to_string()], project_row)
        .optional()?)
}

pub fn projects(conn: &Connection) -> Result<Vec<Project>> {
    let sql = format!(
        "SELECT {PROJECT_COLUMNS} FROM projects WHERE removed_at_ms IS NULL ORDER BY created_at_ms, id"
    );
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

pub fn tasks_from_message(conn: &Connection, origin: InboxMessageId) -> Result<Vec<Task>> {
    let sql =
        format!("SELECT {TASK_COLUMNS} FROM tasks WHERE origin_message_id = ?1 ORDER BY number");
    collect(conn, &sql, [origin.to_string()], task_row)
}

pub fn tasks_started_from(conn: &Connection, from: TaskId) -> Result<Vec<Task>> {
    let sql = format!(
        "SELECT {TASK_COLUMNS} FROM tasks
         WHERE project_id = (SELECT project_id FROM tasks WHERE id = ?1)
           AND number > (SELECT number FROM tasks WHERE id = ?1)
           AND EXISTS (
               SELECT 1 FROM task_events
               WHERE task_events.task_id = tasks.id
                 AND json_extract(task_events.body, '$.type') = 'startedAgain'
                 AND json_extract(task_events.body, '$.saved.fromTaskId') = ?1
           )
         ORDER BY number"
    );
    collect(conn, &sql, [from.to_string()], task_row)
}

pub fn tasks_moved_from(conn: &Connection, from: TaskId) -> Result<Vec<Task>> {
    let sql = format!(
        "SELECT {TASK_COLUMNS} FROM tasks
         WHERE EXISTS (
             SELECT 1 FROM task_events
             WHERE task_events.task_id = tasks.id
               AND json_extract(task_events.body, '$.type') = 'movedHere'
               AND json_extract(task_events.body, '$.moved.saved.fromTaskId') = ?1
         )
         ORDER BY created_at_ms"
    );
    collect(conn, &sql, [from.to_string()], task_row)
}

pub fn task_from_message_title(
    conn: &Connection,
    origin: InboxMessageId,
    title: &str,
) -> Result<Option<Task>> {
    let sql = format!(
        "SELECT {TASK_COLUMNS} FROM tasks WHERE origin_message_id = ?1 AND title = ?2 ORDER BY number LIMIT 1"
    );
    Ok(conn
        .query_row(&sql, params![origin.to_string(), title], task_row)
        .optional()?)
}

pub fn events(conn: &Connection, task_id: TaskId) -> Result<Vec<TaskEvent>> {
    let sql = format!("SELECT {EVENT_COLUMNS} FROM task_events WHERE task_id = ?1 ORDER BY seq");
    mark_combined_reviews(conn, collect(conn, &sql, [task_id.to_string()], event_row)?)
}

pub fn pull_request_card_events(conn: &Connection, task_id: TaskId) -> Result<Vec<TaskEvent>> {
    let sql = format!(
        "SELECT {EVENT_COLUMNS} FROM task_events
         WHERE task_id = ?1
           AND json_extract(body, '$.type') IN ('pullRequestMergeCardPosted', 'onSecondTarget')
         ORDER BY seq"
    );
    collect(conn, &sql, [task_id.to_string()], event_row)
}

pub fn state_before_waiting(conn: &Connection, task_id: TaskId) -> Result<TaskState> {
    Ok(conn
        .query_row(
            "SELECT json_extract(body, '$.from') FROM task_events
             WHERE task_id = ?1
               AND json_extract(body, '$.type') = 'stateChanged'
               AND json_extract(body, '$.to') = 'waiting'
             ORDER BY seq DESC LIMIT 1",
            [task_id.to_string()],
            |row| parse(row, 0),
        )
        .optional()?
        .unwrap_or(TaskState::Running))
}

pub fn card(conn: &Connection, id: CardId) -> Result<Option<Card>> {
    let sql = format!("SELECT {CARD_COLUMNS} FROM cards WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], card_row)
        .optional()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardOrigin {
    App,
    Assistant,
    Crewmate,
    Permission,
}

impl CardOrigin {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Assistant => "assistant",
            Self::Crewmate => "crewmate",
            Self::Permission => "permission",
        }
    }

    pub(crate) fn wants_answers(self) -> bool {
        matches!(self, Self::Assistant | Self::Crewmate)
    }

    fn parse(value: &str) -> Result<Self> {
        [Self::App, Self::Assistant, Self::Crewmate, Self::Permission]
            .into_iter()
            .find(|origin| origin.as_str() == value)
            .ok_or_else(|| Error::Corrupt(format!("unknown card origin {value}")))
    }
}

pub(crate) fn card_origin(conn: &Connection, id: CardId) -> Result<Option<CardOrigin>> {
    conn.query_row(
        "SELECT posted_by FROM cards WHERE id = ?1",
        [id.to_string()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|value| CardOrigin::parse(&value))
    .transpose()
}

pub fn open_cloud_reload_cards(
    conn: &Connection,
    session_id: AgentSessionId,
) -> Result<Vec<CardId>> {
    let mut statement = conn.prepare(
        "SELECT id FROM cards
         WHERE cloud_reload_session_id = ?1 AND answer IS NULL AND expired_at_ms IS NULL",
    )?;
    let rows = statement.query_map([session_id.to_string()], |row| parse(row, 0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<CardId>>>()?)
}

pub fn cloud_reload_session(conn: &Connection, card_id: CardId) -> Result<Option<AgentSessionId>> {
    Ok(conn
        .query_row(
            "SELECT cloud_reload_session_id FROM cards
             WHERE id = ?1 AND cloud_reload_session_id IS NOT NULL",
            [card_id.to_string()],
            |row| parse(row, 0),
        )
        .optional()?)
}

pub fn cards(conn: &Connection, task_id: TaskId) -> Result<Vec<Card>> {
    let sql =
        format!("SELECT {CARD_COLUMNS} FROM cards WHERE task_id = ?1 ORDER BY created_at_ms, id");
    collect(conn, &sql, [task_id.to_string()], card_row)
}

pub fn open_decisions(conn: &Connection, task_id: TaskId) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT {CARD_COLUMNS} FROM cards
         WHERE task_id = ?1 AND kind = 'decision' AND answer IS NULL AND expired_at_ms IS NULL
         ORDER BY created_at_ms, id"
    );
    collect(conn, &sql, [task_id.to_string()], card_row)
}

pub fn session(conn: &Connection, id: AgentSessionId) -> Result<Option<AgentSession>> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM agent_sessions WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], session_row)
        .optional()?)
}

pub fn require_agent_session(conn: &Connection, id: AgentSessionId) -> Result<AgentSession> {
    session(conn, id)?.ok_or_else(|| Error::NotFound {
        kind: "agent session",
        id: id.to_string(),
    })
}

pub fn sessions(conn: &Connection, task_id: TaskId) -> Result<Vec<AgentSession>> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM agent_sessions WHERE task_id = ?1 ORDER BY created_at_ms, id"
    );
    collect(conn, &sql, [task_id.to_string()], session_row)
}

pub fn session_model_identities(conn: &Connection, task_id: TaskId) -> Result<SessionModels> {
    let mut models = SessionModels::default();
    add_model_identities(conn, task_id, &mut models)?;
    Ok(models)
}

pub fn add_model_identities(
    conn: &Connection,
    task_id: TaskId,
    models: &mut SessionModels,
) -> Result<()> {
    let mut statement = conn.prepare(
        "SELECT id, resolved_model, model_refused FROM agent_sessions WHERE task_id = ?1",
    )?;
    let rows = statement.query_map([task_id.to_string()], |row| {
        Ok((
            parse(row, 0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, bool>(2)?,
        ))
    })?;
    for row in rows {
        let (id, model, refused) = row?;
        if let Some(model) = model {
            models.set_current(id, model);
        }
        if refused {
            models.mark_refused(id);
        }
    }
    let mut statement = conn.prepare(
        "SELECT session_models.session_id, session_models.model FROM session_models
         JOIN agent_sessions ON agent_sessions.id = session_models.session_id
         WHERE agent_sessions.task_id = ?1 ORDER BY session_models.rowid",
    )?;
    let rows = statement.query_map([task_id.to_string()], |row| {
        Ok((parse(row, 0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, model) = row?;
        models.add_earlier(id, model);
    }
    Ok(())
}

pub fn open_sessions(conn: &Connection) -> Result<Vec<AgentSession>> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM agent_sessions WHERE state != 'closed' ORDER BY created_at_ms, id"
    );
    collect(conn, &sql, [], session_row)
}

pub fn inbox_message(conn: &Connection, id: InboxMessageId) -> Result<Option<InboxMessage>> {
    let sql = format!("SELECT {INBOX_COLUMNS} FROM inbox_messages WHERE id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], inbox_message_row)
        .optional()?)
}

pub fn require_inbox_message(conn: &Connection, id: InboxMessageId) -> Result<InboxMessage> {
    inbox_message(conn, id)?.ok_or_else(|| Error::NotFound {
        kind: "inbox message",
        id: id.to_string(),
    })
}

pub fn oldest_unacknowledged_inbox_message(
    conn: &Connection,
    recipient: &InboxRecipient,
) -> Result<Option<InboxMessage>> {
    let (kind, session_id) = recipient_parts(recipient);
    let sql = format!(
        "SELECT {INBOX_COLUMNS} FROM inbox_messages
         WHERE acknowledged_at_ms IS NULL AND recipient_kind = ?1 AND recipient_session_id IS ?2
         ORDER BY seq LIMIT 1"
    );
    Ok(conn
        .query_row(&sql, params![kind, session_id], inbox_message_row)
        .optional()?)
}

pub fn unacknowledged_inbox_messages(
    conn: &Connection,
    recipient: &InboxRecipient,
) -> Result<Vec<InboxMessage>> {
    let (kind, session_id) = recipient_parts(recipient);
    let sql = format!(
        "SELECT {INBOX_COLUMNS} FROM inbox_messages
         WHERE acknowledged_at_ms IS NULL AND recipient_kind = ?1 AND recipient_session_id IS ?2
         ORDER BY seq"
    );
    collect(conn, &sql, params![kind, session_id], inbox_message_row)
}

pub fn has_acknowledged_inbox_message(
    conn: &Connection,
    recipient: &InboxRecipient,
) -> Result<bool> {
    let (kind, session_id) = recipient_parts(recipient);
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM inbox_messages
         WHERE acknowledged_at_ms IS NOT NULL AND recipient_kind = ?1 AND recipient_session_id IS ?2)",
        params![kind, session_id],
        |row| row.get::<_, bool>(0),
    )?)
}

pub fn insert_assistant_action(
    conn: &Connection,
    action: &AssistantAction,
    at_ms: i64,
) -> Result<()> {
    let message = require_inbox_message(conn, action.message_id)?;
    if message.recipient != InboxRecipient::Assistant {
        return Err(Error::Invalid(format!(
            "inbox message {} is not an assistant message",
            action.message_id
        )));
    }
    require_task(conn, action.task_id)?;
    let body = serde_json::to_string(&action.action).map_err(|e| Error::Corrupt(e.to_string()))?;
    conn.execute(
        "INSERT INTO assistant_actions (message_id, task_id, action, confirmed, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (message_id, task_id, action) DO UPDATE SET confirmed = excluded.confirmed",
        params![
            action.message_id.to_string(),
            action.task_id.to_string(),
            body,
            action.confirmed,
            at_ms
        ],
    )?;
    Ok(())
}

pub fn assistant_actions(
    conn: &Connection,
    message_id: InboxMessageId,
) -> Result<Vec<AssistantAction>> {
    let mut statement = conn.prepare(
        "SELECT task_id, action, confirmed FROM assistant_actions WHERE message_id = ?1 ORDER BY seq",
    )?;
    let rows = statement.query_map([message_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, bool>(2)?,
        ))
    })?;
    let mut actions = Vec::new();
    for row in rows {
        let (task_id, action, confirmed) = row?;
        actions.push(AssistantAction {
            message_id,
            task_id: task_id
                .parse()
                .map_err(|e| Error::Corrupt(format!("assistant action task id: {e}")))?,
            action: serde_json::from_str(&action)
                .map_err(|e| Error::Corrupt(format!("assistant action body: {e}")))?,
            confirmed,
        });
    }
    Ok(actions)
}

pub fn insert_inbox_message(
    conn: &Connection,
    recipient: &InboxRecipient,
    body: InboxMessageBody,
    created_at_ms: i64,
) -> Result<InboxMessage> {
    let id = InboxMessageId::new();
    let (kind, session_id) = recipient_parts(recipient);
    let body_json = serde_json::to_string(&body).map_err(|e| Error::Invalid(e.to_string()))?;
    conn.execute(
        "INSERT INTO inbox_messages
         (id, recipient_kind, recipient_session_id, body, created_at_ms, acknowledged_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
        params![id.to_string(), kind, session_id, body_json, created_at_ms],
    )?;
    Ok(InboxMessage {
        id,
        seq: conn.last_insert_rowid(),
        recipient: recipient.clone(),
        body,
        created_at_ms,
        acknowledged_at_ms: None,
        delivery_attempts: 0,
    })
}

pub fn assistant_session(conn: &Connection) -> Result<Option<StoredAssistantSession>> {
    Ok(conn
        .query_row(
            "SELECT agent, acp_session_id, first_prompt_done FROM assistant_session WHERE id = 1",
            [],
            |row| {
                Ok(StoredAssistantSession {
                    agent: parse::<AgentKind>(row, 0)?,
                    acp_session_id: row.get::<_, String>(1)?,
                    first_prompt_done: row.get::<_, bool>(2)?,
                })
            },
        )
        .optional()?)
}

pub fn due_timers(conn: &Connection, now_ms: i64) -> Result<Vec<Timer>> {
    let sql = format!(
        "SELECT {TIMER_COLUMNS} FROM timers
         WHERE fired_at_ms IS NULL AND wake_at_ms <= ?1
         ORDER BY wake_at_ms, seq"
    );
    collect(conn, &sql, [now_ms], timer_row)
}

pub fn next_timer_wake_at_ms(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT MIN(wake_at_ms) FROM timers WHERE fired_at_ms IS NULL",
            [],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

const SCHEDULE_SELECT: &str = "SELECT schedules.id, schedules.project_id, schedules.name, schedules.text, schedules.rule, schedules.paused_at_ms, schedules.created_at_ms, schedules.last_run_at_ms,
            (SELECT MIN(timers.wake_at_ms) FROM timers WHERE timers.schedule_id = schedules.id AND timers.fired_at_ms IS NULL)
     FROM schedules";

fn schedule_row(row: &Row<'_>) -> rusqlite::Result<Schedule> {
    Ok(Schedule {
        id: parse(row, 0)?,
        project_id: parse(row, 1)?,
        name: row.get(2)?,
        text: row.get(3)?,
        rule: json(row, 4)?,
        paused: row.get::<_, Option<i64>>(5)?.is_some(),
        created_at_ms: row.get(6)?,
        last_run_at_ms: row.get(7)?,
        next_run_at_ms: row.get(8)?,
    })
}

pub fn schedule(conn: &Connection, id: ScheduleId) -> Result<Option<Schedule>> {
    let sql = format!("{SCHEDULE_SELECT} WHERE schedules.id = ?1");
    Ok(conn
        .query_row(&sql, [id.to_string()], schedule_row)
        .optional()?)
}

pub fn require_schedule(conn: &Connection, id: ScheduleId) -> Result<Schedule> {
    schedule(conn, id)?.ok_or_else(|| Error::NotFound {
        kind: "schedule",
        id: id.to_string(),
    })
}

pub fn no_project_yet(conn: &Connection) -> Result<bool> {
    Ok(
        conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM projects)", [], |row| {
            row.get(0)
        })?,
    )
}

pub fn schedules(conn: &Connection) -> Result<Vec<Schedule>> {
    let sql = format!(
        "{SCHEDULE_SELECT}
         JOIN projects ON projects.id = schedules.project_id
         WHERE projects.removed_at_ms IS NULL
         ORDER BY schedules.seq"
    );
    collect(conn, &sql, [], schedule_row)
}

pub fn timer_schedule_id(conn: &Connection, timer_id: TimerId) -> Result<Option<ScheduleId>> {
    conn.query_row(
        "SELECT schedule_id FROM timers WHERE id = ?1",
        [timer_id.to_string()],
        |row| parse_optional(row, 0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(Into::into)
}

pub fn all_tasks(conn: &Connection) -> Result<Vec<Task>> {
    let sql = "SELECT tasks.id, tasks.project_id, tasks.title, tasks.brief, tasks.state, tasks.number, tasks.created_at_ms, tasks.updated_at_ms FROM tasks JOIN projects ON projects.id = tasks.project_id WHERE projects.removed_at_ms IS NULL ORDER BY tasks.project_id, tasks.number";
    collect(conn, sql, [], task_row)
}

pub fn task_summaries(conn: &Connection) -> Result<Vec<TaskSummary>> {
    let sql = "SELECT tasks.id, tasks.project_id, tasks.title, tasks.state, tasks.number, tasks.created_at_ms, tasks.updated_at_ms FROM tasks JOIN projects ON projects.id = tasks.project_id WHERE projects.removed_at_ms IS NULL ORDER BY tasks.project_id, tasks.number";
    collect(conn, sql, [], |row| {
        Ok(TaskSummary {
            id: parse(row, 0)?,
            project_id: parse(row, 1)?,
            title: row.get(2)?,
            state: parse(row, 3)?,
            number: row.get(4)?,
            created_at_ms: row.get(5)?,
            updated_at_ms: row.get(6)?,
        })
    })
}

pub fn open_cards(conn: &Connection) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT {CARD_COLUMNS} FROM cards
         JOIN tasks ON tasks.id = cards.task_id
         JOIN projects ON projects.id = tasks.project_id
         WHERE cards.resolved_at_ms IS NULL AND projects.removed_at_ms IS NULL
         ORDER BY cards.kind = 'note', cards.created_at_ms, cards.id"
    );
    collect(conn, &sql, [], card_row)
}

pub fn unnoticed_cards(conn: &Connection) -> Result<Vec<WaitingCard>> {
    let sql = "SELECT cards.purpose, cards.title, tasks.id, tasks.project_id FROM cards JOIN tasks ON tasks.id = cards.task_id JOIN projects ON projects.id = tasks.project_id WHERE cards.kind = 'decision' AND cards.resolved_at_ms IS NULL AND cards.noticed_at_ms IS NULL AND projects.removed_at_ms IS NULL ORDER BY cards.created_at_ms, cards.id";
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut waiting = Vec::with_capacity(rows.len());
    for (purpose, title, task_id, project_id) in rows {
        let purpose = CardPurpose::from_db_str(&purpose)
            .ok_or_else(|| Error::Corrupt(format!("unknown card purpose `{purpose}`")))?;
        let task_id = task_id
            .parse::<TaskId>()
            .map_err(|error| Error::Corrupt(error.to_string()))?;
        let project_id = project_id
            .parse::<ProjectId>()
            .map_err(|error| Error::Corrupt(error.to_string()))?;
        let task = require_task(conn, task_id)?;
        let project = project(conn, project_id)?.ok_or_else(|| Error::NotFound {
            kind: "project",
            id: project_id.to_string(),
        })?;
        waiting.push(WaitingCard {
            purpose,
            task_key: project.task_key(task.number),
            title,
        });
    }
    Ok(waiting)
}

pub fn local_crewmates_working(conn: &Connection, since_ms: i64) -> Result<bool> {
    let sql = "SELECT EXISTS (
        SELECT 1 FROM agent_sessions
        JOIN inbox_messages ON inbox_messages.recipient_session_id = agent_sessions.id
        WHERE agent_sessions.state = 'active'
            AND agent_sessions.worker_location = 'local'
            AND inbox_messages.acknowledged_at_ms IS NULL
            AND inbox_messages.delivery_started_at_ms >= ?1
            AND NOT (
                agent_sessions.role = 'builder'
                AND EXISTS (
                    SELECT 1 FROM cards
                    WHERE cards.task_id = agent_sessions.task_id
                        AND cards.purpose = 'permission'
                        AND cards.resolved_at_ms IS NULL
                )
            )
    )";
    Ok(conn.query_row(sql, [since_ms], |row| row.get(0))?)
}

pub fn recent_cards(conn: &Connection, limit: i64) -> Result<Vec<Card>> {
    let sql = format!(
        "SELECT {CARD_COLUMNS} FROM cards
         JOIN tasks ON tasks.id = cards.task_id
         JOIN projects ON projects.id = tasks.project_id
         WHERE projects.removed_at_ms IS NULL
         ORDER BY cards.created_at_ms DESC, cards.id DESC LIMIT ?1"
    );
    let mut cards = collect(conn, &sql, [limit], card_row)?;
    cards.reverse();
    Ok(cards)
}

pub fn session_messages(conn: &Connection, task_id: TaskId) -> Result<Vec<InboxMessage>> {
    let sql = format!(
        "SELECT {INBOX_COLUMNS} FROM inbox_messages
         WHERE recipient_session_id IN (SELECT id FROM agent_sessions WHERE task_id = ?1)
            OR json_extract(body, '$.sessionId') IN (SELECT id FROM agent_sessions WHERE task_id = ?1)
         ORDER BY seq"
    );
    collect(conn, &sql, [task_id.to_string()], inbox_message_row)
}

pub fn recent_events(conn: &Connection, limit: i64) -> Result<Vec<TaskEvent>> {
    let sql = "SELECT task_events.seq, task_events.task_id, task_events.at_ms, task_events.body FROM task_events LEFT JOIN tasks ON tasks.id = task_events.task_id LEFT JOIN projects ON projects.id = tasks.project_id WHERE task_events.task_id IS NULL OR projects.removed_at_ms IS NULL ORDER BY task_events.seq DESC LIMIT ?1";
    let mut events = collect(conn, sql, [limit], event_row)?;
    events.reverse();
    mark_combined_reviews(conn, events)
}

pub fn remembered_commands(conn: &Connection) -> Result<Vec<RememberedCommand>> {
    let sql = "SELECT remembered_commands.project_id, remembered_commands.command, remembered_commands.created_at_ms FROM remembered_commands JOIN projects ON projects.id = remembered_commands.project_id WHERE projects.removed_at_ms IS NULL ORDER BY remembered_commands.project_id, remembered_commands.command";
    collect(conn, sql, [], |row| {
        Ok(RememberedCommand {
            project_id: parse(row, 0)?,
            command: row.get(1)?,
            created_at_ms: row.get(2)?,
        })
    })
}

pub fn is_remembered(conn: &Connection, project_id: ProjectId, command: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM remembered_commands
            JOIN projects ON projects.id = remembered_commands.project_id
            WHERE remembered_commands.project_id = ?1
                AND remembered_commands.command = ?2
                AND projects.removed_at_ms IS NULL
        )",
        params![project_id.to_string(), command],
        |row| row.get(0),
    )?)
}

pub fn settings(conn: &Connection) -> Result<StoredSettings> {
    let (claude_api_key_was_chosen, assistant_agent, reviewer_agent, notify_cards, stay_awake, let_computers_in) = conn.query_row(
        "SELECT claude_sign_in = 'api_key', assistant_agent, reviewer_agent, notify_cards, stay_awake, let_computers_in FROM app_settings WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, parse_optional(row, 1)?, parse_optional(row, 2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
    )?;
    Ok(StoredSettings {
        claude_api_key_was_chosen,
        assistant_agent,
        reviewer_agent,
        notify_cards,
        stay_awake,
        let_computers_in,
    })
}

pub fn keyboard(conn: &Connection) -> Result<KeyboardView> {
    let mut statement = conn.prepare("SELECT command, keys FROM key_bindings ORDER BY command")?;
    let bindings = statement
        .query_map([], |row| {
            Ok(KeyBinding {
                command: row.get(0)?,
                keys: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let learned = key_hint_commands(conn, "learned_at_ms")?;
    let shown = key_hint_commands(conn, "shown_at_ms")?;
    Ok(KeyboardView {
        bindings,
        learned,
        shown,
    })
}

fn key_hint_commands(conn: &Connection, column: &str) -> Result<Vec<String>> {
    let mut statement = conn.prepare(&format!(
        "SELECT command FROM key_hints WHERE {column} IS NOT NULL ORDER BY command"
    ))?;
    let commands = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(commands)
}

pub fn last_event_seq(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM task_events", [], |row| {
            row.get(0)
        })?,
    )
}

pub fn has_event(conn: &Connection, task_id: TaskId, kind: &TaskEventKind) -> Result<bool> {
    let body = serde_json::to_string(kind).map_err(|e| Error::Corrupt(e.to_string()))?;
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id = ?1 AND body = ?2)",
        params![task_id.to_string(), body],
        |row| row.get(0),
    )
    .map_err(Into::into)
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
        task_id: Some(task_id),
        at_ms,
        kind,
        combined_review: false,
    })
}

pub fn append_global_event(
    conn: &Connection,
    at_ms: i64,
    kind: TaskEventKind,
) -> Result<TaskEvent> {
    let body = serde_json::to_string(&kind).map_err(|e| Error::Corrupt(e.to_string()))?;
    conn.execute(
        "INSERT INTO task_events (task_id, at_ms, body) VALUES (NULL, ?1, ?2)",
        params![at_ms, body],
    )?;
    Ok(TaskEvent {
        seq: conn.last_insert_rowid(),
        task_id: None,
        at_ms,
        kind,
        combined_review: false,
    })
}

pub fn reply_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

pub fn latest_exchange(conn: &Connection) -> Result<Option<Exchange>> {
    Ok(recent_exchanges(conn, 1)?.pop())
}

pub fn recent_exchanges(conn: &Connection, limit: i64) -> Result<Vec<Exchange>> {
    let sql = "SELECT inbox_messages.id, inbox_messages.body, inbox_messages.created_at_ms, inbox_messages.acknowledged_at_ms, inbox_messages.reply
             FROM inbox_messages
             JOIN projects ON projects.id = json_extract(inbox_messages.body, '$.projectId')
             WHERE inbox_messages.recipient_kind = 'assistant'
               AND json_extract(inbox_messages.body, '$.type') = 'userMessage'
               AND projects.removed_at_ms IS NULL
             ORDER BY inbox_messages.seq DESC LIMIT ?1";
    let rows = collect(conn, sql, [limit], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    rows.into_iter()
        .rev()
        .map(|(id, body, created_at_ms, acknowledged_at_ms, reply)| {
            let body: InboxMessageBody =
                serde_json::from_str(&body).map_err(|e| Error::Corrupt(e.to_string()))?;
            let InboxMessageBody::UserMessage {
                project_id,
                text,
                attachments,
            } = body
            else {
                return Err(Error::Corrupt(
                    "inbox body type does not match its tag".to_owned(),
                ));
            };
            Ok(Exchange {
                message_id: id
                    .parse::<InboxMessageId>()
                    .map_err(|e| Error::Corrupt(e.to_string()))?,
                project_id,
                text,
                attachments,
                sent_at_ms: created_at_ms,
                handled_at_ms: acknowledged_at_ms,
                reply: reply.as_deref().and_then(reply_line),
            })
        })
        .collect()
}

pub(crate) fn collect<T, P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map(params, map)?;
    Ok(rows.collect::<rusqlite::Result<Vec<T>>>()?)
}

#[cfg(test)]
mod tests {
    use super::reply_line;

    #[test]
    fn the_reply_line_is_the_last_non_empty_line_trimmed() {
        assert_eq!(
            reply_line("First paragraph.\n\nSecond line.\n"),
            Some("Second line.".to_owned())
        );
        assert_eq!(reply_line("one\n\n   \n\t\n"), Some("one".to_owned()));
        assert_eq!(reply_line(" padded  "), Some("padded".to_owned()));
        assert_eq!(reply_line("\n  \n\t\n"), None);
        assert_eq!(reply_line(""), None);
    }
}
