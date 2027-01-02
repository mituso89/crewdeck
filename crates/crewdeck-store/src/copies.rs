use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crewdeck_types::{
    Computer, ComputerId, DeviceId, InboxMessageBody, InboxRecipient, Missed, MissedKind, Project,
    ProjectId, SavedStart, SessionRole, SessionState, Task, TaskEventKind, TaskId, TaskState,
    saved_start,
};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::leaving::let_tasks_go_on_in_tx;
use crate::queries::{self, collect, parse};
use crate::{Error, Reader, Result, Store, Writer, open_read_only};

const WHOLE_DATABASE: i32 = -1;
const COPY_BUSY_WAIT: Duration = Duration::from_millis(20);
const MISSED_TEXT_MAX_CHARS: usize = 200;
const SESSION_STAYED_THERE: &str = "crewdeck goes on with this work on another computer, and the session of this crewmate stayed on the old one. Edits that were not committed stayed there too, and recover_crewmate cannot bring this crewmate back. If the commits of its task came along, start a new crewmate with spawn_crewmate. If they did not, the task cannot start again here: settle it as cancelled with settle_task and create a new one with the same brief";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCopy {
    pub device_id: DeviceId,
    pub name: String,
    pub copied_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCopy {
    pub computer_id: ComputerId,
    pub copied_at_ms: Option<i64>,
    pub take_over_number: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedWork {
    pub project: Project,
    pub tasks: Vec<Task>,
    pub with_commits: Vec<TaskId>,
    pub saved: BTreeMap<TaskId, SavedStart>,
}

pub fn schema_version_of(path: &Path) -> Result<i64> {
    let conn = open_read_only(path)?;
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

pub fn record_has_moved_task(path: &Path, from: TaskId, commit: &str) -> Result<bool> {
    let conn = open_read_only(path)?;
    Ok(conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM task_events
             WHERE json_extract(body, '$.type') = 'movedHere'
               AND json_extract(body, '$.moved.saved.fromTaskId') = ?1
               AND json_extract(body, '$.moved.carriedAs') = ?2
         )",
        params![from.to_string(), commit],
        |row| row.get(0),
    )?)
}

pub fn put_aside(path: &Path, aside: &Path) -> Result<()> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "wal_checkpoint", "truncate")?;
    conn.pragma_update(None, "journal_mode", "delete")?;
    conn.close().map_err(|(_, error)| error)?;
    std::fs::rename(path, aside)?;
    Ok(())
}

pub(crate) fn start_after_take_over(conn: &Connection, number: i64) -> Result<()> {
    conn.execute(
        "UPDATE app_settings SET take_over_number = ?1, let_computers_in = 1
         WHERE id = 1 AND take_over_number < ?1",
        [number],
    )?;
    Ok(())
}

fn is_open(state: TaskState) -> bool {
    !matches!(
        state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    )
}

impl Store {
    pub fn copy_to(&self, path: &Path) -> Result<()> {
        let source = open_read_only(&self.path)?;
        let mut target = Connection::open(path)?;
        {
            let backup = Backup::new(&source, &mut target)?;
            loop {
                match backup.step(WHOLE_DATABASE)? {
                    StepResult::Done => break,
                    _ => std::thread::sleep(COPY_BUSY_WAIT),
                }
            }
        }
        target.close().map_err(|(_, error)| error)?;
        Ok(())
    }
}

