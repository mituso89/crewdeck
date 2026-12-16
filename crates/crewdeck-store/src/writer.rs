use std::collections::HashSet;
use std::sync::Arc;
use std::thread;

use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Card, CardId, CardShape, Clock, FiredTimer,
    InboxMessage, InboxMessageBody, InboxMessageId, InboxRecipient, Project, ProjectId, Task,
    TaskEventKind, TaskId, TaskState, Timer, TimerId,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use tokio::sync::{mpsc, oneshot, watch};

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
    clock: Arc<dyn Clock>,
    timers_version: watch::Sender<u64>,
    inbox_version: watch::Sender<u64>,
}

impl Writer {
    pub(crate) fn spawn(
        mut conn: Connection,
        clock: Arc<dyn Clock>,
        timers_version: watch::Sender<u64>,
        inbox_version: watch::Sender<u64>,
    ) -> Result<Self> {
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
        Ok(Self {
            queue,
            clock,
            timers_version,
            inbox_version,
        })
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
        self.write_with_hook(op, |_| {}).await
    }

    #[expect(
        clippy::map_err_ignore,
        reason = "a closed queue or reply channel carries no cause beyond Error::Closed"
    )]
    async fn write_with_hook<T, F, H>(&self, op: F, hook: H) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
        H: FnOnce(&T) + Send + 'static,
    {
        let (reply, response) = oneshot::channel();
        let clock = Arc::clone(&self.clock);
        let job: Job = Box::new(move |conn| {
            let result = in_transaction(conn, op, clock.as_ref());
            if let Ok(value) = &result {
                hook(value);
            }
            let _ = reply.send(result);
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
            let number: i64 = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM tasks WHERE project_id = ?1",
                [project_id.to_string()],
                |row| row.get(0),
            )?;
            let task = Task {
                id: TaskId::new(),
                project_id,
                title,
                brief,
                state: TaskState::Queued,
                number,
                created_at_ms: now,
                updated_at_ms: now,
            };
            tx.execute(
                "INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    task.id.to_string(),
                    task.project_id.to_string(),
                    task.title,
                    task.brief,
                    task.state.as_str(),
                    task.number,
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
                    check_required("option id", &option.id)?;
                    check_required("option label", &option.label)?;
                    if !seen.insert(option.id.as_str()) {
                        return Err(Error::Invalid(format!("duplicate option id {}", option.id)));
                    }
                }
                if options.iter().filter(|option| option.recommended).count() > 1 {
                    return Err(Error::Invalid(
                        "a decision card can recommend at most one option".to_owned(),
                    ));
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
                resolved_at_ms: None,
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
        note: Option<String>,
    ) -> Result<Card> {
        let option_id = option_id.into();
        let note = note.filter(|note| !note.trim().is_empty());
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
            let Some(label) = options
                .iter()
                .find(|option| option.id == option_id)
                .map(|option| option.label.clone())
            else {
                return Err(Error::Invalid(format!(
                    "card {card_id} has no option {option_id}"
                )));
            };
            tx.execute(
                "UPDATE cards SET answer = ?1, resolved_at_ms = ?2 WHERE id = ?3",
                params![option_id, now, card_id.to_string()],
            )?;
            *answer = Some(option_id.clone());
            card.resolved_at_ms = Some(now);
            queries::append_event(
                tx,
                card.task_id,
                now,
                TaskEventKind::DecisionAnswered {
                    card_id,
                    option_id,
                    label,
                    note,
                },
            )?;
            resume_when_clear(tx, card.task_id, now)?;
            Ok(card)
        })
        .await
    }

    pub async fn acknowledge_note(&self, card_id: CardId) -> Result<Card> {
        self.write(move |tx, now| {
            let card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
                kind: "card",
                id: card_id.to_string(),
            })?;
            if !matches!(card.shape, CardShape::Note) {
                return Err(Error::Invalid(format!(
                    "card {card_id} is a decision, not a note"
                )));
            }
            if card.resolved_at_ms.is_some() {
                return Err(Error::Invalid(format!(
                    "card {card_id} is already resolved"
                )));
            }
            tx.execute(
                "UPDATE cards SET resolved_at_ms = ?1 WHERE id = ?2",
                params![now, card_id.to_string()],
            )?;
            queries::append_event(
                tx,
                card.task_id,
                now,
                TaskEventKind::NoteAcknowledged { card_id },
            )?;
            resume_when_clear(tx, card.task_id, now)?;
            Ok(Card {
                resolved_at_ms: Some(now),
                ..card
            })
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

    pub async fn post_user_text(
        &self,
        recipient: InboxRecipient,
        text: impl Into<String>,
    ) -> Result<InboxMessage> {
        let text = required("user message", text.into())?;
        self.post_inbox_message(recipient, InboxMessageBody::UserText { text })
            .await
    }

    pub async fn post_crew_report(
        &self,
        recipient: InboxRecipient,
        reporting_session_id: AgentSessionId,
        report: impl Into<String>,
    ) -> Result<InboxMessage> {
        let report = required("crew report", report.into())?;
        self.post_inbox_message(
            recipient,
            InboxMessageBody::CrewReport {
                session_id: reporting_session_id,
                report,
            },
        )
        .await
    }

    async fn post_inbox_message(
        &self,
        recipient: InboxRecipient,
        body: InboxMessageBody,
    ) -> Result<InboxMessage> {
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                validate_recipient(tx, &recipient)?;
                if let InboxMessageBody::CrewReport { session_id, .. } = &body {
                    queries::require_agent_session(tx, *session_id)?;
                }
                queries::insert_inbox_message(tx, &recipient, body, now)
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn acknowledge_inbox_message(
        &self,
        message_id: InboxMessageId,
    ) -> Result<InboxMessage> {
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let mut message = queries::require_inbox_message(tx, message_id)?;
                if message.acknowledged_at_ms.is_none() {
                    tx.execute(
                        "UPDATE inbox_messages SET acknowledged_at_ms = ?1 WHERE id = ?2",
                        params![now, message_id.to_string()],
                    )?;
                    message.acknowledged_at_ms = Some(now);
                }
                Ok(message)
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn schedule_timer(
        &self,
        recipient: InboxRecipient,
        wake_at_ms: i64,
        payload: impl Into<String>,
    ) -> Result<Timer> {
        let payload = payload.into();
        let timers_version = self.timers_version.clone();
        self.write_with_hook(
            move |tx, now| {
                validate_recipient(tx, &recipient)?;
                let timer = Timer {
                    id: TimerId::new(),
                    seq: 0,
                    recipient,
                    wake_at_ms,
                    payload,
                    created_at_ms: now,
                    fired_at_ms: None,
                };
                let (kind, session_id) = queries::recipient_parts(&timer.recipient);
                tx.execute(
                    "INSERT INTO timers
                     (id, recipient_kind, recipient_session_id, wake_at_ms, payload, created_at_ms, fired_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                    params![
                        timer.id.to_string(),
                        kind,
                        session_id,
                        timer.wake_at_ms,
                        timer.payload,
                        timer.created_at_ms,
                    ],
                )?;
                Ok(Timer {
                    seq: tx.last_insert_rowid(),
                    ..timer
                })
            },
            move |_| {
                timers_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn fire_due_timers(&self) -> Result<Vec<FiredTimer>> {
        let timers_version = self.timers_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let mut fired = Vec::new();
                for mut timer in queries::due_timers(tx, now)? {
                    let body = InboxMessageBody::TimerFired {
                        timer_id: timer.id,
                        payload: timer.payload.clone(),
                    };
                    let message = queries::insert_inbox_message(tx, &timer.recipient, body, now)?;
                    let updated = tx.execute(
                        "UPDATE timers SET fired_at_ms = ?1 WHERE id = ?2 AND fired_at_ms IS NULL",
                        params![now, timer.id.to_string()],
                    )?;
                    if updated != 1 {
                        return Err(Error::Corrupt(format!(
                            "timer {} changed while it was firing",
                            timer.id
                        )));
                    }
                    timer.fired_at_ms = Some(now);
                    fired.push(FiredTimer { timer, message });
                }
                Ok(fired)
            },
            move |fired| {
                if !fired.is_empty() {
                    timers_version.send_modify(|version| *version += 1);
                    inbox_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }
}

fn validate_recipient(tx: &Transaction<'_>, recipient: &InboxRecipient) -> Result<()> {
    if let InboxRecipient::CrewSession { session_id } = recipient {
        queries::require_agent_session(tx, *session_id)?;
    }
    Ok(())
}

fn resume_when_clear(tx: &Transaction<'_>, task_id: TaskId, now: i64) -> Result<()> {
    let task = queries::require_task(tx, task_id)?;
    if task.state != TaskState::Waiting || !task.state.can_transition_to(TaskState::Running) {
        return Ok(());
    }
    let open: i64 = tx.query_row(
        "SELECT COUNT(*) FROM cards WHERE task_id = ?1 AND resolved_at_ms IS NULL",
        [task_id.to_string()],
        |row| row.get(0),
    )?;
    if open > 0 {
        return Ok(());
    }
    tx.execute(
        "UPDATE tasks SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
        params![TaskState::Running.as_str(), now, task_id.to_string()],
    )?;
    queries::append_event(
        tx,
        task_id,
        now,
        TaskEventKind::StateChanged {
            from: TaskState::Waiting,
            to: TaskState::Running,
            reason: None,
        },
    )?;
    Ok(())
}

fn in_transaction<T>(
    conn: &mut Connection,
    op: impl FnOnce(&Transaction<'_>, i64) -> Result<T>,
    clock: &dyn Clock,
) -> Result<T> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = op(&tx, clock.now_ms()).map_err(unique_violation_to_already_exists)?;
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

fn required(what: &str, value: String) -> Result<String> {
    check_required(what, &value)?;
    Ok(value)
}

fn check_required(what: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        Err(Error::Invalid(format!("{what} must not be empty")))
    } else {
        Ok(())
    }
}
