use crewdeck_types::{
    Hook, HookEvent, HookId, HookKind, HookMessageId, HookRun, KeyLink, ProjectId, TaskEvent,
    TaskId,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use crate::queries::{self, EVENT_COLUMNS, collect, event_row, json, parse, parse_optional};
use crate::{AttachmentFile, Error, Reader, Result, Writer};

pub const HOOK_NAME_MAX_CHARS: usize = 40;
pub const HOOK_FAILURES_BEFORE_PAUSE: usize = 10;
pub const HOOK_RUNS_BEFORE_PAUSE: usize = 30;
pub const HOOK_RUNS_WINDOW_MS: i64 = 10 * 60 * 1_000;
pub const HOOK_TRIES: u32 = 3;
const RUNS_KEPT: i64 = 100;
const TURNED_OFF: &str = "the hook was turned off before this was sent";
const STOPPED_WHILE_SENDING: &str = "crewdeck stopped while this was sent";
const STOPPED_WHILE_RUNNING: &str =
    "crewdeck stopped while the script ran, and it never runs a script twice";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HookError {
    #[error("write a name for the hook first")]
    NameEmpty,
    #[error("the name can have at most {HOOK_NAME_MAX_CHARS} characters; this one has {0}")]
    NameTooLong(usize),
    #[error("there is already a hook named {0} here; choose another name")]
    NameTaken(String),
    #[error("choose at least one event for the hook")]
    NoEvents,
    #[error("a before-start script runs when a new task starts, so it takes no events")]
    EventsNotUsed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewHook {
    pub name: String,
    pub project_id: Option<ProjectId>,
    pub kind: HookKind,
    pub events: Vec<HookEvent>,
    pub command: Option<Vec<String>>,
    pub key: Option<KeyLink>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewHookRun {
    pub task_id: TaskId,
    pub event: HookEvent,
    pub event_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueHookRun {
    pub id: HookMessageId,
    pub hook: Hook,
    pub task_id: TaskId,
    pub event: HookEvent,
    pub event_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Succeeded,
    Failed { detail: String },
    TryAgain { at_ms: i64, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartScript {
    Run(HookMessageId),
    Skip(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct StartText {
    pub hook: String,
    pub text: Result<AttachmentFile, String>,
}

const HOOK_COLUMNS: &str = "hooks.id, hooks.name, hooks.project_id, hooks.kind, hooks.events, hooks.command, hooks.key_service, hooks.key_name, hooks.enabled, hooks.paused_reason, hooks.created_at_ms";

fn hook_row(row: &Row<'_>) -> rusqlite::Result<Hook> {
    let command: Option<String> = row.get(5)?;
    let service: Option<String> = row.get(6)?;
    let name: Option<String> = row.get(7)?;
    Ok(Hook {
        id: parse(row, 0)?,
        name: row.get(1)?,
        project_id: parse_optional(row, 2)?,
        kind: parse(row, 3)?,
        events: json(row, 4)?,
        command: command.map(|_| json(row, 5)).transpose()?,
        key: service
            .zip(name)
            .map(|(service, name)| KeyLink { service, name }),
        key_problem: None,
        enabled: row.get(8)?,
        paused_reason: row.get(9)?,
        created_at_ms: row.get(10)?,
        runs: Vec::new(),
    })
}

fn hook(conn: &Connection, id: HookId) -> Result<Hook> {
    conn.query_row(
        &format!("SELECT {HOOK_COLUMNS} FROM hooks WHERE id = ?1"),
        [id.to_string()],
        hook_row,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound {
        kind: "hook",
        id: id.to_string(),
    })
}

fn hooks(conn: &Connection) -> Result<Vec<Hook>> {
    collect(
        conn,
        &format!("SELECT {HOOK_COLUMNS} FROM hooks ORDER BY created_at_ms, id"),
        [],
        hook_row,
    )
}

fn runs_of(conn: &Connection, hook_id: HookId, limit: i64) -> Result<Vec<HookRun>> {
    let mut statement = conn.prepare_cached(
        "SELECT hook_runs.id, hook_runs.event, hook_runs.tries, hook_runs.result, hook_runs.detail,
                hook_runs.next_try_at_ms, hook_runs.created_at_ms, hook_runs.ended_at_ms,
                projects.name, tasks.number
         FROM hook_runs
         JOIN tasks ON tasks.id = hook_runs.task_id
         JOIN projects ON projects.id = tasks.project_id
         WHERE hook_runs.hook_id = ?1
         ORDER BY hook_runs.created_at_ms DESC, hook_runs.id DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(params![hook_id.to_string(), limit], |row| {
        Ok(HookRun {
            id: parse(row, 0)?,
            event: parse(row, 1)?,
            tries: row.get(2)?,
            succeeded: row
                .get::<_, Option<String>>(3)?
                .map(|result| result == "succeeded"),
            detail: row.get(4)?,
            next_try_at_ms: row.get(5)?,
            created_at_ms: row.get(6)?,
            ended_at_ms: row.get(7)?,
            task: format!(
                "{}-{}",
                crewdeck_types::project_key(&row.get::<_, String>(8)?),
                row.get::<_, i64>(9)?
            ),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

impl NewHook {
    pub fn checked_name(&self) -> Result<String, HookError> {
        let name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err(HookError::NameEmpty);
        }
        let chars = name.chars().count();
        if chars > HOOK_NAME_MAX_CHARS {
            return Err(HookError::NameTooLong(chars));
        }
        match (self.kind, self.events.is_empty()) {
            (HookKind::BeforeStart, false) => Err(HookError::EventsNotUsed),
            (HookKind::BeforeStart, true) | (_, false) => Ok(name),
            (_, true) => Err(HookError::NoEvents),
        }
    }
}

fn to_json(value: &impl serde::Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|error| Error::Invalid(error.to_string()))
}

fn end_waiting_runs(tx: &Transaction<'_>, id: HookId, detail: &str, now: i64) -> Result<()> {
    tx.execute(
        "UPDATE hook_runs SET result = 'failed', detail = ?1, ended_at_ms = ?2, next_try_at_ms = NULL
         WHERE hook_id = ?3 AND result IS NULL AND next_try_at_ms IS NOT NULL",
        params![detail, now, id.to_string()],
    )?;
    Ok(())
}

fn pause(tx: &Transaction<'_>, id: HookId, reason: &str) -> Result<()> {
    tx.execute(
        "UPDATE hooks SET enabled = 0, paused_reason = ?1 WHERE id = ?2",
        params![reason, id.to_string()],
    )?;
    Ok(())
}

fn runs_since(tx: &Transaction<'_>, id: HookId, since_ms: i64) -> Result<usize> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM hook_runs WHERE hook_id = ?1 AND created_at_ms > ?2",
        params![id.to_string(), since_ms],
        |row| row.get(0),
    )?;
    usize::try_from(count).map_err(|error| Error::Corrupt(error.to_string()))
}

fn has_room(tx: &Transaction<'_>, id: HookId, now: i64) -> Result<bool> {
    if runs_since(tx, id, now.saturating_sub(HOOK_RUNS_WINDOW_MS))? < HOOK_RUNS_BEFORE_PAUSE {
        return Ok(true);
    }
    pause(
        tx,
        id,
        &format!("it ran more than {HOOK_RUNS_BEFORE_PAUSE} times in 10 minutes"),
    )?;
    Ok(false)
}

fn pause_after_failures(tx: &Transaction<'_>, id: HookId, now: i64) -> Result<()> {
    let limit =
        i64::try_from(HOOK_FAILURES_BEFORE_PAUSE).map_err(|e| Error::Invalid(e.to_string()))?;
    let failed: i64 = tx.query_row(
        "SELECT COUNT(*) FROM (
             SELECT result FROM hook_runs WHERE hook_id = ?1 AND result IS NOT NULL
             ORDER BY ended_at_ms DESC, id DESC LIMIT ?2
         ) WHERE result = 'failed'",
        params![id.to_string(), limit],
        |row| row.get(0),
    )?;
    if failed < limit {
        return Ok(());
    }
    let reason = format!("it failed {HOOK_FAILURES_BEFORE_PAUSE} times in a row");
    pause(tx, id, &reason)?;
    end_waiting_runs(tx, id, "the hook was paused before this was sent", now)
}

fn end_run(
    tx: &Transaction<'_>,
    id: HookMessageId,
    detail: Option<&str>,
    now: i64,
) -> Result<bool> {
    let result = if detail.is_some() {
        "failed"
    } else {
        "succeeded"
    };
    let ended = tx.execute(
        "UPDATE hook_runs SET result = ?1, detail = ?2, ended_at_ms = ?3, next_try_at_ms = NULL
         WHERE id = ?4 AND result IS NULL",
        params![result, detail, now, id.to_string()],
    )?;
    Ok(ended == 1)
}

fn hook_of_run(tx: &Transaction<'_>, id: HookMessageId) -> Result<Option<Hook>> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT {HOOK_COLUMNS} FROM hooks JOIN hook_runs ON hook_runs.hook_id = hooks.id
                 WHERE hook_runs.id = ?1"
            ),
            [id.to_string()],
            hook_row,
        )
        .optional()?)
}

pub(crate) fn delete_of_project(tx: &Transaction<'_>, project_id: ProjectId) -> Result<()> {
    tx.execute(
        "DELETE FROM hooks WHERE project_id = ?1",
        [project_id.to_string()],
    )?;
    Ok(())
}

impl Reader {
    pub fn hooks(&self, runs: i64) -> Result<Vec<Hook>> {
        let mut found = hooks(&self.conn)?;
        for hook in &mut found {
            hook.runs = runs_of(&self.conn, hook.id, runs)?;
        }
        Ok(found)
    }

    pub fn hook(&self, id: HookId) -> Result<Hook> {
        hook(&self.conn, id)
    }

    pub fn start_hooks(&self, project_id: ProjectId) -> Result<Vec<Hook>> {
        collect(
            &self.conn,
            &format!(
                "SELECT {HOOK_COLUMNS} FROM hooks
                 WHERE kind = 'beforeStart' AND (enabled = 1 OR paused_reason IS NOT NULL)
                   AND (project_id IS NULL OR project_id = ?1)
                 ORDER BY created_at_ms, id"
            ),
            [project_id.to_string()],
            hook_row,
        )
    }

    pub fn hooks_behind(&self) -> Result<Vec<(Hook, i64)>> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {HOOK_COLUMNS}, hooks.last_event_seq FROM hooks
             WHERE kind <> 'beforeStart' AND enabled = 1
               AND last_event_seq < (SELECT COALESCE(MAX(seq), 0) FROM task_events)
             ORDER BY created_at_ms, id"
        ))?;
        let rows = statement.query_map([], |row| Ok((hook_row(row)?, row.get(11)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn events_after(&self, seq: i64, limit: i64) -> Result<Vec<TaskEvent>> {
        collect(
            &self.conn,
            &format!(
                "SELECT {EVENT_COLUMNS} FROM task_events WHERE seq > ?1 ORDER BY seq LIMIT ?2"
            ),
            [seq, limit],
            event_row,
        )
    }

    pub fn due_hook_runs(&self, now: i64) -> Result<Vec<DueHookRun>> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {HOOK_COLUMNS}, hook_runs.id, hook_runs.task_id, hook_runs.event, hook_runs.event_seq
             FROM hook_runs JOIN hooks ON hooks.id = hook_runs.hook_id
             WHERE hook_runs.result IS NULL AND hook_runs.next_try_at_ms <= ?1
             ORDER BY hook_runs.event_seq, hook_runs.id"
        ))?;
        let rows = statement.query_map([now], |row| {
            Ok(DueHookRun {
                hook: hook_row(row)?,
                id: parse(row, 11)?,
                task_id: parse(row, 12)?,
                event: parse(row, 13)?,
                event_seq: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn next_hook_try_at_ms(&self, after: i64) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MIN(next_try_at_ms) FROM hook_runs WHERE result IS NULL AND next_try_at_ms > ?1",
            [after],
            |row| row.get(0),
        )?)
    }
}

impl Writer {
    pub async fn add_hook(&self, new: NewHook) -> Result<Hook> {
        let name = new.checked_name()?;
        let mut events = new.events;
        events.sort_by_key(|event| HookEvent::ALL.iter().position(|known| known == event));
        events.dedup();
        let events = to_json(&events)?;
        let command = new.command.as_ref().map(to_json).transpose()?;
        self.write(move |tx, now| {
            if let Some(project_id) = new.project_id
                && queries::project(tx, project_id)?.is_none()
            {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            let project = new.project_id.map(|id| id.to_string());
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM hooks WHERE project_id IS ?1 AND name = ?2)",
                params![project, name],
                |row| row.get(0),
            )?;
            if taken {
                return Err(HookError::NameTaken(name).into());
            }
            let id = HookId::new();
            tx.execute(
                "INSERT INTO hooks (id, name, project_id, kind, events, command, key_service, key_name, last_event_seq, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id.to_string(),
                    name,
                    project,
                    new.kind.as_str(),
                    events,
                    command,
                    new.key.as_ref().map(|key| &key.service),
                    new.key.as_ref().map(|key| &key.name),
                    queries::last_event_seq(tx)?,
                    now
                ],
            )?;
            hook(tx, id)
        })
        .await
    }

    pub async fn set_hook_enabled(&self, id: HookId, on: bool) -> Result<Hook> {
        self.write(move |tx, now| {
            let found = hook(tx, id)?;
            if on && !found.enabled {
                tx.execute(
                    "DELETE FROM hook_runs WHERE hook_id = ?1 AND result IS NOT NULL",
                    [id.to_string()],
                )?;
                tx.execute(
                    "UPDATE hooks SET enabled = 1, paused_reason = NULL, last_event_seq = ?1 WHERE id = ?2",
                    params![queries::last_event_seq(tx)?, id.to_string()],
                )?;
            }
            if !on {
                tx.execute(
                    "UPDATE hooks SET enabled = 0, paused_reason = NULL WHERE id = ?1",
                    [id.to_string()],
                )?;
                end_waiting_runs(tx, id, TURNED_OFF, now)?;
            }
            hook(tx, id)
        })
        .await
    }

    pub async fn delete_hook(&self, id: HookId) -> Result<()> {
        self.write(move |tx, _now| {
            hook(tx, id)?;
            tx.execute("DELETE FROM hooks WHERE id = ?1", [id.to_string()])?;
            Ok(())
        })
        .await
    }

    pub async fn queue_hook_runs(
        &self,
        id: HookId,
        after: i64,
        through: i64,
        runs: Vec<NewHookRun>,
    ) -> Result<()> {
        self.write(move |tx, now| {
            let moved = tx.execute(
                "UPDATE hooks SET last_event_seq = ?1 WHERE id = ?2 AND enabled = 1 AND last_event_seq = ?3",
                params![through, id.to_string(), after],
            )?;
            if moved == 0 {
                return Ok(());
            }
            for run in runs {
                if !has_room(tx, id, now)? {
                    return Ok(());
                }
                tx.execute(
                    "INSERT OR IGNORE INTO hook_runs (id, hook_id, task_id, event, event_seq, next_try_at_ms, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![
                        HookMessageId::new().to_string(),
                        id.to_string(),
                        run.task_id.to_string(),
                        run.event.as_str(),
                        run.event_seq,
                        now
                    ],
                )?;
            }
            tx.execute(
                "DELETE FROM hook_runs WHERE hook_id = ?1 AND result IS NOT NULL AND id NOT IN (
                     SELECT id FROM hook_runs WHERE hook_id = ?1
                     ORDER BY created_at_ms DESC, id DESC LIMIT ?2)",
                params![id.to_string(), RUNS_KEPT],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn start_hook_run(&self, id: HookMessageId) -> Result<Option<u32>> {
        self.write(move |tx, _now| {
            Ok(tx
                .query_row(
                    "UPDATE hook_runs SET tries = tries + 1, next_try_at_ms = NULL
                     WHERE id = ?1 AND result IS NULL AND next_try_at_ms IS NOT NULL
                     RETURNING tries",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .await
    }

    pub async fn begin_start_script(
        &self,
        hook_id: HookId,
        task_id: TaskId,
    ) -> Result<StartScript> {
        self.write(move |tx, now| {
            let found = hook(tx, hook_id)?;
            if !found.enabled {
                return Ok(StartScript::Skip(found.paused_reason.map_or_else(
                    || "it was turned off".to_owned(),
                    |reason| format!("crewdeck paused it because {reason}"),
                )));
            }
            let ran: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM hook_runs WHERE hook_id = ?1 AND task_id = ?2 AND event_seq IS NULL)",
                params![hook_id.to_string(), task_id.to_string()],
                |row| row.get(0),
            )?;
            if ran {
                return Ok(StartScript::Skip(
                    "it already ran for this task, and crewdeck never runs a script twice"
                        .to_owned(),
                ));
            }
            if !has_room(tx, hook_id, now)? {
                return Ok(StartScript::Skip(
                    "it ran too often in a short time, so crewdeck paused it".to_owned(),
                ));
            }
            let id = HookMessageId::new();
            tx.execute(
                "INSERT INTO hook_runs (id, hook_id, task_id, event, tries, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                params![
                    id.to_string(),
                    hook_id.to_string(),
                    task_id.to_string(),
                    HookEvent::TaskStarted.as_str(),
                    now
                ],
            )?;
            Ok(StartScript::Run(id))
        })
        .await
    }

    pub async fn finish_hook_run(&self, id: HookMessageId, outcome: HookOutcome) -> Result<()> {
        self.write(move |tx, now| {
            let Some(hook) = hook_of_run(tx, id)? else {
                return Ok(());
            };
            let detail = match outcome {
                HookOutcome::TryAgain { at_ms, detail } if hook.enabled => {
                    tx.execute(
                        "UPDATE hook_runs SET next_try_at_ms = ?1, detail = ?2 WHERE id = ?3 AND result IS NULL",
                        params![at_ms, detail, id.to_string()],
                    )?;
                    return Ok(());
                }
                HookOutcome::Failed { detail } | HookOutcome::TryAgain { detail, .. } => {
                    Some(detail)
                }
                HookOutcome::Succeeded => None,
            };
            let ended = end_run(tx, id, detail.as_deref(), now)?;
            let was_turned_off = !hook.enabled && hook.paused_reason.is_none();
            if ended && detail.is_some() && !was_turned_off {
                pause_after_failures(tx, hook.id, now)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn recover_hook_runs(&self) -> Result<()> {
        self.write(|tx, now| {
            tx.execute(
                "UPDATE hook_runs SET next_try_at_ms = ?1
                 WHERE result IS NULL AND next_try_at_ms IS NULL AND tries < ?2
                   AND hook_id IN (SELECT id FROM hooks WHERE enabled = 1 AND kind IN ('webhook', 'slack', 'teams'))",
                params![now, HOOK_TRIES],
            )?;
            tx.execute(
                "UPDATE hook_runs SET result = 'failed', ended_at_ms = ?1,
                     detail = CASE WHEN hook_id IN (SELECT id FROM hooks WHERE command IS NULL) THEN ?2 ELSE ?3 END
                 WHERE result IS NULL AND next_try_at_ms IS NULL",
                params![now, STOPPED_WHILE_SENDING, STOPPED_WHILE_RUNNING],
            )?;
            Ok(())
        })
        .await
    }
}