impl Reader {
    pub fn take_over_number(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT take_over_number FROM app_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn copy_holders(&self) -> Result<Vec<HeldCopy>> {
        collect(
            &self.conn,
            "SELECT device_id, name, copied_at_ms FROM copy_holders
             ORDER BY created_at_ms, device_id",
            [],
            |row| {
                Ok(HeldCopy {
                    device_id: parse(row, 0)?,
                    name: row.get(1)?,
                    copied_at_ms: row.get(2)?,
                })
            },
        )
    }

    pub fn kept_copies(&self) -> Result<Vec<KeptCopy>> {
        collect(
            &self.conn,
            "SELECT computer_id, copied_at_ms, take_over_number FROM kept_copies",
            [],
            |row| {
                Ok(KeptCopy {
                    computer_id: parse(row, 0)?,
                    copied_at_ms: row.get(1)?,
                    take_over_number: row.get(2)?,
                })
            },
        )
    }

    pub fn names_of_taken_over(&self) -> Result<Vec<String>> {
        collect(
            &self.conn,
            "SELECT computers.name FROM kept_copies
             JOIN computers ON computers.id = kept_copies.computer_id
             WHERE kept_copies.take_over_number > 0
             ORDER BY computers.created_at_ms, computers.id",
            [],
            |row| row.get(0),
        )
    }

    pub fn unfinished_work(&self) -> Result<Vec<UnfinishedWork>> {
        self.projects()?
            .into_iter()
            .map(|project| {
                let tasks: Vec<_> = self
                    .tasks(project.id)?
                    .into_iter()
                    .filter(|task| is_open(task.state))
                    .collect();
                let mut with_commits = Vec::new();
                let mut saved = BTreeMap::new();
                for task in &tasks {
                    if let Some(start) = self.waiting_saved_start(task.id)? {
                        saved.insert(task.id, start);
                        with_commits.push(task.id);
                    } else if self.had_a_builder(task.id)? {
                        with_commits.push(task.id);
                    }
                }
                Ok(UnfinishedWork {
                    project,
                    tasks,
                    with_commits,
                    saved,
                })
            })
            .collect()
    }

    fn had_a_builder(&self, task_id: TaskId) -> Result<bool> {
        let sessions = self.sessions(task_id)?;
        Ok(sessions
            .iter()
            .any(|session| session.role == SessionRole::Builder))
    }

    pub fn waiting_saved_start(&self, task_id: TaskId) -> Result<Option<SavedStart>> {
        if self.had_a_builder(task_id)? {
            return Ok(None);
        }
        Ok(saved_start(&self.events(task_id)?).cloned())
    }

    pub fn missed_since(&self, at_ms: i64) -> Result<Vec<Missed>> {
        let mut missed = Vec::new();
        for project in self.projects()? {
            for task in self.tasks(project.id)? {
                let key = project.task_key(task.number);
                let found = |at_ms, kind, text: &str| Missed {
                    at_ms,
                    kind,
                    task_key: Some(key.clone()),
                    text: short(text),
                };
                let events = self.events(task.id)?;
                for card in self.cards(task.id)? {
                    if card.created_at_ms > at_ms {
                        missed.push(found(card.created_at_ms, MissedKind::Card, &card.title));
                    }
                    for event in events.iter().filter(|event| event.at_ms > at_ms) {
                        if let TaskEventKind::DecisionAnswered {
                            card_id,
                            label,
                            note,
                            ..
                        } = &event.kind
                            && *card_id == card.id
                        {
                            let note = note.as_ref().map(|note| format!(" ({note})"));
                            let note = note.unwrap_or_default();
                            let text = format!("{} - answer: {label}{note}", card.title);
                            missed.push(found(event.at_ms, MissedKind::Card, &text));
                        }
                    }
                }
                let changed = events
                    .iter()
                    .filter(|event| {
                        event.at_ms > at_ms
                            && matches!(
                                event.kind,
                                TaskEventKind::Created { .. } | TaskEventKind::StateChanged { .. }
                            )
                    })
                    .map(|event| event.at_ms)
                    .max();
                if let Some(at_ms) = changed {
                    let text = format!("{} ({})", task.title, task.state);
                    missed.push(found(at_ms, MissedKind::Task, &text));
                }
            }
        }
        let limit = i64::from(u32::MAX);
        for message in queries::recent_exchanges(&self.conn, limit)? {
            let mut said = |at_ms, text: &str| {
                missed.push(Missed {
                    at_ms,
                    kind: MissedKind::Message,
                    task_key: None,
                    text: short(text),
                });
            };
            if message.sent_at_ms > at_ms {
                said(message.sent_at_ms, &message.text);
            }
            if let (Some(handled), Some(reply)) = (message.handled_at_ms, &message.reply)
                && handled > at_ms
            {
                said(handled, reply);
            }
        }
        missed.extend(self.held_messages()?);
        missed.sort_by_key(|missed| missed.at_ms);
        Ok(missed)
    }

    pub fn held_messages(&self) -> Result<Vec<Missed>> {
        let computers = self.computers()?;
        let waiting = self.waiting_messages()?.into_iter();
        Ok(waiting
            .map(|waiting| {
                let name = computers
                    .iter()
                    .find(|computer| computer.id == waiting.computer_id)
                    .map_or("another computer", |computer| computer.name.as_str());
                let text = if waiting.text.is_empty() {
                    waiting.files.join(", ")
                } else {
                    waiting.text
                };
                Missed {
                    at_ms: waiting.created_at_ms,
                    kind: MissedKind::Message,
                    task_key: None,
                    text: format!("Still waited for {name}: {}", short(&text)),
                }
            })
            .collect())
    }
}

fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MISSED_TEXT_MAX_CHARS {
        return line;
    }
    let cut: String = line.chars().take(MISSED_TEXT_MAX_CHARS).collect();
    format!("{cut}...")
}

fn end_sessions_in_tx(tx: &Transaction<'_>, now: i64) -> Result<()> {
    for session in queries::open_sessions(tx)? {
        tx.execute(
            "UPDATE agent_sessions SET state = ?1 WHERE id = ?2",
            params![SessionState::Closed.as_str(), session.id.to_string()],
        )?;
        queries::append_event(
            tx,
            session.task_id,
            now,
            TaskEventKind::SessionStateChanged {
                session_id: session.id,
                from: session.state,
                to: SessionState::Closed,
                reason: Some(SESSION_STAYED_THERE.to_owned()),
            },
        )?;
        crate::writer::expire_session_permission_cards_in_tx(
            tx,
            session.id,
            "This request ended when crewdeck went on with this work on another computer",
            now,
        )?;
        if session.role == SessionRole::Builder {
            queries::insert_inbox_message(
                tx,
                &InboxRecipient::Assistant,
                InboxMessageBody::SessionDied {
                    session_id: session.id,
                    reason: SESSION_STAYED_THERE.to_owned(),
                },
                now,
            )?;
        }
    }
    Ok(())
}

