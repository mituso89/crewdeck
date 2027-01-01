mod batches;
mod checks;
mod moving;
mod requests;
mod second_targets;
mod tickets;

pub use batches::{ClosingNote, LANDED_TOGETHER_REASON};

use std::collections::HashSet;
use std::sync::Arc;
use std::thread;

use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Attachment, AttachmentId, Card, CardId, CardPurpose,
    CardShape, CareLevel, Clock, CommitIntoTarget, DecisionOption, FiredTimer, InboxMessage,
    InboxMessageBody, InboxMessageId, InboxRecipient, KeyBinding, LocalMergeAction, Project,
    ProjectId, PullRequestEnd, PullRequestNeed, Review, ReviewFinding, ReviewRequest,
    ReviewVerdict, SavedStart, Schedule, ScheduleId, ScheduleRule, SessionRole, SessionState, Task,
    TaskEvent, TaskEventKind, TaskId, TaskPullRequestState, TaskState, Timer, TimerId,
    check_rememberable, second_target_events,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use tokio::sync::{mpsc, oneshot, watch};

pub use moving::NewMovedTask;
pub use requests::RequestStart;
pub use second_targets::OpenedPullRequest;
pub use tickets::{NewTicketWrite, TicketCard, TicketStart};

use crate::notice_marks::needing_cards;
use crate::queries::CardOrigin;
use crate::{
    AssistantAction, Error, MessageContent, Result, StartText, WaitingCard, attachments, hooks,
    queries,
};

const QUEUE_DEPTH: usize = 256;
const PERMISSION_ALLOW: &str = "allow";
const ALLOW_AND_REMEMBER_LABEL: &str = "Allow and remember for this project";
const SESSION_PERMISSION_ENDED: &str = "This request ended when the crewmate stopped; the crewmate will ask again if it still needs this";

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

enum Message {
    Run(Job),
    Stop(oneshot::Sender<()>),
}

