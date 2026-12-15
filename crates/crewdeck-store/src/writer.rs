use std::collections::HashSet;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Card, CardId, CardShape, Project, ProjectId, Task,
    TaskEventKind, TaskId, TaskState,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use tokio::sync::{mpsc, oneshot};

use crate::{Error, Result, queries};

const QUEUE_DEPTH: usize = 256;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

enum Message {
    Run(Job),
    Stop(oneshot::Sender<()>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentSession {
    pub task_id: TaskId,
    pub agent: AgentKind,
    pub model: String,
    pub mode: Option<String>,
    pub acp_session_id: String,
}

#[derive(Debug, Clone)]
pub struct Writer {
    queue: mpsc::Sender<Message>,
}

impl Writer {
    pub(crate) fn spawn(mut conn: Connection) -> Result<Self> {
        let (queue, mut inbox) = mpsc::channel::<Message>(QUEUE_DEPTH);
        thread::Builder::new()
            .name("crewdeck-store-writer".to_owned())
            .spawn(move || {
                while let Some(message) = inbox.blocking_recv() {
                    match message {
                        Message::Run(job) => job(&mut conn),
                        Message::Stop(done) => {
                            inbox.close();
                            drop(conn);
                            let _ = done.send(());
                            return;
                        }
                    }
                }
            })?;
        Ok(Self { queue })
    }

    pub(crate) async fn stop(&self) {
        let (done, stopped) = oneshot::channel();
        if self.queue.send(Message::Stop(done)).await.is_ok() {
            let _ = stopped.await;
        }
    }

    async fn write<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        let (reply, response) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let _ = reply.send(in_transaction(conn, op));
        });
        self.queue
            .send(Message::Run(job))
            .await
            .map_err(|_| Error::Closed)?;
        response.await.map_err(|_| Error::Closed)?
    }

    pub async fn create_project(
        &self,
        name: impl Into<String>,
        repo_path: impl Into<String>,
    ) -> Result<Project> {
        let name = required("project name", name.into())?;
        let repo_path = required("repo path", repo_path.into())?;
        self.write(move |tx, now| {
            let project = Project {
                id: ProjectId::new(),
                name,
                repo_path,
                created_at_ms: now,
            };
            tx.execute(
                "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
                params![
                    project.id.to_string(),
                    project.name,
                    project.repo_path,
                    project.created_at_ms
                ],
            )?;
            Ok(project)
        })
        .await
    }

    pub async fn create_task(
        &self,
        project_id: ProjectId,
        title: impl Into<String>,
        brief: impl Into<String>,
    ) -> Result<Task> {
        let title = required("task title", title.into())?;
        let brief = brief.into();
        self.write(move |tx, now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            let task = Task {
                id: TaskId::new(),
                project_id,
                title,
                brief,
                state: TaskState::Queued,
                created_at_ms: now,
                updated_at_ms: now,
            };
            tx.execute(
                "INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    task.id.to_string(),
                    task.project_id.to_string(),
                    task.title,
                    task.brief,
                    task.state.as_str(),
                    task.created_at_ms,
                    task.updated_at_ms
                ],
            )?;
            queries::append_event(
                tx,
                task.id,
                now,
                TaskEventKind::Created {
                    title: task.title.clone(),
                },
            )?;
            Ok(task)
        })
        .await
    }

    pub async fn transition_task(
        &self,
        task_id: TaskId,
        to: TaskState,
        reason: Option<String>,
    ) -> Result<Task> {
        self.write(move |tx, now| {
            let mut task = queries::require_task(tx, task_id)?;
            let from = task.state;
            if !from.can_transition_to(to) {
                return Err(Error::InvalidTransition { task_id, from, to });
            }
            tx.execute(
                "UPDATE tasks SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![to.as_str(), now, task_id.to_string()],
            )?;
            queries::append_event(
                tx,
                task_id,
                now,
                TaskEventKind::StateChanged { from, to, reason },
            )?;
            task.state = to;
            task.updated_at_ms = now;
            Ok(task)
        })
        .await
    }

    pub async fn emit_card(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
    ) -> Result<Card> {
        let title = required("card title", title.into())?;
        let body_html = body_html.into();
        let (kind, options) = match &shape {
            CardShape::Note => ("note", None),
            CardShape::Decision { options, answer } => {
                if answer.is_some() {
                    return Err(Error::Invalid(
                        "a new decision card cannot carry an answer".to_owned(),
                    ));
                }
                if options.is_empty() {
                    return Err(Error::Invalid(
                        "a decision card needs at least one option".to_owned(),
                    ));
                }
                let mut seen = HashSet::new();
                for option in options {
                    required("option id", option.id.clone())?;
                    required("option label", option.label.clone())?;
                    if !seen.insert(option.id.as_str()) {
                        return Err(Error::Invalid(format!("duplicate option id {}", option.id)));
                    }
                }
                let json =
                    serde_json::to_string(options).map_err(|e| Error::Invalid(e.to_string()))?;
                ("decision", Some(json))
            }
        };
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            let card = Card {
                id: CardId::new(),
                task_id,
                title,
                body_html,
                shape,
                created_at_ms: now,
            };
            tx.execute(
                "INSERT INTO cards (id, task_id, title, body_html, kind, options, answer, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
                params![
                    card.id.to_string(),
                    card.task_id.to_string(),
                    card.title,
                    card.body_html,
                    kind,
                    options,
                    card.created_at_ms
                ],
            )?;
            queries::append_event(tx, task_id, now, TaskEventKind::CardEmitted { card_id: card.id })?;
            Ok(card)
        })
        .await
    }

    pub async fn answer_decision(
        &self,
        card_id: CardId,
        option_id: impl Into<String>,
    ) -> Result<Card> {
        let option_id = option_id.into();
        self.write(move |tx, now| {
            let mut card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
                kind: "card",
                id: card_id.to_string(),
            })?;
            let CardShape::Decision { options, answer } = &mut card.shape else {
                return Err(Error::Invalid(format!(
                    "card {card_id} is a note, not a decision"
                )));
            };
            if answer.is_some() {
                return Err(Error::Invalid(format!(
                    "card {card_id} is already answered"
                )));
            }
            if !options.iter().any(|option| option.id == option_id) {
                return Err(Error::Invalid(format!(
                    "card {card_id} has no option {option_id}"
                )));
            }
            tx.execute(
                "UPDATE cards SET answer = ?1 WHERE id = ?2",
                params![option_id, card_id.to_string()],
            )?;
            *answer = Some(option_id.clone());
            queries::append_event(
                tx,
                card.task_id,
                now,
                TaskEventKind::DecisionAnswered { card_id, option_id },
            )?;
            Ok(card)
        })
        .await
    }

    pub async fn record_session(&self, new: NewAgentSession) -> Result<AgentSession> {
        let model = required("model", new.model)?;
        let acp_session_id = required("ACP session id", new.acp_session_id)?;
        let mode = new.mode.filter(|mode| !mode.trim().is_empty());
        self.write(move |tx, now| {
            queries::require_task(tx, new.task_id)?;
            let session = AgentSession {
                id: AgentSessionId::new(),
                task_id: new.task_id,
                agent: new.agent,
                model,
                mode,
                acp_session_id,
                created_at_ms: now,
            };
            tx.execute(
                "INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    session.id.to_string(),
                    session.task_id.to_string(),
                    session.agent.as_str(),
                    session.model,
                    session.mode,
                    session.acp_session_id,
                    session.created_at_ms
                ],
            )?;
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::SessionRecorded { session_id: session.id },
            )?;
            Ok(session)
        })
        .await
    }

    pub async fn update_session_settings(
        &self,
        session_id: AgentSessionId,
        model: impl Into<String>,
        mode: Option<String>,
    ) -> Result<AgentSession> {
        let model = required("model", model.into())?;
        let mode = mode.filter(|mode| !mode.trim().is_empty());
        self.write(move |tx, now| {
            let mut session = queries::session(tx, session_id)?.ok_or_else(|| Error::NotFound {
                kind: "session",
                id: session_id.to_string(),
            })?;
            if session.model == model && session.mode == mode {
                return Ok(session);
            }
            tx.execute(
                "UPDATE agent_sessions SET model = ?1, mode = ?2 WHERE id = ?3",
                params![model, mode, session_id.to_string()],
            )?;
            session.model = model.clone();
            session.mode = mode.clone();
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::SessionSettingsChanged {
                    session_id,
                    model,
                    mode,
                },
            )?;
            Ok(session)
        })
        .await
    }
}

fn in_transaction<T>(
    conn: &mut Connection,
    op: impl FnOnce(&Transaction<'_>, i64) -> Result<T>,
) -> Result<T> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = op(&tx, now_ms()).map_err(unique_violation_to_already_exists)?;
    tx.commit()?;
    Ok(value)
}

fn unique_violation_to_already_exists(err: Error) -> Error {
    match err {
        Error::Sqlite(rusqlite::Error::SqliteFailure(failure, message))
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            Error::AlreadyExists(message.unwrap_or_else(|| failure.to_string()))
        }
        other => other,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

fn required(what: &str, value: String) -> Result<String> {
    if value.trim().is_empty() {
        Err(Error::Invalid(format!("{what} must not be empty")))
    } else {
        Ok(value)
    }
}