impl Writer {
    pub async fn welcome_copy_holder(&self, device_id: DeviceId, name: String) -> Result<()> {
        self.write_if_changed(move |tx, now| {
            Ok(tx.execute(
                "INSERT INTO copy_holders (device_id, name, created_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (device_id) DO UPDATE SET name = excluded.name
                 WHERE name <> excluded.name",
                params![device_id.to_string(), name, now],
            )? > 0)
        })
        .await
    }

    pub async fn forget_copy_holder(&self, device_id: DeviceId) -> Result<()> {
        self.write_if_changed(move |tx, _now| {
            Ok(tx.execute(
                "DELETE FROM copy_holders WHERE device_id = ?1",
                [device_id.to_string()],
            )? > 0)
        })
        .await
    }

    pub async fn record_copy_held(&self, device_id: DeviceId, copied_at_ms: i64) -> Result<()> {
        self.write_quietly(move |tx, _now| {
            tx.execute(
                "UPDATE copy_holders SET copied_at_ms = ?2 WHERE device_id = ?1",
                params![device_id.to_string(), copied_at_ms],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn keep_copy_of(&self, computer_id: ComputerId) -> Result<()> {
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO kept_copies (computer_id, created_at_ms) VALUES (?1, ?2)
                 ON CONFLICT DO NOTHING",
                params![computer_id.to_string(), now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn drop_copy_of(&self, computer_id: ComputerId) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "DELETE FROM kept_copies WHERE computer_id = ?1 AND take_over_number = 0",
                [computer_id.to_string()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_copy_kept(&self, computer_id: ComputerId, copied_at_ms: i64) -> Result<()> {
        self.write_quietly(move |tx, _now| {
            tx.execute(
                "UPDATE kept_copies SET copied_at_ms = ?2 WHERE computer_id = ?1",
                params![computer_id.to_string(), copied_at_ms],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_take_over(
        &self,
        computer_id: ComputerId,
        number: i64,
        name: String,
    ) -> Result<Computer> {
        self.write(move |tx, _now| {
            let computer = Computer {
                id: computer_id,
                name: free_name(tx, &name)?,
                address: format!("taken-over:{computer_id}"),
            };
            tx.execute(
                "UPDATE kept_copies SET take_over_number = ?2 WHERE computer_id = ?1",
                params![computer_id.to_string(), number],
            )?;
            tx.execute(
                "UPDATE computers
                 SET name = ?2, address = ?3, last_view = NULL, last_view_at_ms = NULL
                 WHERE id = ?1",
                params![computer_id.to_string(), computer.name, computer.address],
            )?;
            Ok(computer)
        })
        .await
    }

    pub async fn begin_as_taken_over(&self, number: i64, no_folder_yet: String) -> Result<()> {
        self.write(move |tx, now| {
            tx.execute(
                "UPDATE app_settings SET take_over_number = ?1 WHERE id = 1",
                [number],
            )?;
            tx.execute("DELETE FROM copy_holders", [])?;
            tx.execute("DELETE FROM assistant_session", [])?;
            tx.execute(
                "UPDATE projects SET repo_path = ?1 || '/' || id",
                [no_folder_yet],
            )?;
            end_sessions_in_tx(tx, now)?;
            let_tasks_go_on_in_tx(tx, now)?;
            Ok(())
        })
        .await
    }

    pub async fn set_project_folder(&self, project_id: ProjectId, folder: String) -> Result<()> {
        self.write(move |tx, _now| {
            let taken: Option<String> = tx
                .query_row(
                    "SELECT name FROM projects WHERE repo_path = ?1 AND id <> ?2",
                    params![folder, project_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(name) = taken {
                return Err(Error::Invalid(format!(
                    "the project {name} already uses this folder"
                )));
            }
            let changed = tx.execute(
                "UPDATE projects SET repo_path = ?1 WHERE id = ?2",
                params![folder, project_id.to_string()],
            )?;
            if changed == 0 {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            Ok(())
        })
        .await
    }
}

fn free_name(tx: &Transaction<'_>, name: &str) -> Result<String> {
    let mut wanted = format!("{name} (taken over)");
    let mut again = 2;
    while tx
        .query_row("SELECT 1 FROM computers WHERE name = ?1", [&wanted], |_| {
            Ok(())
        })
        .optional()?
        .is_some()
    {
        wanted = format!("{name} (taken over {again})");
        again += 1;
    }
    Ok(wanted)
}