enum MergeCardRecord {
    PullRequest {
        details: PullRequestCardDetails,
        on_second_target: bool,
    },
    Local {
        branch: String,
        base: String,
        base_head: String,
        head: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CardContent {
    title: String,
    body_html: String,
    shape: CardShape,
}

struct Opening {
    content: MessageContent,
    start_texts: Vec<StartText>,
}

pub struct LocalMergeDetails {
    pub branch: String,
    pub base: String,
    pub head: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestCardDetails {
    pub url: String,
    pub head: String,
    pub base: String,
    pub base_head: Option<String>,
    pub checks: Vec<String>,
    pub task_head: String,
    pub ended: Option<PullRequestEnd>,
    pub need: Option<PullRequestNeed>,
}

pub struct LocalMergeCardDetails {
    pub branch: String,
    pub base: String,
    pub base_head: String,
    pub head: String,
}

impl LocalMergeCardDetails {
    #[must_use]
    pub fn new(branch: String, change: CommitIntoTarget) -> Self {
        Self {
            branch,
            base: change.base,
            base_head: change.base_head,
            head: change.head,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentSession {
    pub id: AgentSessionId,
    pub task_id: TaskId,
    pub agent: AgentKind,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub acp_session_id: String,
    pub worktree_path: Option<String>,
    pub role: SessionRole,
    pub worker_location: crewdeck_types::WorkerLocation,
}

#[derive(Debug, Clone)]
pub struct Writer {
    queue: mpsc::Sender<Message>,
    on_second_target: bool,
    clock: Arc<dyn Clock>,
    timers_version: watch::Sender<u64>,
    inbox_version: watch::Sender<u64>,
    cards_version: watch::Sender<u64>,
    changes_version: watch::Sender<u64>,
}

impl Writer {
    pub(crate) fn spawn(
        mut conn: Connection,
        clock: Arc<dyn Clock>,
        timers_version: watch::Sender<u64>,
        inbox_version: watch::Sender<u64>,
        cards_version: watch::Sender<u64>,
        changes_version: watch::Sender<u64>,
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
            on_second_target: false,
            clock,
            timers_version,
            inbox_version,
            cards_version,
            changes_version,
        })
    }

    #[must_use]
    pub fn on_second_target(mut self) -> Self {
        self.on_second_target = true;
        self
    }

    fn on_its_target(&self, step: TaskEventKind) -> TaskEventKind {
        if self.on_second_target {
            TaskEventKind::OnSecondTarget {
                step: Box::new(step),
            }
        } else {
            step
        }
    }

    pub(crate) async fn stop(&self) {
        let (done, stopped) = oneshot::channel();
        if self.queue.send(Message::Stop(done)).await.is_ok() {
            let _ = stopped.await;
        }
    }

    pub(crate) async fn write<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        self.write_with_hook(op, |_| {}).await
    }

    pub(crate) async fn write_quietly<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        self.run(op, |_| {}).await
    }

    pub fn tell_changed(&self) {
        self.changes_version.send_modify(|version| *version += 1);
    }

    pub(crate) async fn write_if_changed<F>(&self, op: F) -> Result<()>
    where
        F: FnOnce(&Transaction<'_>, i64) -> Result<bool> + Send + 'static,
    {
        let changes_version = self.changes_version.clone();
        self.run(op, move |changed| {
            if *changed {
                changes_version.send_modify(|version| *version += 1);
            }
        })
        .await?;
        Ok(())
    }

    async fn write_with_hook<T, F, H>(&self, op: F, hook: H) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
        H: FnOnce(&T) + Send + 'static,
    {
        let changes_version = self.changes_version.clone();
        self.run(op, move |value| {
            hook(value);
            changes_version.send_modify(|version| *version += 1);
        })
        .await
    }

    #[expect(
        clippy::map_err_ignore,
        reason = "a closed queue or reply channel carries no cause beyond Error::Closed"
    )]
    async fn run<T, F, H>(&self, op: F, done: H) -> Result<T>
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
                done(value);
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
            let existing = tx
                .query_row(
                    "SELECT id, created_at_ms, removed_at_ms, care, worker_location, reviewer_model, crew_agent, finish_mode, claude_builder_model, share_cards FROM projects WHERE repo_path = ?1",
                    [&repo_path],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, String>(7)?,
                            row.get::<_, Option<String>>(8)?,
                            row.get::<_, bool>(9)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((id, created_at_ms, removed_at_ms, care, worker_location, reviewer_model, crew_agent, finish_mode, claude_builder_model, share_cards)) = existing {
                if removed_at_ms.is_none() {
                    return Err(Error::ProjectAlreadyAdded(repo_path));
                }
                tx.execute(
                    "UPDATE projects SET name = ?1, removed_at_ms = NULL WHERE id = ?2",
                    params![name, id],
                )?;
                return Ok(Project {
                    id: id
                        .parse::<ProjectId>()
                        .map_err(|e| Error::Corrupt(e.to_string()))?,
                    name,
                    repo_path,
                    care: care
                        .parse::<CareLevel>()
                        .map_err(|e| Error::Corrupt(e.to_string()))?,
                    worker_location: worker_location
                        .parse::<crewdeck_types::WorkerLocation>()
                        .map_err(|e| Error::Corrupt(e.to_string()))?,
                    reviewer_model,
                    claude_builder_model,
                    crew_agent: crew_agent
                        .parse::<AgentKind>()
                        .map_err(|e| Error::Corrupt(e.to_string()))?,
                    finish_mode: finish_mode
                        .parse::<crewdeck_types::FinishMode>()
                        .map_err(|e| Error::Corrupt(e.to_string()))?,
                    share_cards,
                    created_at_ms,
                });
            }
            let project = Project {
                id: ProjectId::new(),
                name,
                repo_path,
                care: CareLevel::Default,
                worker_location: crewdeck_types::WorkerLocation::Local,
                reviewer_model: None,
                claude_builder_model: None,
                crew_agent: queries::settings(tx)?
                    .assistant_agent
                    .unwrap_or(AgentKind::Devin),
                finish_mode: crewdeck_types::FinishMode::Land,
                share_cards: false,
                created_at_ms: now,
            };
            tx.execute(
                "INSERT INTO projects (id, name, repo_path, care, worker_location, reviewer_model, crew_agent, finish_mode, created_at_ms) VALUES (?1, ?2, ?3, 'default', 'local', NULL, ?4, 'land', ?5)",
                params![
                    project.id.to_string(),
                    project.name,
                    project.repo_path,
                    project.crew_agent.as_str(),
                    project.created_at_ms
                ],
            )?;
            Ok(project)
        })
        .await
    }

    pub async fn remove_project(&self, project_id: ProjectId) -> Result<()> {
        self.write(move |tx, now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            let open: i64 = tx.query_row(
                "SELECT COUNT(*) FROM tasks WHERE project_id = ?1 AND state IN ('queued', 'running', 'waiting')",
                [project_id.to_string()],
                |row| row.get(0),
            )?;
            if open > 0 {
                return Err(Error::ProjectHasOpenTasks(project_id));
            }
            tx.execute(
                "UPDATE projects SET removed_at_ms = ?1, share_cards = 0 WHERE id = ?2",
                params![now, project_id.to_string()],
            )?;
            tx.execute(
                "DELETE FROM remembered_commands WHERE project_id = ?1",
                [project_id.to_string()],
            )?;
            checks::forget_project(tx, project_id)?;
            second_targets::forget_project(tx, project_id)?;
            tickets::forget_project(tx, project_id)?;
            hooks::delete_of_project(tx, project_id)?;
            Ok(())
        })
        .await
    }

    pub async fn set_project_care(
        &self,
        project_id: ProjectId,
        care: CareLevel,
    ) -> Result<Project> {
        self.write(move |tx, _now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            tx.execute(
                "UPDATE projects SET care = ?1 WHERE id = ?2",
                params![care.as_str(), project_id.to_string()],
            )?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn set_project_crew_agent(
        &self,
        project_id: ProjectId,
        agent: AgentKind,
    ) -> Result<Project> {
        self.write(move |tx, _now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            tx.execute(
                "UPDATE projects SET crew_agent = ?1,
                     worker_location = CASE ?1 WHEN 'devin' THEN worker_location ELSE 'local' END
                 WHERE id = ?2",
                params![agent.as_str(), project_id.to_string()],
            )?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn set_project_worker_location(
        &self,
        project_id: ProjectId,
        worker_location: crewdeck_types::WorkerLocation,
    ) -> Result<Project> {
        self.write(move |tx, _now| {
            let project = queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })?;
            if worker_location == crewdeck_types::WorkerLocation::Cloud
                && project.crew_agent != AgentKind::Devin
            {
                return Err(Error::Invalid(format!(
                    "cloud workers need Devin, but this project's crew agent is {}",
                    project.crew_agent
                )));
            }
            tx.execute(
                "UPDATE projects SET worker_location = ?1 WHERE id = ?2",
                params![worker_location.as_str(), project_id.to_string()],
            )?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn set_project_finish_mode(
        &self,
        project_id: ProjectId,
        finish_mode: crewdeck_types::FinishMode,
    ) -> Result<Project> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE projects SET finish_mode = ?1 WHERE id = ?2",
                params![finish_mode.as_str(), project_id.to_string()],
            )?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn set_project_reviewer_model(
        &self,
        project_id: ProjectId,
        model: Option<String>,
    ) -> Result<Project> {
        self.set_project_model(
            "UPDATE projects SET reviewer_model = ?1 WHERE id = ?2",
            project_id,
            model,
        )
        .await
    }

    pub async fn set_project_builder_model(
        &self,
        project_id: ProjectId,
        model: Option<String>,
    ) -> Result<Project> {
        self.set_project_model(
            "UPDATE projects SET claude_builder_model = ?1 WHERE id = ?2",
            project_id,
            model,
        )
        .await
    }

    async fn set_project_model(
        &self,
        update: &'static str,
        project_id: ProjectId,
        model: Option<String>,
    ) -> Result<Project> {
        let model = model.and_then(|model| {
            let model = model.trim().to_owned();
            (!model.is_empty()).then_some(model)
        });
        self.write(move |tx, _now| {
            if queries::project(tx, project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: project_id.to_string(),
                });
            }
            tx.execute(update, params![model, project_id.to_string()])?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn set_assistant_agent(&self, agent: AgentKind) -> Result<()> {
        require_limited_agent("assistant", agent)?;
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE app_settings SET assistant_agent = ?1 WHERE id = 1",
                [agent.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn settle_assistant_agent(&self, agent: AgentKind) -> Result<AgentKind> {
        require_limited_agent("assistant", agent)?;
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE app_settings SET assistant_agent = ?1 WHERE id = 1 AND assistant_agent IS NULL",
                [agent.as_str()],
            )?;
            Ok(queries::settings(tx)?.assistant_agent.unwrap_or(agent))
        })
        .await
    }

    pub async fn set_reviewer_agent(&self, agent: Option<AgentKind>) -> Result<()> {
        if let Some(agent) = agent {
            require_limited_agent("reviewer", agent)?;
        }
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE app_settings SET reviewer_agent = ?1 WHERE id = 1",
                [agent.map(AgentKind::as_str)],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_notify_cards(&self, on: bool) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE app_settings SET notify_cards = ?1 WHERE id = 1",
                [on],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn set_stay_awake(&self, on: bool) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute("UPDATE app_settings SET stay_awake = ?1 WHERE id = 1", [on])?;
            Ok(())
        })
        .await
    }

    pub async fn set_let_computers_in(&self, on: bool) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE app_settings SET let_computers_in = ?1 WHERE id = 1",
                [on],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn take_unnoticed_cards(&self) -> Result<Vec<WaitingCard>> {
        self.write(move |tx, now| {
            let waiting = queries::unnoticed_cards(tx)?;
            tx.execute(
                "UPDATE cards SET noticed_at_ms = ?1
                 WHERE kind = 'decision' AND resolved_at_ms IS NULL AND noticed_at_ms IS NULL",
                [now],
            )?;
            Ok(waiting)
        })
        .await
    }

    pub async fn set_key_bindings(
        &self,
        bindings: Vec<KeyBinding>,
        reset: Vec<String>,
    ) -> Result<()> {
        let bindings = bindings
            .into_iter()
            .map(|binding| {
                Ok(KeyBinding {
                    command: key_command(binding.command)?,
                    keys: binding.keys.map(key_chord).transpose()?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let reset = reset
            .into_iter()
            .map(key_command)
            .collect::<Result<Vec<_>>>()?;
        let mut seen = HashSet::new();
        for binding in &bindings {
            if !seen.insert(binding.command.as_str()) {
                return Err(Error::Invalid(format!(
                    "{} is listed more than once",
                    binding.command
                )));
            }
        }
        self.write(move |tx, _now| {
            for command in &reset {
                tx.execute("DELETE FROM key_bindings WHERE command = ?1", [command])?;
            }
            for binding in &bindings {
                tx.execute(
                    "INSERT INTO key_bindings (command, keys) VALUES (?1, NULL)
                     ON CONFLICT (command) DO UPDATE SET keys = NULL",
                    [&binding.command],
                )?;
            }
            for binding in &bindings {
                let Some(keys) = &binding.keys else {
                    continue;
                };
                let holder: Option<String> = tx
                    .query_row(
                        "SELECT command FROM key_bindings WHERE keys = ?1",
                        [keys],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(holder) = holder {
                    return Err(Error::Invalid(format!(
                        "{keys} is already bound to {holder}"
                    )));
                }
                tx.execute(
                    "UPDATE key_bindings SET keys = ?1 WHERE command = ?2",
                    params![keys, binding.command],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub async fn mark_key_learned(&self, command: String) -> Result<()> {
        let command = key_command(command)?;
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO key_hints (command, learned_at_ms) VALUES (?1, ?2)
                 ON CONFLICT (command) DO UPDATE
                 SET learned_at_ms = COALESCE(learned_at_ms, excluded.learned_at_ms)",
                params![command, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn mark_key_shown(&self, command: String) -> Result<()> {
        let command = key_command(command)?;
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO key_hints (command, shown_at_ms) VALUES (?1, ?2)
                 ON CONFLICT (command) DO UPDATE
                 SET shown_at_ms = COALESCE(shown_at_ms, excluded.shown_at_ms)",
                params![command, now],
            )?;
            Ok(())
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
        self.write(move |tx, now| insert_task_in_tx(tx, project_id, title, brief, None, now))
            .await
    }

    pub async fn create_task_from_message(
        &self,
        project_id: ProjectId,
        title: impl Into<String>,
        brief: impl Into<String>,
        origin: InboxMessageId,
        chosen: Option<Vec<AttachmentId>>,
    ) -> Result<(Task, bool)> {
        let title = required("task title", title.into())?;
        let brief = brief.into();
        self.write(move |tx, now| {
            queries::require_inbox_message(tx, origin)?;
            let attached = match chosen {
                Some(chosen) => attachments::resolve(tx, &chosen)?,
                None => attachments::of_message(tx, origin)?,
            };
            if let Some(existing) = queries::task_from_message_title(tx, origin, &title)? {
                attachments::add_to_task(tx, existing.id, &attached)?;
                return Ok((existing, false));
            }
            let task = insert_task_in_tx(tx, project_id, title, brief, Some(origin), now)?;
            attachments::add_to_task(tx, task.id, &attached)?;
            Ok((task, true))
        })
        .await
    }

    pub async fn start_task_again(&self, saved: SavedStart) -> Result<(Task, bool)> {
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let from = queries::require_task(tx, saved.from_task_id)?;
                if let Some(open) =
                    queries::tasks_started_from(tx, from.id)?
                        .into_iter()
                        .find(|task| {
                            matches!(
                                task.state,
                                TaskState::Queued | TaskState::Running | TaskState::Waiting
                            )
                        })
                {
                    return Ok((open, false));
                }
                let task =
                    insert_task_in_tx(tx, from.project_id, from.title, from.brief, None, now)?;
                attachments::link_to_task(tx, task.id, &attachments::of_task(tx, from.id)?)?;
                queries::append_event(tx, task.id, now, TaskEventKind::StartedAgain { saved })?;
                queries::insert_inbox_message(
                    tx,
                    &InboxRecipient::Assistant,
                    InboxMessageBody::TaskStartedAgain { task_id: task.id },
                    now,
                )?;
                Ok((task, true))
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn transition_task(
        &self,
        task_id: TaskId,
        to: TaskState,
        reason: Option<String>,
    ) -> Result<Task> {
        self.write(move |tx, now| {
            let task = queries::require_task(tx, task_id)?;
            if holds_waiting(tx, &task, to)? {
                return Err(Error::Invalid(format!(
                    "task {task_id} is waiting on an open decision card; it stays waiting until the card is answered"
                )));
            }
            transition_task_in_tx(tx, task_id, to, reason, now)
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
        self.insert_task_card(
            task_id,
            CardContent {
                title: title.into(),
                body_html: body_html.into(),
                shape,
            },
            CardOrigin::App,
            None,
            true,
            None,
        )
        .await
    }

    pub async fn emit_card_without_resume(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
    ) -> Result<Card> {
        self.insert_task_card(
            task_id,
            CardContent {
                title: title.into(),
                body_html: body_html.into(),
                shape,
            },
            CardOrigin::App,
            None,
            false,
            None,
        )
        .await
    }

    pub async fn post_assistant_card(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
    ) -> Result<Card> {
        self.post_assistant_card_with_action(task_id, title, body_html, shape, None)
            .await
    }

    pub async fn post_assistant_card_with_action(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
        assistant_action: Option<AssistantAction>,
    ) -> Result<Card> {
        self.insert_task_card(
            task_id,
            CardContent {
                title: title.into(),
                body_html: body_html.into(),
                shape,
            },
            CardOrigin::Assistant,
            None,
            true,
            assistant_action,
        )
        .await
    }

    pub async fn emit_pull_request_merge_card(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
        merge: PullRequestCardDetails,
        assistant_action: Option<AssistantAction>,
    ) -> Result<Card> {
        let record = pull_request_card_record(merge, self.on_second_target)?;
        self.insert_task_card(
            task_id,
            CardContent {
                title: title.into(),
                body_html: body_html.into(),
                shape,
            },
            CardOrigin::Assistant,
            Some(record),
            false,
            assistant_action,
        )
        .await
    }

    pub async fn replace_open_pull_request_merge_card(
        &self,
        card_id: CardId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
        merge: PullRequestCardDetails,
        reason: impl Into<String>,
    ) -> Result<Option<Card>> {
        let title = required("card title", title.into())?;
        let record = pull_request_card_record(merge, self.on_second_target)?;
        self.replace_open_merge_card(
            card_id,
            Some(title),
            body_html.into(),
            shape,
            record,
            reason.into(),
        )
        .await
    }

    pub async fn emit_local_merge_card(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
        merge: LocalMergeCardDetails,
    ) -> Result<Card> {
        self.emit_local_merge_card_with_action(task_id, title, body_html, shape, merge, None)
            .await
    }

    pub async fn emit_local_merge_card_with_action(
        &self,
        task_id: TaskId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
        merge: LocalMergeCardDetails,
        assistant_action: Option<AssistantAction>,
    ) -> Result<Card> {
        let record = local_merge_card_record(merge)?;
        self.insert_task_card(
            task_id,
            CardContent {
                title: title.into(),
                body_html: body_html.into(),
                shape,
            },
            CardOrigin::Assistant,
            Some(record),
            false,
            assistant_action,
        )
        .await
    }

    pub async fn replace_open_local_merge_card(
        &self,
        card_id: CardId,
        body_html: impl Into<String>,
        shape: CardShape,
        merge: LocalMergeCardDetails,
        reason: impl Into<String>,
    ) -> Result<Option<Card>> {
        let record = local_merge_card_record(merge)?;
        self.replace_open_merge_card(
            card_id,
            None,
            body_html.into(),
            shape,
            record,
            reason.into(),
        )
        .await
    }

    async fn replace_open_merge_card(
        &self,
        card_id: CardId,
        title: Option<String>,
        body_html: String,
        shape: CardShape,
        record: MergeCardRecord,
        reason: String,
    ) -> Result<Option<Card>> {
        let reason = required("expiry reason", reason)?;
        let (kind, options) = validate_card_shape(&shape)?;
        let purpose = card_purpose(&shape, CardOrigin::Assistant, Some(&record));
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let (old, expired) = expire_decision_in_tx(tx, card_id, &reason, now)?;
                if !expired {
                    return Ok(None);
                }
                insert_task_card_in_tx(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id: old.task_id,
                        title: title.unwrap_or(old.title),
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Assistant,
                        purpose,
                        remember_command: None,
                        resume_on_resolve: false,
                    },
                    Some(record),
                    now,
                )
                .map(Some)
            },
            move |replaced| {
                if replaced.is_some() {
                    cards_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }

    async fn insert_task_card(
        &self,
        task_id: TaskId,
        content: CardContent,
        posted_by: CardOrigin,
        merge_record: Option<MergeCardRecord>,
        resume_on_resolve: bool,
        assistant_action: Option<AssistantAction>,
    ) -> Result<Card> {
        let CardContent {
            title,
            body_html,
            shape,
        } = content;
        let title = required("card title", title)?;
        let (kind, options) = validate_card_shape(&shape)?;
        let purpose = card_purpose(&shape, posted_by, merge_record.as_ref());
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                queries::require_task(tx, task_id)?;
                let card = insert_task_card_in_tx(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id,
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by,
                        purpose,
                        remember_command: None,
                        resume_on_resolve,
                    },
                    merge_record,
                    now,
                )?;
                insert_assistant_action_in_tx(tx, assistant_action.as_ref(), task_id, now)?;
                Ok(card)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn record_pull_request_opened(
        &self,
        task_id: TaskId,
        url: impl Into<String>,
        head: impl Into<String>,
        number: u64,
        branch: impl Into<String>,
    ) -> Result<TaskEvent> {
        let url = required("pull request URL", url.into())?;
        let head = required("pull request head", head.into())?;
        let branch = required("pull request branch", branch.into())?;
        if number == 0 {
            return Err(Error::Invalid(
                "pull request number must be positive".to_owned(),
            ));
        }
        self.record_event(
            task_id,
            self.on_its_target(TaskEventKind::PullRequestOpened {
                url,
                head,
                number,
                branch,
            }),
        )
        .await
    }

    pub async fn record_pull_request_merged(
        &self,
        task_id: TaskId,
        url: impl Into<String>,
        head: impl Into<String>,
    ) -> Result<TaskEvent> {
        let url = required("pull request URL", url.into())?;
        let head = required("pull request head", head.into())?;
        let kind = self.on_its_target(TaskEventKind::PullRequestMerged {
            url: url.clone(),
            head,
        });
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            second_targets::end_pull_request(tx, task_id, &url, TaskPullRequestState::Merged, now)?;
            queries::append_event(tx, task_id, now, kind)
        })
        .await
    }

    pub async fn record_pull_request_merge_accepted(
        &self,
        task_id: TaskId,
        card_id: CardId,
        url: impl Into<String>,
        head: impl Into<String>,
    ) -> Result<TaskEvent> {
        let url = required("pull request URL", url.into())?;
        let head = required("pull request head", head.into())?;
        self.record_event(
            task_id,
            self.on_its_target(TaskEventKind::PullRequestMergeAccepted { card_id, url, head }),
        )
        .await
    }

    pub async fn record_pull_request_merge_sent(
        &self,
        task_id: TaskId,
        card_id: CardId,
        url: impl Into<String>,
        head: impl Into<String>,
    ) -> Result<TaskEvent> {
        let url = required("pull request URL", url.into())?;
        let head = required("pull request head", head.into())?;
        let on_second_target = self.on_second_target;
        let kind = self.on_its_target(TaskEventKind::PullRequestMergeSent {
            card_id,
            url: url.clone(),
            head: head.clone(),
        });
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            let mut events = queries::events(tx, task_id)?;
            if on_second_target {
                events = second_target_events(&events);
            }
            let pressed_before = events.iter().any(|event| {
                matches!(&event.kind, TaskEventKind::PullRequestMergeSent { card_id: sent, .. } if *sent == card_id)
            });
            if pressed_before {
                return Err(Error::Invalid(format!(
                    "the merge of card {card_id} was already sent"
                )));
            }
            if crewdeck_types::unsettled_pull_request_merge(&events, &url, &head).is_some() {
                return Err(Error::Invalid(format!(
                    "a merge of {url} at {head} was already sent and its outcome is not known"
                )));
            }
            queries::append_event(tx, task_id, now, kind)
        })
        .await
    }

    pub async fn record_pull_request_merge_refused(
        &self,
        task_id: TaskId,
        card_id: CardId,
        url: impl Into<String>,
        expected_head: impl Into<String>,
        actual_head: Option<String>,
        reason: impl Into<String>,
    ) -> Result<TaskEvent> {
        let url = required("pull request URL", url.into())?;
        let expected_head = required("expected pull request head", expected_head.into())?;
        if let Some(actual) = &actual_head {
            check_required("actual pull request head", actual)?;
        }
        let reason = required("merge refusal reason", reason.into())?;
        self.record_event(
            task_id,
            self.on_its_target(TaskEventKind::PullRequestMergeRefused {
                card_id,
                url,
                expected_head,
                actual_head,
                reason,
            }),
        )
        .await
    }

    pub async fn record_local_merged(
        &self,
        task_id: TaskId,
        card_id: CardId,
        merge: LocalMergeDetails,
    ) -> Result<TaskEvent> {
        let branch = required("local merge branch", merge.branch)?;
        let base = required("local merge base", merge.base)?;
        let head = required("local merge head", merge.head)?;
        self.record_event(
            task_id,
            TaskEventKind::LocalMerged {
                card_id,
                branch,
                base,
                head,
            },
        )
        .await
    }

    pub async fn record_local_merge_refused(
        &self,
        task_id: TaskId,
        card_id: CardId,
        merge: LocalMergeDetails,
        actual_head: Option<String>,
        reason: impl Into<String>,
        action: LocalMergeAction,
    ) -> Result<TaskEvent> {
        let branch = required("local merge branch", merge.branch)?;
        let base = required("local merge base", merge.base)?;
        let expected_head = required("expected local merge head", merge.head)?;
        if let Some(actual) = &actual_head {
            check_required("actual local merge head", actual)?;
        }
        let reason = required("local merge refusal reason", reason.into())?;
        self.record_event(
            task_id,
            TaskEventKind::LocalMergeRefused {
                card_id,
                branch,
                base,
                expected_head,
                actual_head,
                reason,
                action,
            },
        )
        .await
    }

    pub async fn record_local_discarded(
        &self,
        task_id: TaskId,
        card_id: CardId,
        merge: LocalMergeDetails,
        kept_ref: impl Into<String>,
        saved_head: impl Into<String>,
    ) -> Result<TaskEvent> {
        let branch = required("local discard branch", merge.branch)?;
        let base = required("local discard base", merge.base)?;
        let head = required("local discard head", merge.head)?;
        let kept_ref = required("local discard kept ref", kept_ref.into())?;
        let saved_head = required("local discard saved head", saved_head.into())?;
        self.record_event(
            task_id,
            TaskEventKind::LocalDiscarded {
                card_id,
                branch,
                base,
                head,
                kept_ref,
                saved_head: Some(saved_head),
            },
        )
        .await
    }

    pub async fn record_agent_self_approval_configured(
        &self,
        task_id: TaskId,
    ) -> Result<Option<TaskEvent>> {
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            if queries::has_event(tx, task_id, &TaskEventKind::AgentSelfApprovalConfigured)? {
                return Ok(None);
            }
            queries::append_event(tx, task_id, now, TaskEventKind::AgentSelfApprovalConfigured)
                .map(Some)
        })
        .await
    }

    async fn record_event(&self, task_id: TaskId, kind: TaskEventKind) -> Result<TaskEvent> {
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            queries::append_event(tx, task_id, now, kind)
        })
        .await
    }

    pub async fn post_session_card(
        &self,
        session_id: AgentSessionId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        shape: CardShape,
    ) -> Result<(Card, InboxMessage)> {
        let title = required("card title", title.into())?;
        let body_html = body_html.into();
        let (kind, options) = validate_card_shape(&shape)?;
        let purpose = card_purpose(&shape, CardOrigin::Crewmate, None);
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                insert_session_card_in_tx(
                    tx,
                    session_id,
                    SessionCardDraft {
                        id: CardId::new(),
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Crewmate,
                        purpose,
                        remember_command: None,
                    },
                    now,
                    |card_id| InboxMessageBody::CardPosted {
                        session_id,
                        card_id,
                    },
                )
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn post_cloud_reload_card(
        &self,
        session_id: AgentSessionId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        options: Vec<DecisionOption>,
    ) -> Result<Option<Card>> {
        let title = required("card title", title.into())?;
        let body_html = body_html.into();
        let shape = CardShape::Decision {
            options,
            answer: None,
            expired_at_ms: None,
        };
        let (kind, options) = validate_card_shape(&shape)?;
        let purpose = card_purpose(&shape, CardOrigin::Assistant, None);
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let session = require_live_session(tx, session_id)?;
                if !queries::open_cloud_reload_cards(tx, session_id)?.is_empty() {
                    return Ok(None);
                }
                let card = insert_card(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id: session.task_id,
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Assistant,
                        purpose,
                        remember_command: None,
                        resume_on_resolve: true,
                    },
                    now,
                )?;
                tx.execute(
                    "UPDATE cards SET cloud_reload_session_id = ?1 WHERE id = ?2",
                    params![session_id.to_string(), card.id.to_string()],
                )?;
                Ok(Some(card))
            },
            move |card| {
                if card.is_some() {
                    cards_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }

    pub async fn request_permission_card(
        &self,
        session_id: AgentSessionId,
        card_id: CardId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        options: Vec<DecisionOption>,
    ) -> Result<(Card, InboxMessage)> {
        self.request_command_permission_card(session_id, card_id, title, body_html, options, None)
            .await
    }

    pub async fn request_command_permission_card(
        &self,
        session_id: AgentSessionId,
        card_id: CardId,
        title: impl Into<String>,
        body_html: impl Into<String>,
        options: Vec<DecisionOption>,
        remember_command: Option<String>,
    ) -> Result<(Card, InboxMessage)> {
        if let Some(command) = &remember_command {
            check_rememberable(command).map_err(|refusal| Error::Invalid(refusal.to_string()))?;
        }
        let title = required("card title", title.into())?;
        let body_html = body_html.into();
        let shape = CardShape::Decision {
            options,
            answer: None,
            expired_at_ms: None,
        };
        let (kind, options) = validate_card_shape(&shape)?;
        let purpose = card_purpose(&shape, CardOrigin::Permission, None);
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                insert_session_card_in_tx(
                    tx,
                    session_id,
                    SessionCardDraft {
                        id: card_id,
                        title,
                        body_html,
                        shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Permission,
                        purpose,
                        remember_command,
                    },
                    now,
                    |card_id| InboxMessageBody::PermissionRequested {
                        session_id,
                        card_id,
                    },
                )
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn report_session_status(
        &self,
        session_id: AgentSessionId,
        to: TaskState,
        reason: String,
    ) -> Result<(Task, InboxMessage)> {
        let reason = required("status reason", reason)?;
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let session = require_live_session(tx, session_id)?;
                let current = queries::require_task(tx, session.task_id)?;
                let informational = !matches!(to, TaskState::Running | TaskState::Waiting)
                    || holds_waiting(tx, &current, to)?;
                let task = if current.state == to || informational {
                    queries::append_event(
                        tx,
                        current.id,
                        now,
                        TaskEventKind::StatusReported {
                            session_id,
                            state: to,
                            reason: reason.clone(),
                        },
                    )?;
                    current
                } else {
                    transition_task_in_tx(tx, session.task_id, to, Some(reason.clone()), now)?
                };
                let message = queries::insert_inbox_message(
                    tx,
                    &InboxRecipient::Assistant,
                    InboxMessageBody::StatusReported {
                        session_id,
                        state: to,
                        reason,
                    },
                    now,
                )?;
                Ok((task, message))
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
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
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                answer_decision_in_tx(tx, card_id, option_id, AnswerFrom::Button, note, now)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn allow_and_remember(&self, card_id: CardId) -> Result<Card> {
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
                    kind: "card",
                    id: card_id.to_string(),
                })?;
                let command = card
                    .remember_command
                    .filter(|_| card.purpose == CardPurpose::Permission)
                    .ok_or_else(|| {
                        Error::Invalid(format!("card {card_id} has no command to remember"))
                    })?;
                let project_id = queries::require_task(tx, card.task_id)?.project_id;
                let answered = answer_decision_in_tx(
                    tx,
                    card_id,
                    PERMISSION_ALLOW.to_owned(),
                    AnswerFrom::Labelled(ALLOW_AND_REMEMBER_LABEL.to_owned()),
                    None,
                    now,
                )?;
                remember_command_in_tx(tx, project_id, &command, now)?;
                Ok(answered)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn remember_command(&self, project_id: ProjectId, command: String) -> Result<()> {
        self.write(move |tx, now| remember_command_in_tx(tx, project_id, &command, now))
            .await
    }

    pub async fn forget_command(&self, project_id: ProjectId, command: String) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "DELETE FROM remembered_commands WHERE project_id = ?1 AND command = ?2",
                params![project_id.to_string(), command],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn allow_remembered_command(
        &self,
        session_id: AgentSessionId,
        command: String,
    ) -> Result<bool> {
        self.write(move |tx, now| {
            let session = require_live_session(tx, session_id)?;
            let eligible = session.state == SessionState::Active
                && uses_remembered_commands(&session)
                && check_rememberable(&command).is_ok();
            let project_id = queries::require_task(tx, session.task_id)?.project_id;
            if !eligible || !queries::is_remembered(tx, project_id, &command)? {
                return Ok(false);
            }
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::RememberedCommandAllowed {
                    session_id,
                    command,
                },
            )?;
            Ok(true)
        })
        .await
    }

    pub async fn acknowledge_note(&self, card_id: CardId) -> Result<Card> {
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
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
                if card_resumes_on_resolve(tx, card_id)? {
                    resume_when_clear(tx, card.task_id, now)?;
                }
                Ok(Card {
                    resolved_at_ms: Some(now),
                    ..card
                })
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn expire_decision(&self, card_id: CardId, reason: String) -> Result<Card> {
        let reason = required("expiry reason", reason)?;
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        let (card, _) = self
            .write_with_hook(
                move |tx, now| expire_decision_in_tx(tx, card_id, &reason, now),
                move |(_, expired)| {
                    if *expired {
                        cards_version.send_modify(|version| *version += 1);
                        inbox_version.send_modify(|version| *version += 1);
                    }
                },
            )
            .await?;
        Ok(card)
    }

    pub async fn expire_session_permission_cards(
        &self,
        session_id: AgentSessionId,
        reason: String,
    ) -> Result<Vec<Card>> {
        let reason = required("expiry reason", reason)?;
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| expire_session_permission_cards_in_tx(tx, session_id, &reason, now),
            move |expired| {
                if !expired.is_empty() {
                    cards_version.send_modify(|version| *version += 1);
                    inbox_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }

    pub async fn record_session(
        &self,
        new: NewAgentSession,
        opening_prompt: impl Into<MessageContent>,
    ) -> Result<AgentSession> {
        self.record_session_with_action(new, opening_prompt, Vec::new(), None)
            .await
    }

    pub async fn record_session_with_action(
        &self,
        new: NewAgentSession,
        opening_prompt: impl Into<MessageContent>,
        start_texts: Vec<StartText>,
        assistant_action: Option<AssistantAction>,
    ) -> Result<AgentSession> {
        let content = opening_prompt.into();
        check_required("opening prompt", &content.text)?;
        let opening = Opening {
            content,
            start_texts,
        };
        self.record_session_inner(new, Some(opening), None, assistant_action)
            .await
    }

    pub async fn record_review_session(
        &self,
        new: NewAgentSession,
        request: ReviewRequest,
    ) -> Result<AgentSession> {
        if new.role != SessionRole::Reviewer {
            return Err(Error::Invalid(
                "a review session must have the reviewer role".to_owned(),
            ));
        }
        if request
            .builder_model
            .as_deref()
            .is_some_and(|builder| crewdeck_types::same_model(builder, &request.reviewer_model))
        {
            return Err(Error::Invalid(
                "review could not run: no different model available".to_owned(),
            ));
        }
        self.record_session_inner(new, None, Some(request), None)
            .await
    }

    async fn record_session_inner(
        &self,
        new: NewAgentSession,
        opening: Option<Opening>,
        review_request: Option<ReviewRequest>,
        assistant_action: Option<AssistantAction>,
    ) -> Result<AgentSession> {
        let resolved_model = new
            .model
            .map(|model| required("model", model))
            .transpose()?;
        if resolved_model.is_none()
            && (new.role != SessionRole::Builder
                || new.worker_location != crewdeck_types::WorkerLocation::Cloud)
        {
            return Err(Error::Invalid(
                "only a cloud builder can be recorded without a model".to_owned(),
            ));
        }
        let model = resolved_model
            .clone()
            .unwrap_or_else(|| crewdeck_types::UNKNOWN_MODEL.to_owned());
        let acp_session_id = required("ACP session id", new.acp_session_id)?;
        let mode = new.mode.filter(|mode| !mode.trim().is_empty());
        if let Some(request) = &review_request
            && request.reviewer_model != model
        {
            return Err(Error::Invalid(
                "review could not run because the reviewer model identity does not match the review session".to_owned(),
            ));
        }
        let inbox_version = self.inbox_version.clone();
        let posts_opening_prompt = opening.is_some();
        self.write_with_hook(move |tx, now| {
            let task = queries::require_task(tx, new.task_id)?;
            if matches!(
                task.state,
                TaskState::Done | TaskState::Failed | TaskState::Cancelled
            ) {
                return Err(Error::Invalid(format!(
                    "task {} is already {}; it cannot start a new session",
                    new.task_id, task.state
                )));
            }
            moving::refuse_while_moving(tx, new.task_id)?;
            if let Some(request) = &review_request {
                require_review_builder_model(tx, new.task_id, request)?;
            }
            let open_session_sql = match new.role {
                SessionRole::Builder => {
                    "SELECT id FROM agent_sessions WHERE task_id = ?1 AND role = ?2 AND state IN ('active', 'dead') ORDER BY created_at_ms, id LIMIT 1"
                }
                SessionRole::Reviewer => {
                    "SELECT id FROM agent_sessions WHERE task_id = ?1 AND role = ?2 AND state = 'active' ORDER BY created_at_ms, id LIMIT 1"
                }
            };
            if let Some(existing) = tx
                .query_row(
                    open_session_sql,
                    params![new.task_id.to_string(), new.role.as_str()],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                return Err(Error::OpenSessionExists {
                    task_id: new.task_id,
                    session_id: existing
                        .parse()
                        .map_err(|error| Error::Corrupt(format!("open session id: {error}")))?,
                });
            }
            let session = AgentSession {
                id: new.id,
                task_id: new.task_id,
                agent: new.agent,
                model,
                used_model: resolved_model.clone(),
                mode,
                acp_session_id,
                worktree_path: new.worktree_path,
                state: SessionState::Active,
                role: new.role,
                worker_location: new.worker_location,
                created_at_ms: now,
            };
            tx.execute(
                "INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, worktree_path, state, role, worker_location, created_at_ms, resolved_model)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9, ?10, ?11)",
                params![
                    session.id.to_string(),
                    session.task_id.to_string(),
                    session.agent.as_str(),
                    session.model,
                    session.mode,
                    session.acp_session_id,
                    session.worktree_path,
                    session.role.as_str(),
                    session.worker_location.as_str(),
                    session.created_at_ms,
                    resolved_model
                ],
            )?;
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::SessionRecorded {
                    session_id: session.id,
                },
            )?;
            if let Some(request) = review_request {
                queries::append_event(
                    tx,
                    session.task_id,
                    now,
                    TaskEventKind::ReviewRequested {
                        session_id: session.id,
                        request,
                    },
                )?;
            }
            let starts_or_goes_on = task.state == TaskState::Queued
                || (task.state == TaskState::Waiting
                    && !holds_waiting(tx, &task, TaskState::Running)?);
            if new.role == SessionRole::Builder && starts_or_goes_on {
                transition_task_in_tx(
                    tx,
                    new.task_id,
                    TaskState::Running,
                    Some("crew session started".to_owned()),
                    now,
                )?;
            }
            if let Some(opening) = opening {
                insert_opening_in_tx(tx, &session, opening, now)?;
            }
            insert_assistant_action_in_tx(tx, assistant_action.as_ref(), session.task_id, now)?;
            Ok(session)
        },
        move |_| {
            if posts_opening_prompt {
                inbox_version.send_modify(|version| *version += 1);
            }
        },
        )
        .await
    }

    pub async fn record_session_resumed(&self, session_id: AgentSessionId) -> Result<AgentSession> {
        self.write(move |tx, now| {
            let session = queries::require_agent_session(tx, session_id)?;
            if session.state != SessionState::Active {
                return Err(Error::Invalid(format!(
                    "session {session_id} is {}; only an active session can be recorded as resumed",
                    session.state
                )));
            }
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::SessionResumed { session_id },
            )?;
            Ok(session)
        })
        .await
    }

    pub async fn start_inbox_delivery(&self, message_id: InboxMessageId) -> Result<InboxMessage> {
        self.write(move |tx, now| {
            let mut message = queries::require_inbox_message(tx, message_id)?;
            if message.acknowledged_at_ms.is_some() {
                return Ok(message);
            }
            tx.execute(
                "UPDATE inbox_messages SET delivery_attempts = delivery_attempts + 1, delivery_started_at_ms = ?2 WHERE id = ?1",
                params![message_id.to_string(), now],
            )?;
            message.delivery_attempts = message.delivery_attempts.saturating_add(1);
            Ok(message)
        })
        .await
    }

    pub async fn return_inbox_delivery(&self, message_id: InboxMessageId) -> Result<InboxMessage> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE inbox_messages SET delivery_started_at_ms = NULL
                 WHERE id = ?1 AND acknowledged_at_ms IS NULL",
                [message_id.to_string()],
            )?;
            tx.execute(
                "UPDATE inbox_messages SET delivery_attempts = delivery_attempts - 1
                 WHERE id = ?1 AND acknowledged_at_ms IS NULL AND delivery_attempts > 1",
                [message_id.to_string()],
            )?;
            queries::require_inbox_message(tx, message_id)
        })
        .await
    }

    pub async fn report_unhandled_assistant_message(
        &self,
        message_id: InboxMessageId,
        card_title: impl Into<String>,
        card_body_html: impl Into<String>,
        reason: impl Into<String>,
    ) -> Result<Vec<Card>> {
        let card_title = required("card title", card_title.into())?;
        let card_body_html = card_body_html.into();
        let reason = required("failure reason", reason.into())?;
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let message = queries::require_inbox_message(tx, message_id)?;
                if message.acknowledged_at_ms.is_some() {
                    return Ok(Vec::new());
                }
                let tasks = unhandled_failure_tasks_in_tx(tx, &message, &reason, now)?;
                let cards =
                    insert_failure_notes_in_tx(tx, &tasks, &card_title, &card_body_html, now)?;
                acknowledge_inbox_message_in_tx(tx, message_id, now)?;
                Ok(cards)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn report_interrupted_assistant_message(
        &self,
        message_id: InboxMessageId,
        tasks: Vec<TaskId>,
        card_title: impl Into<String>,
        card_body_html: impl Into<String>,
    ) -> Result<Vec<Card>> {
        let card_title = required("card title", card_title.into())?;
        let card_body_html = card_body_html.into();
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let message = queries::require_inbox_message(tx, message_id)?;
                if message.acknowledged_at_ms.is_some() {
                    return Ok(Vec::new());
                }
                let tasks = with_assistant_action_tasks_in_tx(tx, &message, tasks)?;
                let cards =
                    insert_failure_notes_in_tx(tx, &tasks, &card_title, &card_body_html, now)?;
                acknowledge_inbox_message_in_tx(tx, message_id, now)?;
                Ok(cards)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn record_assistant_action(&self, action: AssistantAction) -> Result<()> {
        self.write(move |tx, now| {
            insert_assistant_action_in_tx(tx, Some(&action), action.task_id, now)
        })
        .await
    }

    pub async fn record_assistant_session(
        &self,
        agent: AgentKind,
        acp_session_id: String,
    ) -> Result<()> {
        let acp_session_id = required("ACP session id", acp_session_id)?;
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO assistant_session (id, agent, acp_session_id, updated_at_ms, first_prompt_done)
                 VALUES (1, ?1, ?2, ?3, 0)
                 ON CONFLICT (id) DO UPDATE SET agent = ?1, acp_session_id = ?2, updated_at_ms = ?3, first_prompt_done = 0",
                params![agent.as_str(), acp_session_id, now],
            )?;
            queries::append_global_event(tx, now, TaskEventKind::AssistantSessionStartedFresh)?;
            Ok(())
        })
        .await
    }

    pub async fn record_assistant_prompt_done(&self) -> Result<()> {
        self.write(|tx, now| {
            tx.execute(
                "UPDATE assistant_session SET first_prompt_done = 1, updated_at_ms = ?1 WHERE id = 1",
                params![now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_review(
        &self,
        session_id: AgentSessionId,
        verdict: ReviewVerdict,
        summary: String,
        findings: Vec<ReviewFinding>,
    ) -> Result<Review> {
        let summary = required("review summary", summary)?;
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let session = queries::require_agent_session(tx, session_id)?;
                if session.role != SessionRole::Reviewer {
                    return Err(Error::Invalid(format!(
                        "session {session_id} is not a review crewmate"
                    )));
                }
                if session.state != SessionState::Active {
                    return Err(Error::Invalid(format!(
                        "review session {session_id} is not active"
                    )));
                }
                let task = queries::require_task(tx, session.task_id)?;
                if matches!(
                    task.state,
                    TaskState::Done | TaskState::Failed | TaskState::Cancelled
                ) {
                    return Err(Error::Invalid(format!(
                        "task {} is already {}; it cannot record a review",
                        task.id, task.state
                    )));
                }
                let events = queries::events(tx, session.task_id)?;
                if events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::Reviewed {
                            session_id: reported_by,
                            ..
                        } if *reported_by == session_id
                    )
                }) {
                    return Err(Error::Invalid(
                        "this review crewmate already reported its review".to_owned(),
                    ));
                }
                let request = events.iter().rev().find_map(|event| match &event.kind {
                    TaskEventKind::ReviewRequested {
                        session_id: requested_by,
                        request,
                    } if *requested_by == session_id => Some(request),
                    _ => None,
                });
                let Some(request) = request else {
                    return Err(Error::Corrupt(format!(
                        "review session {session_id} has no review request"
                    )));
                };
                let (sessions, models) =
                    crate::batches::review_builders(tx, session.task_id, &request.head)?;
                let reviewer_model = models
                    .get(&session_id)
                    .unwrap_or(&request.reviewer_model)
                    .clone();
                if crewdeck_types::built_with_model(&sessions, &models, &reviewer_model) {
                    return Err(Error::Invalid(format!(
                        "this review does not count because it ran on {reviewer_model}, the model that built the work"
                    )));
                }
                let review = Review {
                    head: request.head.clone(),
                    verdict,
                    reviewer_model,
                    summary,
                    findings,
                    builder_model_unknown: request.builder_model.is_none(),
                };
                queries::append_event(
                    tx,
                    session.task_id,
                    now,
                    TaskEventKind::Reviewed {
                        session_id,
                        review: review.clone(),
                    },
                )?;
                queries::insert_inbox_message(
                    tx,
                    &InboxRecipient::Assistant,
                    InboxMessageBody::ReviewReported {
                        session_id,
                        review: review.clone(),
                    },
                    now,
                )?;
                Ok(review)
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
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
            tx.execute(
                "UPDATE agent_sessions SET model_refused = 0 WHERE id = ?1",
                [session_id.to_string()],
            )?;
            if session.model == model && session.mode == mode {
                return Ok(session);
            }
            if session.model != model {
                session.used_model = Some(model.clone());
            }
            tx.execute(
                "UPDATE agent_sessions SET model = ?1, mode = ?2, resolved_model = ?3 WHERE id = ?4",
                params![model, mode, session.used_model, session_id.to_string()],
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

    pub async fn replace_acp_session(
        &self,
        session_id: AgentSessionId,
        acp_session_id: impl Into<String>,
        resolved_model: Option<String>,
    ) -> Result<AgentSession> {
        let acp_session_id = required("ACP session id", acp_session_id.into())?;
        let resolved_model = resolved_model
            .map(|model| required("resolved model", model))
            .transpose()?;
        self.write(move |tx, now| {
            let mut session = queries::require_agent_session(tx, session_id)?;
            if session.state == SessionState::Closed {
                return Err(Error::Invalid(format!("session {session_id} is closed")));
            }
            tx.execute(
                "UPDATE agent_sessions SET acp_session_id = ?1 WHERE id = ?2",
                params![acp_session_id, session_id.to_string()],
            )?;
            record_started_model(tx, &session, resolved_model.as_deref())?;
            session.acp_session_id = acp_session_id;
            queries::append_event(
                tx,
                session.task_id,
                now,
                TaskEventKind::SessionRecorded { session_id },
            )?;
            Ok(session)
        })
        .await
    }

    pub async fn record_session_model_identity(
        &self,
        session_id: AgentSessionId,
        model: impl Into<String>,
    ) -> Result<()> {
        let model = required("resolved model", model.into())?;
        self.write(move |tx, _now| {
            let session = queries::require_agent_session(tx, session_id)?;
            if session.state == SessionState::Closed {
                return Err(Error::Invalid(format!("session {session_id} is closed")));
            }
            tx.execute(
                "UPDATE agent_sessions SET resolved_model = ?1 WHERE id = ?2",
                params![model, session_id.to_string()],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO session_models (session_id, model) VALUES (?1, ?2)",
                params![session_id.to_string(), model],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn mark_session_model_refused(&self, session_id: AgentSessionId) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE agent_sessions SET model_refused = 1 WHERE id = ?1",
                [session_id.to_string()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_loaded_model_identity(
        &self,
        session_id: AgentSessionId,
        model: impl Into<String>,
    ) -> Result<()> {
        let model = required("resolved model", model.into())?;
        self.write(move |tx, _now| {
            let session = queries::require_agent_session(tx, session_id)?;
            if session.state == SessionState::Closed {
                return Err(Error::Invalid(format!("session {session_id} is closed")));
            }
            record_started_model(tx, &session, Some(&model))
        })
        .await
    }

    pub async fn set_session_state(
        &self,
        session_id: AgentSessionId,
        to: SessionState,
        reason: Option<String>,
    ) -> Result<AgentSession> {
        self.set_session_state_with_permission_expiry(session_id, to, reason, None)
            .await
    }

    pub async fn set_session_state_with_permission_expiry(
        &self,
        session_id: AgentSessionId,
        to: SessionState,
        reason: Option<String>,
        permission_reason: Option<String>,
    ) -> Result<AgentSession> {
        let stopping = matches!(to, SessionState::Closed | SessionState::Dead);
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let mut session = queries::require_agent_session(tx, session_id)?;
                let from = session.state;
                if from != to {
                    if !from.can_transition_to(to) {
                        return Err(Error::Invalid(format!(
                            "session {session_id}: transition {from} -> {to} is not allowed"
                        )));
                    }
                    if to == SessionState::Active {
                        moving::refuse_while_moving(tx, session.task_id)?;
                    }
                    tx.execute(
                        "UPDATE agent_sessions SET state = ?1 WHERE id = ?2",
                        params![to.as_str(), session_id.to_string()],
                    )?;
                    queries::append_event(
                        tx,
                        session.task_id,
                        now,
                        TaskEventKind::SessionStateChanged {
                            session_id,
                            from,
                            to,
                            reason: reason.clone(),
                        },
                    )?;
                    session.state = to;
                    if matches!(to, SessionState::Active | SessionState::Closed) {
                        for card_id in queries::open_cloud_reload_cards(tx, session_id)? {
                            expire_decision_in_tx(
                                tx,
                                card_id,
                                "the cloud session no longer needs this answer",
                                now,
                            )?;
                        }
                    }
                    if to == SessionState::Dead {
                        queries::insert_inbox_message(
                            tx,
                            &InboxRecipient::Assistant,
                            InboxMessageBody::SessionDied {
                                session_id,
                                reason: reason
                                    .clone()
                                    .unwrap_or_else(|| "the agent stopped".to_owned()),
                            },
                            now,
                        )?;
                    }
                }
                if stopping {
                    expire_session_permission_cards_in_tx(
                        tx,
                        session_id,
                        permission_reason
                            .as_deref()
                            .unwrap_or(SESSION_PERMISSION_ENDED),
                        now,
                    )?;
                }
                Ok(session)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
                if stopping {
                    inbox_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }

    pub async fn close_unfinished_review(
        &self,
        session_id: AgentSessionId,
        reason: String,
        report: Option<String>,
    ) -> Result<bool> {
        let reason = required("review close reason", reason)?;
        let report = report
            .map(|report| required("review close report", report))
            .transpose()?;
        let has_report = report.is_some();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let mut session = queries::require_agent_session(tx, session_id)?;
                if session.role != SessionRole::Reviewer {
                    return Err(Error::Invalid(format!(
                        "session {session_id} is not a review crewmate"
                    )));
                }
                if session.state != SessionState::Active {
                    return Ok(false);
                }
                let already_reported = queries::events(tx, session.task_id)?.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::Reviewed {
                            session_id: reported_by,
                            ..
                        } if *reported_by == session_id
                    )
                });
                tx.execute(
                    "UPDATE agent_sessions SET state = ?1 WHERE id = ?2",
                    params![SessionState::Dead.as_str(), session_id.to_string()],
                )?;
                queries::append_event(
                    tx,
                    session.task_id,
                    now,
                    TaskEventKind::SessionStateChanged {
                        session_id,
                        from: session.state,
                        to: SessionState::Dead,
                        reason: Some(reason.clone()),
                    },
                )?;
                session.state = SessionState::Dead;
                if !already_reported && let Some(report) = report.clone() {
                    queries::insert_inbox_message(
                        tx,
                        &InboxRecipient::Assistant,
                        InboxMessageBody::CrewReport { session_id, report },
                        now,
                    )?;
                }
                Ok(true)
            },
            move |closed| {
                if *closed && has_report {
                    inbox_version.send_modify(|version| *version += 1);
                }
            },
        )
        .await
    }

    pub async fn post_user_message(
        &self,
        project_id: ProjectId,
        text: impl Into<String>,
    ) -> Result<InboxMessage> {
        self.post_user_message_with_files(project_id, text.into(), Vec::new())
            .await
    }

    pub(crate) async fn write_to_inbox<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    {
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(op, move |_| {
            inbox_version.send_modify(|version| *version += 1);
        })
        .await
    }

    pub async fn post_user_text(
        &self,
        recipient: InboxRecipient,
        content: impl Into<MessageContent>,
    ) -> Result<InboxMessage> {
        let content = content.into();
        check_required("user message", &content.text)?;
        self.write_to_inbox(move |tx, now| {
            validate_recipient(tx, &recipient)?;
            let attachments = attachments::resolve(tx, &content.attachments)?;
            queries::insert_inbox_message(
                tx,
                &recipient,
                InboxMessageBody::UserText {
                    text: content.text,
                    attachments,
                },
                now,
            )
        })
        .await
    }

    pub async fn steer_session(
        &self,
        session_id: AgentSessionId,
        content: impl Into<MessageContent>,
    ) -> Result<InboxMessage> {
        self.steer_session_with_action(session_id, content, None)
            .await
    }

    pub async fn steer_session_with_action(
        &self,
        session_id: AgentSessionId,
        content: impl Into<MessageContent>,
        assistant_action: Option<AssistantAction>,
    ) -> Result<InboxMessage> {
        let content = content.into();
        check_required("steer text", &content.text)?;
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let session = require_live_session(tx, session_id)?;
                let message = insert_crew_message_in_tx(tx, &session, content, now)?;
                let task = queries::require_task(tx, session.task_id)?;
                if task.state == TaskState::Waiting
                    && !holds_waiting(tx, &task, TaskState::Running)?
                {
                    transition_task_in_tx(
                        tx,
                        task.id,
                        TaskState::Running,
                        Some("the crewmate was steered".to_owned()),
                        now,
                    )?;
                }
                insert_assistant_action_in_tx(tx, assistant_action.as_ref(), task.id, now)?;
                Ok(message)
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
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

    pub async fn settle_task(
        &self,
        task_id: TaskId,
        to: TaskState,
        reason: String,
        receipt_title: String,
        receipt_body_html: String,
    ) -> Result<(Task, Card)> {
        self.settle_task_with_action(task_id, to, reason, receipt_title, receipt_body_html, None)
            .await
    }

    pub async fn settle_task_with_action(
        &self,
        task_id: TaskId,
        to: TaskState,
        reason: String,
        receipt_title: String,
        receipt_body_html: String,
        assistant_action: Option<AssistantAction>,
    ) -> Result<(Task, Card)> {
        if !matches!(
            to,
            TaskState::Done | TaskState::Failed | TaskState::Cancelled
        ) {
            return Err(Error::Invalid(format!(
                "a task can only settle as done, failed, or cancelled, not {to}"
            )));
        }
        let reason = required("settle reason", reason)?;
        let receipt_title = required("receipt title", receipt_title)?;
        let cards_version = self.cards_version.clone();
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                moving::refuse_while_moving(tx, task_id)?;
                let (task, receipt) = settle_task_in_tx(
                    tx,
                    task_id,
                    to,
                    &reason,
                    receipt_title,
                    receipt_body_html,
                    now,
                )?;
                insert_assistant_action_in_tx(tx, assistant_action.as_ref(), task_id, now)?;
                Ok((task, receipt))
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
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
            move |tx, now| acknowledge_inbox_message_in_tx(tx, message_id, now),
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn acknowledge_inbox_message_with_reply(
        &self,
        message_id: InboxMessageId,
        reply: Option<String>,
    ) -> Result<InboxMessage> {
        let reply = reply
            .map(|reply| reply.trim().to_owned())
            .filter(|reply| !reply.is_empty());
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let was_pending = queries::require_inbox_message(tx, message_id)?
                    .acknowledged_at_ms
                    .is_none();
                let message = acknowledge_inbox_message_in_tx(tx, message_id, now)?;
                if was_pending && matches!(&message.body, InboxMessageBody::UserMessage { .. }) {
                    tx.execute(
                        "UPDATE inbox_messages SET reply = ?1 WHERE id = ?2",
                        params![reply, message_id.to_string()],
                    )?;
                }
                Ok(message)
            },
            move |_| {
                inbox_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn acknowledge_with_crew_report(
        &self,
        message_id: InboxMessageId,
        reporting_session_id: AgentSessionId,
        report: impl Into<String>,
    ) -> Result<(InboxMessage, InboxMessage)> {
        let report = required("crew report", report.into())?;
        let inbox_version = self.inbox_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let acknowledged = acknowledge_inbox_message_in_tx(tx, message_id, now)?;
                queries::require_agent_session(tx, reporting_session_id)?;
                let report = queries::insert_inbox_message(
                    tx,
                    &InboxRecipient::Assistant,
                    InboxMessageBody::CrewReport {
                        session_id: reporting_session_id,
                        report,
                    },
                    now,
                )?;
                Ok((acknowledged, report))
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
                    let message = match queries::timer_schedule_id(tx, timer.id)? {
                        Some(schedule_id) => run_schedule_in_tx(tx, schedule_id, now)?,
                        None => {
                            let body = InboxMessageBody::TimerFired {
                                timer_id: timer.id,
                                payload: timer.payload.clone(),
                            };
                            Some(queries::insert_inbox_message(
                                tx,
                                &timer.recipient,
                                body,
                                now,
                            )?)
                        }
                    };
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
                    if let Some(message) = message {
                        fired.push(FiredTimer { timer, message });
                    }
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

    pub async fn create_schedule(
        &self,
        project_id: ProjectId,
        name: impl Into<String>,
        text: impl Into<String>,
        rule: ScheduleRule,
    ) -> Result<Schedule> {
        let name = required("schedule name", name.into())?.trim().to_owned();
        let text = required("schedule text", text.into())?.trim().to_owned();
        let rule = rule.normalized().map_err(|error| Error::Invalid(error.0))?;
        let timers_version = self.timers_version.clone();
        self.write_with_hook(
            move |tx, now| {
                if queries::project(tx, project_id)?.is_none() {
                    return Err(Error::NotFound {
                        kind: "project",
                        id: project_id.to_string(),
                    });
                }
                let next_run_at_ms = rule
                    .next_run_after(now)
                    .map_err(|error| Error::Invalid(error.0))?;
                let rule_json =
                    serde_json::to_string(&rule).map_err(|e| Error::Corrupt(e.to_string()))?;
                let id = ScheduleId::new();
                tx.execute(
                    "INSERT INTO schedules (id, project_id, name, text, rule, paused_at_ms, created_at_ms, last_run_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, NULL)",
                    params![id.to_string(), project_id.to_string(), name, text, rule_json, now],
                )?;
                insert_schedule_timer_in_tx(tx, id, next_run_at_ms, now)?;
                queries::require_schedule(tx, id)
            },
            move |_| {
                timers_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn set_schedule_paused(
        &self,
        schedule_id: ScheduleId,
        paused: bool,
    ) -> Result<Schedule> {
        let timers_version = self.timers_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let schedule = queries::require_schedule(tx, schedule_id)?;
                if schedule.paused == paused {
                    return Ok(schedule);
                }
                if paused {
                    tx.execute(
                        "UPDATE schedules SET paused_at_ms = ?1 WHERE id = ?2",
                        params![now, schedule_id.to_string()],
                    )?;
                    tx.execute(
                        "DELETE FROM timers WHERE schedule_id = ?1 AND fired_at_ms IS NULL",
                        [schedule_id.to_string()],
                    )?;
                } else {
                    let next_run_at_ms = schedule
                        .rule
                        .next_run_after(now)
                        .map_err(|error| Error::Invalid(error.0))?;
                    tx.execute(
                        "UPDATE schedules SET paused_at_ms = NULL WHERE id = ?1",
                        [schedule_id.to_string()],
                    )?;
                    insert_schedule_timer_in_tx(tx, schedule_id, next_run_at_ms, now)?;
                }
                queries::require_schedule(tx, schedule_id)
            },
            move |_| {
                timers_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn delete_schedule(&self, schedule_id: ScheduleId) -> Result<()> {
        let timers_version = self.timers_version.clone();
        self.write_with_hook(
            move |tx, _now| {
                queries::require_schedule(tx, schedule_id)?;
                let id = schedule_id.to_string();
                tx.execute(
                    "DELETE FROM timers WHERE schedule_id = ?1 AND fired_at_ms IS NULL",
                    [&id],
                )?;
                tx.execute(
                    "UPDATE timers SET schedule_id = NULL WHERE schedule_id = ?1",
                    [&id],
                )?;
                tx.execute("DELETE FROM schedules WHERE id = ?1", [&id])?;
                Ok(())
            },
            move |()| {
                timers_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }
}

fn insert_schedule_timer_in_tx(
    tx: &Transaction<'_>,
    schedule_id: ScheduleId,
    wake_at_ms: i64,
    now: i64,
) -> Result<()> {
    let (kind, session_id) = queries::recipient_parts(&InboxRecipient::Assistant);
    tx.execute(
        "INSERT INTO timers
         (id, recipient_kind, recipient_session_id, wake_at_ms, payload, created_at_ms, fired_at_ms, schedule_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?5)",
        params![
            TimerId::new().to_string(),
            kind,
            session_id,
            wake_at_ms,
            schedule_id.to_string(),
            now,
        ],
    )?;
    Ok(())
}

fn run_schedule_in_tx(
    tx: &Transaction<'_>,
    schedule_id: ScheduleId,
    now: i64,
) -> Result<Option<InboxMessage>> {
    let Some(schedule) = queries::schedule(tx, schedule_id)? else {
        return Ok(None);
    };
    if schedule.paused {
        return Ok(None);
    }
    let message = if queries::project(tx, schedule.project_id)?.is_some() {
        tx.execute(
            "UPDATE schedules SET last_run_at_ms = ?1 WHERE id = ?2",
            params![now, schedule_id.to_string()],
        )?;
        Some(queries::insert_inbox_message(
            tx,
            &InboxRecipient::Assistant,
            InboxMessageBody::UserMessage {
                project_id: schedule.project_id,
                text: schedule.text,
                attachments: Vec::new(),
            },
            now,
        )?)
    } else {
        None
    };
    if let Ok(next_run_at_ms) = schedule.rule.next_run_after(now) {
        insert_schedule_timer_in_tx(tx, schedule_id, next_run_at_ms, now)?;
    }
    Ok(message)
}

fn insert_task_in_tx(
    tx: &Transaction<'_>,
    project_id: ProjectId,
    title: String,
    brief: String,
    origin: Option<InboxMessageId>,
    now: i64,
) -> Result<Task> {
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
        "INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms, origin_message_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            task.id.to_string(),
            task.project_id.to_string(),
            task.title,
            task.brief,
            task.state.as_str(),
            task.number,
            task.created_at_ms,
            task.updated_at_ms,
            origin.map(|id| id.to_string())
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
}

pub(crate) fn transition_task_in_tx(
    tx: &Transaction<'_>,
    task_id: TaskId,
    to: TaskState,
    reason: Option<String>,
    now: i64,
) -> Result<Task> {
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
    if matches!(
        to,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    ) {
        checks::stop_rounds(tx, &task, now, |_| Ok(true))?;
    }
    task.state = to;
    task.updated_at_ms = now;
    Ok(task)
}

fn settle_task_in_tx(
    tx: &Transaction<'_>,
    task_id: TaskId,
    to: TaskState,
    reason: &str,
    receipt_title: String,
    receipt_body_html: String,
    now: i64,
) -> Result<(Task, Card)> {
    let mut task = queries::require_task(tx, task_id)?;
    if task.state == TaskState::Waiting && to != TaskState::Cancelled {
        task = transition_task_in_tx(
            tx,
            task_id,
            TaskState::Running,
            Some(reason.to_owned()),
            now,
        )?;
    }
    if task.state != to {
        task = transition_task_in_tx(tx, task_id, to, Some(reason.to_owned()), now)?;
    }
    for card in queries::open_decisions(tx, task_id)? {
        expire_decision_in_tx(tx, card.id, "the task was settled", now)?;
    }
    let receipt = insert_card(
        tx,
        CardDraft {
            id: CardId::new(),
            task_id,
            title: receipt_title,
            body_html: receipt_body_html,
            shape: CardShape::Note,
            kind: "note",
            options: None,
            posted_by: CardOrigin::App,
            purpose: CardPurpose::Note,
            remember_command: None,
            resume_on_resolve: true,
        },
        now,
    )?;
    Ok((task, receipt))
}

fn escape_html_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(crate) fn expire_session_permission_cards_in_tx(
    tx: &Transaction<'_>,
    session_id: AgentSessionId,
    reason: &str,
    now: i64,
) -> Result<Vec<Card>> {
    queries::require_agent_session(tx, session_id)?;
    let card_ids = {
        let mut statement = tx.prepare(
            "SELECT DISTINCT cards.id FROM cards
             JOIN inbox_messages
               ON json_extract(inbox_messages.body, '$.cardId') = cards.id
             WHERE inbox_messages.recipient_kind = 'assistant'
               AND json_extract(inbox_messages.body, '$.type') = 'permissionRequested'
               AND json_extract(inbox_messages.body, '$.sessionId') = ?1
               AND cards.kind = 'decision'
               AND cards.answer IS NULL
               AND cards.expired_at_ms IS NULL
             ORDER BY cards.created_at_ms, cards.id",
        )?;
        let rows = statement.query_map([session_id.to_string()], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            let id = row?;
            ids.push(
                id.parse::<CardId>()
                    .map_err(|error| Error::Corrupt(format!("permission card id {id}: {error}")))?,
            );
        }
        ids
    };
    let mut expired = Vec::with_capacity(card_ids.len());
    for card_id in card_ids {
        let (card, changed) = expire_decision_in_tx(tx, card_id, reason, now)?;
        if changed {
            expired.push(card);
        }
    }
    Ok(expired)
}

fn uses_remembered_commands(session: &AgentSession) -> bool {
    session.role == SessionRole::Builder
        && session.worker_location == crewdeck_types::WorkerLocation::Local
        && matches!(session.agent, AgentKind::Devin | AgentKind::Claude)
}

fn remember_command_in_tx(
    tx: &Transaction<'_>,
    project_id: ProjectId,
    command: &str,
    now: i64,
) -> Result<()> {
    check_rememberable(command).map_err(|refusal| Error::Invalid(refusal.to_string()))?;
    if queries::project(tx, project_id)?.is_none() {
        return Err(Error::NotFound {
            kind: "project",
            id: project_id.to_string(),
        });
    }
    tx.execute(
        "INSERT INTO remembered_commands (project_id, command, created_at_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT (project_id, command) DO NOTHING",
        params![project_id.to_string(), command, now],
    )?;
    Ok(())
}

enum AnswerFrom {
    Button,
    Labelled(String),
    SharedCard,
}

fn answer_decision_in_tx(
    tx: &Transaction<'_>,
    card_id: CardId,
    option_id: String,
    from: AnswerFrom,
    note: Option<String>,
    now: i64,
) -> Result<Card> {
    let mut card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
        kind: "card",
        id: card_id.to_string(),
    })?;
    let CardShape::Decision {
        options,
        answer,
        expired_at_ms,
    } = &mut card.shape
    else {
        return Err(Error::Invalid(format!(
            "card {card_id} is a note, not a decision"
        )));
    };
    if answer.is_some() {
        return Err(Error::Invalid(format!(
            "card {card_id} is already answered"
        )));
    }
    if expired_at_ms.is_some() {
        return Err(Error::CardExpired(card_id));
    }
    moving::refuse_while_moving(tx, card.task_id)?;
    batches::refuse_answer_while_moving(tx, card_id)?;
    let Some(option_label) = options
        .iter()
        .find(|option| option.id == option_id)
        .map(|option| option.label.clone())
    else {
        return Err(Error::Invalid(format!(
            "card {card_id} has no option {option_id}"
        )));
    };
    let tells_assistant = !matches!(from, AnswerFrom::SharedCard);
    let label = match from {
        AnswerFrom::Labelled(label) => label,
        AnswerFrom::Button | AnswerFrom::SharedCard => option_label,
    };
    tx.execute(
        "UPDATE cards SET answer = ?1, resolved_at_ms = ?2 WHERE id = ?3",
        params![option_id, now, card_id.to_string()],
    )?;
    *answer = Some(option_id.clone());
    card.resolved_at_ms = Some(now);
    if tells_assistant && queries::card_origin(tx, card_id)?.is_some_and(CardOrigin::wants_answers)
    {
        queries::insert_inbox_message(
            tx,
            &InboxRecipient::Assistant,
            InboxMessageBody::DecisionAnswered {
                task_id: card.task_id,
                card_id,
                option_id: option_id.clone(),
                label: label.clone(),
                note: note.clone(),
            },
            now,
        )?;
    }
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
    if card_resumes_on_resolve(tx, card_id)? {
        resume_when_clear(tx, card.task_id, now)?;
    }
    Ok(card)
}

fn expire_decision_in_tx(
    tx: &Transaction<'_>,
    card_id: CardId,
    reason: &str,
    now: i64,
) -> Result<(Card, bool)> {
    let mut card = queries::card(tx, card_id)?.ok_or_else(|| Error::NotFound {
        kind: "card",
        id: card_id.to_string(),
    })?;
    let CardShape::Decision {
        answer,
        expired_at_ms,
        ..
    } = &mut card.shape
    else {
        return Err(Error::Invalid(format!(
            "card {card_id} is a note, not a decision"
        )));
    };
    if answer.is_some() || expired_at_ms.is_some() {
        return Ok((card, false));
    }
    card.body_html.push_str("<p>");
    card.body_html.push_str(&escape_html_text(reason));
    card.body_html.push_str("</p>");
    tx.execute(
        "UPDATE cards SET expired_at_ms = ?1, resolved_at_ms = ?1, body_html = ?3 WHERE id = ?2",
        params![now, card_id.to_string(), card.body_html],
    )?;
    *expired_at_ms = Some(now);
    card.resolved_at_ms = Some(now);
    queries::append_event(
        tx,
        card.task_id,
        now,
        TaskEventKind::DecisionExpired {
            card_id,
            reason: reason.to_owned(),
        },
    )?;
    if card_resumes_on_resolve(tx, card_id)? {
        resume_when_clear(tx, card.task_id, now)?;
    }
    tx.execute(
        "UPDATE inbox_messages SET acknowledged_at_ms = ?1
         WHERE recipient_kind = 'assistant'
           AND acknowledged_at_ms IS NULL
           AND json_extract(body, '$.type') = 'permissionRequested'
           AND json_extract(body, '$.cardId') = ?2",
        params![now, card_id.to_string()],
    )?;
    Ok((card, true))
}

struct SessionCardDraft {
    id: CardId,
    title: String,
    body_html: String,
    shape: CardShape,
    kind: &'static str,
    options: Option<String>,
    posted_by: CardOrigin,
    purpose: CardPurpose,
    remember_command: Option<String>,
}

fn insert_session_card_in_tx(
    tx: &Transaction<'_>,
    session_id: AgentSessionId,
    draft: SessionCardDraft,
    now: i64,
    message_body: impl FnOnce(CardId) -> InboxMessageBody,
) -> Result<(Card, InboxMessage)> {
    let session = require_live_session(tx, session_id)?;
    if draft.posted_by == CardOrigin::Permission && session.state != SessionState::Active {
        return Err(Error::Invalid(format!(
            "session {session_id} is {}; it cannot wait on a permission answer",
            session.state
        )));
    }
    let card = insert_card(
        tx,
        CardDraft {
            id: draft.id,
            task_id: session.task_id,
            title: draft.title,
            body_html: draft.body_html,
            shape: draft.shape,
            kind: draft.kind,
            options: draft.options,
            posted_by: draft.posted_by,
            purpose: draft.purpose,
            remember_command: draft
                .remember_command
                .filter(|_| uses_remembered_commands(&session)),
            resume_on_resolve: true,
        },
        now,
    )?;
    let message =
        queries::insert_inbox_message(tx, &InboxRecipient::Assistant, message_body(card.id), now)?;
    Ok((card, message))
}

fn card_purpose(
    shape: &CardShape,
    posted_by: CardOrigin,
    merge_record: Option<&MergeCardRecord>,
) -> CardPurpose {
    if matches!(shape, CardShape::Note) {
        return CardPurpose::Note;
    }
    match (posted_by, merge_record) {
        (CardOrigin::Permission, _) => CardPurpose::Permission,
        (_, Some(_)) => CardPurpose::Merge,
        _ => CardPurpose::Decision,
    }
}

fn validate_card_shape(shape: &CardShape) -> Result<(&'static str, Option<String>)> {
    match shape {
        CardShape::Note => Ok(("note", None)),
        CardShape::Decision {
            options,
            answer,
            expired_at_ms,
        } => {
            if expired_at_ms.is_some() {
                return Err(Error::Invalid(
                    "a new decision card cannot carry an expiry".to_owned(),
                ));
            }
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
            let json = serde_json::to_string(options).map_err(|e| Error::Invalid(e.to_string()))?;
            Ok(("decision", Some(json)))
        }
    }
}

struct CardDraft {
    id: CardId,
    task_id: TaskId,
    title: String,
    body_html: String,
    shape: CardShape,
    kind: &'static str,
    options: Option<String>,
    posted_by: CardOrigin,
    purpose: CardPurpose,
    remember_command: Option<String>,
    resume_on_resolve: bool,
}

fn pull_request_card_record(
    merge: PullRequestCardDetails,
    on_second_target: bool,
) -> Result<MergeCardRecord> {
    check_required("pull request URL", &merge.url)?;
    check_required("pull request head", &merge.head)?;
    check_required("pull request target", &merge.base)?;
    check_required("task head", &merge.task_head)?;
    Ok(MergeCardRecord::PullRequest {
        details: merge,
        on_second_target,
    })
}

fn local_merge_card_record(merge: LocalMergeCardDetails) -> Result<MergeCardRecord> {
    Ok(MergeCardRecord::Local {
        branch: required("local merge branch", merge.branch)?,
        base: required("local merge base", merge.base)?,
        base_head: required("local merge base head", merge.base_head)?,
        head: required("local merge head", merge.head)?,
    })
}

fn insert_task_card_in_tx(
    tx: &Transaction<'_>,
    draft: CardDraft,
    merge_record: Option<MergeCardRecord>,
    now: i64,
) -> Result<Card> {
    let card = insert_card(tx, draft, now)?;
    if let Some(MergeCardRecord::PullRequest {
        details,
        on_second_target,
    }) = &merge_record
    {
        let noticed = noticed_at(
            tx,
            card.task_id,
            details.need,
            &details.head,
            *on_second_target,
            now,
        )?;
        tx.execute(
            "UPDATE cards SET noticed_at_ms = ?1 WHERE id = ?2",
            params![noticed, card.id.to_string()],
        )?;
    }
    if let Some(record) = merge_record {
        let kind = match record {
            MergeCardRecord::PullRequest {
                details,
                on_second_target,
            } => {
                let posted = TaskEventKind::PullRequestMergeCardPosted {
                    card_id: card.id,
                    url: details.url,
                    head: details.head,
                    base: Some(details.base),
                    base_head: details.base_head,
                    checks: Some(details.checks),
                    task_head: Some(details.task_head),
                    ended: details.ended,
                    need: details.need,
                };
                if on_second_target {
                    TaskEventKind::OnSecondTarget {
                        step: Box::new(posted),
                    }
                } else {
                    posted
                }
            }
            MergeCardRecord::Local {
                branch,
                base,
                base_head,
                head,
            } => TaskEventKind::LocalMergeCardPosted {
                card_id: card.id,
                branch,
                base,
                base_head: Some(base_head),
                head,
            },
        };
        queries::append_event(tx, card.task_id, now, kind)?;
    }
    Ok(card)
}

fn noticed_at(
    tx: &Transaction<'_>,
    task_id: TaskId,
    need: Option<PullRequestNeed>,
    head: &str,
    on_second_target: bool,
    now: i64,
) -> Result<Option<i64>> {
    let Some(need) = need else {
        return Ok(Some(now));
    };
    let events = queries::pull_request_card_events(tx, task_id)?;
    let last = needing_cards(&events, on_second_target).pop();
    let Some(last) = last.filter(|last| last.needs_the_same(need, head)) else {
        return Ok(None);
    };
    Ok(tx.query_row(
        "SELECT noticed_at_ms FROM cards WHERE id = ?1",
        [last.card_id.to_string()],
        |row| row.get(0),
    )?)
}

fn insert_card(tx: &Transaction<'_>, draft: CardDraft, now: i64) -> Result<Card> {
    let task_id = draft.task_id;
    let card = Card {
        id: draft.id,
        task_id,
        title: draft.title,
        body_html: draft.body_html,
        shape: draft.shape,
        purpose: draft.purpose,
        remember_command: draft.remember_command,
        created_at_ms: now,
        resolved_at_ms: None,
        together: Vec::new(),
    };
    tx.execute(
        "INSERT INTO cards (id, task_id, title, body_html, kind, options, answer, created_at_ms, posted_by, purpose, resume_on_resolve, remember_command)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, ?11)",
        params![
            card.id.to_string(),
            card.task_id.to_string(),
            card.title,
            card.body_html,
            draft.kind,
            draft.options,
            card.created_at_ms,
            draft.posted_by.as_str(),
            draft.purpose.as_db_str(),
            draft.resume_on_resolve,
            card.remember_command,
        ],
    )?;
    queries::append_event(
        tx,
        task_id,
        now,
        TaskEventKind::CardEmitted { card_id: card.id },
    )?;
    if matches!(card.shape, CardShape::Decision { .. }) {
        let task = queries::require_task(tx, task_id)?;
        if matches!(task.state, TaskState::Queued | TaskState::Running) {
            transition_task_in_tx(
                tx,
                task_id,
                TaskState::Waiting,
                Some("a decision card is open".to_owned()),
                now,
            )?;
        }
    }
    Ok(card)
}

fn with_assistant_action_tasks_in_tx(
    tx: &Transaction<'_>,
    message: &InboxMessage,
    mut tasks: Vec<TaskId>,
) -> Result<Vec<TaskId>> {
    for action in queries::assistant_actions(tx, message.id)? {
        if !tasks.contains(&action.task_id) {
            tasks.push(action.task_id);
        }
    }
    Ok(tasks)
}

fn unhandled_failure_tasks_in_tx(
    tx: &Transaction<'_>,
    message: &InboxMessage,
    reason: &str,
    now: i64,
) -> Result<Vec<TaskId>> {
    match &message.body {
        InboxMessageBody::UserMessage {
            project_id,
            text,
            attachments: attached,
        } => {
            let existing = queries::tasks_from_message(tx, message.id)?
                .into_iter()
                .map(|task| task.id)
                .collect();
            let existing = with_assistant_action_tasks_in_tx(tx, message, existing)?;
            if !existing.is_empty() {
                return Ok(existing);
            }
            let task = insert_task_in_tx(
                tx,
                *project_id,
                failure_task_title(text, attached),
                text.clone(),
                Some(message.id),
                now,
            )?;
            attachments::link_to_task(tx, task.id, attached)?;
            if task.state == TaskState::Queued {
                transition_task_in_tx(
                    tx,
                    task.id,
                    TaskState::Cancelled,
                    Some(reason.to_owned()),
                    now,
                )?;
            }
            Ok(vec![task.id])
        }
        InboxMessageBody::DecisionAnswered { task_id, .. } => {
            with_assistant_action_tasks_in_tx(tx, message, vec![*task_id])
        }
        InboxMessageBody::ChecksEnded { task_id, .. } => {
            with_assistant_action_tasks_in_tx(tx, message, vec![*task_id])
        }
        InboxMessageBody::TaskStartedAgain { task_id } => {
            let task = queries::require_task(tx, *task_id)?;
            if task.state == TaskState::Queued && queries::sessions(tx, *task_id)?.is_empty() {
                transition_task_in_tx(
                    tx,
                    *task_id,
                    TaskState::Cancelled,
                    Some(reason.to_owned()),
                    now,
                )?;
            }
            with_assistant_action_tasks_in_tx(tx, message, vec![*task_id])
        }
        InboxMessageBody::CrewReport { session_id, .. }
        | InboxMessageBody::ReviewReported { session_id, .. }
        | InboxMessageBody::CardPosted { session_id, .. }
        | InboxMessageBody::StatusReported { session_id, .. }
        | InboxMessageBody::PermissionRequested { session_id, .. }
        | InboxMessageBody::SessionDied { session_id, .. } => {
            let tasks = queries::session(tx, *session_id)?
                .map(|session| session.task_id)
                .into_iter()
                .collect();
            with_assistant_action_tasks_in_tx(tx, message, tasks)
        }
        InboxMessageBody::UserText { .. } | InboxMessageBody::TimerFired { .. } => {
            with_assistant_action_tasks_in_tx(tx, message, Vec::new())
        }
    }
}

fn insert_failure_notes_in_tx(
    tx: &Transaction<'_>,
    tasks: &[TaskId],
    title: &str,
    body_html: &str,
    now: i64,
) -> Result<Vec<Card>> {
    let mut cards = Vec::with_capacity(tasks.len());
    for task_id in tasks {
        cards.push(insert_card(
            tx,
            CardDraft {
                id: CardId::new(),
                task_id: *task_id,
                title: title.to_owned(),
                body_html: body_html.to_owned(),
                shape: CardShape::Note,
                kind: "note",
                options: None,
                posted_by: CardOrigin::App,
                purpose: CardPurpose::Note,
                remember_command: None,
                resume_on_resolve: true,
            },
            now,
        )?);
    }
    Ok(cards)
}

fn failure_task_title(text: &str, attached: &[Attachment]) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .or_else(|| attached.first().map(|attachment| attachment.name.as_str()))
        .unwrap_or("A request");
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push_str("...");
    }
    title
}

fn insert_opening_in_tx(
    tx: &Transaction<'_>,
    session: &AgentSession,
    opening: Opening,
    now: i64,
) -> Result<()> {
    let mut files = Vec::new();
    let mut room =
        attachments::room_for_start_texts(tx, session.task_id, &opening.content.attachments)?;
    for StartText { hook, text } in opening.start_texts {
        let kind = match text {
            Ok(file) if file.content.len() > room => TaskEventKind::StartTextMissing {
                hook,
                reason: "its text did not fit next to the other files".to_owned(),
            },
            Ok(file) => {
                room -= file.content.len();
                files.push(file);
                TaskEventKind::StartTextAdded { hook }
            }
            Err(reason) => TaskEventKind::StartTextMissing { hook, reason },
        };
        queries::append_event(tx, session.task_id, now, kind)?;
    }
    let files = attachments::check_task_files(files)?;
    let added = attachments::describe(&files)?;
    let message = insert_crew_message_with_in_tx(tx, session, opening.content, &added, now)?;
    attachments::insert_files(tx, message.id, &added, &files, now)?;
    attachments::link_to_task(tx, session.task_id, &added)
}

fn insert_crew_message_in_tx(
    tx: &Transaction<'_>,
    session: &AgentSession,
    content: MessageContent,
    now: i64,
) -> Result<InboxMessage> {
    insert_crew_message_with_in_tx(tx, session, content, &[], now)
}

fn insert_crew_message_with_in_tx(
    tx: &Transaction<'_>,
    session: &AgentSession,
    content: MessageContent,
    added: &[Attachment],
    now: i64,
) -> Result<InboxMessage> {
    let mut attached = attachments::resolve(tx, &content.attachments)?;
    attachments::add_to_task(tx, session.task_id, &attached)?;
    attached.extend_from_slice(added);
    queries::insert_inbox_message(
        tx,
        &InboxRecipient::CrewSession {
            session_id: session.id,
        },
        InboxMessageBody::UserText {
            text: content.text,
            attachments: attached,
        },
        now,
    )
}

fn insert_assistant_action_in_tx(
    tx: &Transaction<'_>,
    action: Option<&AssistantAction>,
    task_id: TaskId,
    now: i64,
) -> Result<()> {
    let Some(action) = action else {
        return Ok(());
    };
    if action.task_id != task_id {
        return Err(Error::Invalid(format!(
            "assistant action task {} does not match write task {task_id}",
            action.task_id
        )));
    }
    queries::insert_assistant_action(tx, action, now)
}

fn require_live_session(tx: &Transaction<'_>, session_id: AgentSessionId) -> Result<AgentSession> {
    let session = queries::require_agent_session(tx, session_id)?;
    if session.state == SessionState::Closed {
        return Err(Error::Invalid(format!("session {session_id} is closed")));
    }
    Ok(session)
}

fn acknowledge_inbox_message_in_tx(
    tx: &Transaction<'_>,
    message_id: InboxMessageId,
    now: i64,
) -> Result<InboxMessage> {
    let mut message = queries::require_inbox_message(tx, message_id)?;
    if message.acknowledged_at_ms.is_none() {
        tx.execute(
            "UPDATE inbox_messages SET acknowledged_at_ms = ?1 WHERE id = ?2",
            params![now, message_id.to_string()],
        )?;
        message.acknowledged_at_ms = Some(now);
    }
    Ok(message)
}

fn validate_recipient(tx: &Transaction<'_>, recipient: &InboxRecipient) -> Result<()> {
    if let InboxRecipient::CrewSession { session_id } = recipient {
        queries::require_agent_session(tx, *session_id)?;
    }
    Ok(())
}

fn holds_waiting(tx: &Transaction<'_>, task: &Task, to: TaskState) -> Result<bool> {
    Ok(task.state == TaskState::Waiting
        && matches!(to, TaskState::Running | TaskState::Queued)
        && !queries::open_decisions(tx, task.id)?.is_empty())
}

fn card_resumes_on_resolve(conn: &Connection, card_id: CardId) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT resume_on_resolve FROM cards WHERE id = ?1",
        [card_id.to_string()],
        |row| row.get::<_, bool>(0),
    )?)
}

pub(crate) fn resume_when_clear(tx: &Transaction<'_>, task_id: TaskId, now: i64) -> Result<()> {
    let task = queries::require_task(tx, task_id)?;
    if task.state != TaskState::Waiting || !queries::open_decisions(tx, task_id)?.is_empty() {
        return Ok(());
    }
    let before = queries::state_before_waiting(tx, task_id)?;
    let resumed = if before == TaskState::Queued
        && queries::sessions(tx, task_id)?
            .iter()
            .all(|session| session.state == SessionState::Closed)
    {
        TaskState::Queued
    } else {
        TaskState::Running
    };
    transition_task_in_tx(tx, task_id, resumed, None, now)?;
    Ok(())
}

fn record_started_model(
    tx: &Transaction<'_>,
    session: &AgentSession,
    reported: Option<&str>,
) -> Result<()> {
    if !crewdeck_types::reports_model_each_turn(session.agent) {
        tx.execute(
            "INSERT OR IGNORE INTO session_models (session_id, model)
             SELECT id, resolved_model FROM agent_sessions
             WHERE id = ?1 AND resolved_model IS NOT NULL",
            [session.id.to_string()],
        )?;
    }
    tx.execute(
        "UPDATE agent_sessions
         SET resolved_model = CASE WHEN ?1 THEN COALESCE(resolved_model, ?2) ELSE ?2 END
         WHERE id = ?3",
        params![
            crewdeck_types::reports_model_each_turn(session.agent),
            reported,
            session.id.to_string()
        ],
    )?;
    Ok(())
}

fn require_review_builder_model(
    tx: &Transaction<'_>,
    task_id: TaskId,
    request: &ReviewRequest,
) -> Result<()> {
    let (sessions, identities) = crate::batches::review_builders(tx, task_id, &request.head)?;
    let found = crewdeck_types::builder_model_identity(&sessions, &identities);
    if !found.is_some_and(|found| found.known() == request.builder_model.as_deref()) {
        return Err(Error::Invalid(
            "review could not run because the builder model identity could not be verified"
                .to_owned(),
        ));
    }
    if crewdeck_types::built_with_model(&sessions, &identities, &request.reviewer_model) {
        return Err(Error::Invalid(
            "review could not run: no different model available".to_owned(),
        ));
    }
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

const KEY_TEXT_LIMIT: usize = 64;

fn key_text(what: &str, value: String) -> Result<String> {
    let value = required(what, value)?.trim().to_owned();
    if value.len() > KEY_TEXT_LIMIT || !value.chars().all(|c| c.is_ascii_graphic()) {
        return Err(Error::Invalid(format!(
            "{what} must be at most {KEY_TEXT_LIMIT} visible ASCII characters"
        )));
    }
    Ok(value)
}

fn key_command(value: String) -> Result<String> {
    key_text("command id", value)
}

fn key_chord(value: String) -> Result<String> {
    key_text("key", value)
}

fn require_limited_agent(seat: &str, agent: AgentKind) -> Result<()> {
    if crewdeck_types::can_run_limited(agent) {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "the {seat} must be devin or claude; {agent} cannot turn off its own tools"
        )))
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
