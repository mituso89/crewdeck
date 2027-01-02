use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::{CloudReloadAnswer, CrewSupervisor, SpawnRequest, error_chain};
use crewdeck_forge::Tickets;
use crewdeck_git::Git;
use crewdeck_mcp::{
    AssistantBackend, AssistantCall, AssistantToolError, DirectionScope, SettleOutcome, TicketCall,
};
use crewdeck_store::{AssistantAction, MessageContent, Reader, Store};
use crewdeck_types::{
    AgentSession, AgentSessionId, AttachmentId, CardId, CareLevel, InboxMessageId, Keys, Project,
    ProjectId, SavedStart, SessionState, Task, TaskEvent, TaskId, TaskState, TicketWriteId,
    TicketWriteResult, WorkerLocation, moved_here, saved_start, unsettled_move,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::directions;
use crate::finish::{
    ChecksOutcome, FailedChecks, LocalFinish, LocalMergeAnswer, OvertakenTask, PassedChecks,
    PrepareLocalMerge, dirty_file_list, pushed,
};
use crate::keyed_task::task_json;
use crate::on_heap;
use crate::prompt::{
    ENDED_GUIDANCE, PULL_REQUEST_GUIDANCE, SECOND_TARGET_GUIDANCE, attachment_list, crewmate_brief,
    failed_checks_guidance, overtaken_guidance, second_reviewer_brief, untested_guidance,
    with_tester_guidance,
};
use crate::pull_request::{
    BatchPress, Look, PreparePullRequest, PullRequestAnswer, PullRequestFinish, SecondReview,
    has_pull_request,
};
use crate::review::{GateOutcome, ReviewGate, ReviewSubject};
use crate::seat::{Stop, stop_requested};
use crate::tickets;

const ATTACHMENT_READ_CHARS: usize = 8_000;

#[derive(Debug, Clone)]
pub(crate) struct CurrentTurn {
    pub(crate) message_id: InboxMessageId,
    pub(crate) project_id: Option<ProjectId>,
    pub(crate) actions: Vec<TurnAction>,
    pub(crate) kept_directions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnAction {
    pub(crate) task_id: TaskId,
    pub(crate) kind: ActionKind,
    pub(crate) confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum ActionKind {
    CreatedTask {
        title: String,
    },
    SpawnedCrewmate,
    SteeredCrewmate {
        text: String,
    },
    InterruptedCrewmate,
    RecoveredCrewmate,
    PostedCard {
        title: String,
    },
    SettledTask {
        state: TaskState,
    },
    WaitingOnLocalMerge,
    WaitingOnPullRequest,
    WaitingForTester,
    AskedAboutUntestedWork,
    WaitedForReview {
        started: bool,
    },
    WaitedForChecks {
        started: bool,
    },
    ShowedFailedChecks,
    LinkedTicket {
        ticket: u64,
    },
    CommentedOnTicket {
        write: TicketWriteId,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<TicketWriteResult>,
    },
}

pub(crate) enum ChecksNews {
    Handled,
    RunningAgain,
    Passed,
    Failed(Box<FailedChecks>),
    Unknown { reason: String },
}

pub(crate) fn changed_tasks(actions: &[TurnAction]) -> Vec<TaskId> {
    let mut tasks = Vec::new();
    for action in actions {
        if !tasks.contains(&action.task_id) {
            tasks.push(action.task_id);
        }
    }
    tasks
}

const PULL_REQUEST_WAIT: &str = "pullRequest";
const CHECKS_WAIT: &str = "checks";

pub(crate) type CurrentTurnSlot = Arc<Mutex<Option<CurrentTurn>>>;

pub(crate) fn current_turn_slot() -> CurrentTurnSlot {
    Arc::new(Mutex::new(None))
}

pub(crate) struct Backend<C: AgentRuntime> {
    store: Arc<Store>,
    crew: CrewSupervisor<C>,
    crew_mode: Option<String>,
    current_turn: CurrentTurnSlot,
    pull_requests: PullRequestFinish<C>,
    tickets: Tickets,
    batches: tokio::sync::Mutex<()>,
}

impl<C> Backend<C>
where
    C: AgentRuntime,
{
    pub(crate) fn new(
        store: Arc<Store>,
        crew: CrewSupervisor<C>,
        crew_mode: Option<String>,
        current_turn: CurrentTurnSlot,
        gh_search_path: Option<std::ffi::OsString>,
        keys: Keys,
    ) -> Self {
        Self {
            tickets: Tickets::new(Arc::clone(&store), keys.clone()),
            pull_requests: PullRequestFinish::new(
                Arc::clone(&store),
                crew.clone(),
                gh_search_path,
                keys,
            ),
            store,
            crew,
            crew_mode,
            current_turn,
            batches: tokio::sync::Mutex::new(()),
        }
    }
}

impl<C> AssistantBackend for Backend<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    fn call(
        &self,
        call: AssistantCall,
    ) -> Pin<Box<dyn Future<Output = Result<Value, AssistantToolError>> + Send + '_>> {
        Box::pin(async move { self.dispatch(call).await })
    }
}

impl<C> Backend<C>
where
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    async fn dispatch(&self, call: AssistantCall) -> Result<Value, AssistantToolError> {
        let action = match &call {
            AssistantCall::SpawnCrewmate { task_id, .. } => {
                Some((*task_id, ActionKind::SpawnedCrewmate))
            }
            AssistantCall::SteerCrewmate { task_id, text, .. } => {
                Some((*task_id, ActionKind::SteeredCrewmate { text: text.clone() }))
            }
            AssistantCall::InterruptCrewmate { task_id } => {
                Some((*task_id, ActionKind::InterruptedCrewmate))
            }
            AssistantCall::RecoverCrewmate { task_id } => {
                Some((*task_id, ActionKind::RecoveredCrewmate))
            }
            AssistantCall::PostCard { task_id, title, .. } => Some((
                *task_id,
                ActionKind::PostedCard {
                    title: title.clone(),
                },
            )),
            AssistantCall::SettleTask { .. }
            | AssistantCall::CreateTask { .. }
            | AssistantCall::SaveDirection { .. }
            | AssistantCall::ReadAttachment { .. }
            | AssistantCall::ReadState { .. }
            | AssistantCall::Ticket(_) => None,
        };
        let settle = match &call {
            AssistantCall::SettleTask {
                task_id, outcome, ..
            } => Some((*task_id, TaskState::from(*outcome))),
            _ => None,
        };
        let result = self.run(call).await;
        if let Ok(value) = &result {
            if let Some((task_id, kind)) = action {
                let kind = match kind {
                    ActionKind::SpawnedCrewmate
                        if value.get("alreadyRunning").and_then(Value::as_bool) == Some(true) =>
                    {
                        None
                    }
                    ActionKind::SteeredCrewmate { .. }
                        if value.get("alreadyQueued").and_then(Value::as_bool) == Some(true) =>
                    {
                        None
                    }
                    kind => Some(kind),
                };
                if let Some(kind) = kind {
                    self.record(TurnAction {
                        task_id,
                        kind,
                        confirmed: true,
                    });
                }
            }
            if let Some((task_id, state)) = settle {
                let kind = if value.get("waitingFor").and_then(Value::as_str) == Some("review") {
                    Some(ActionKind::WaitedForReview {
                        started: value.get("started").and_then(Value::as_bool) == Some(true),
                    })
                } else if value.get("waitingFor").and_then(Value::as_str) == Some(CHECKS_WAIT) {
                    Some(if value.get("checksFailed").is_some() {
                        ActionKind::ShowedFailedChecks
                    } else {
                        ActionKind::WaitedForChecks {
                            started: value.get("started").and_then(Value::as_bool) == Some(true),
                        }
                    })
                } else if value.get("testerCard").is_some() {
                    Some(ActionKind::WaitingForTester)
                } else if value.get("untestedCard").is_some() {
                    Some(ActionKind::AskedAboutUntestedWork)
                } else if value.get("waitingFor").and_then(Value::as_str) == Some(PULL_REQUEST_WAIT)
                {
                    Some(ActionKind::WaitingOnPullRequest)
                } else if value.get("waitingFor").is_some() {
                    Some(ActionKind::WaitingOnLocalMerge)
                } else if value.get("finishedByLocalMerge").and_then(Value::as_bool) == Some(true)
                    || value.get("finishedByPullRequest").and_then(Value::as_bool) == Some(true)
                    || value.get("alreadySettled").and_then(Value::as_bool) == Some(true)
                {
                    None
                } else {
                    Some(ActionKind::SettledTask { state })
                };
                if let Some(kind) = kind {
                    self.record(TurnAction {
                        task_id,
                        kind,
                        confirmed: true,
                    });
                }
            }
        }
        result
    }

    fn record(&self, action: TurnAction) {
        if let Some(turn) = lock(&self.current_turn).as_mut()
            && !turn.actions.contains(&action)
        {
            turn.actions.push(action);
        }
    }

    fn journal_action(&self, task_id: TaskId, kind: &ActionKind) -> Option<AssistantAction> {
        self.journal_action_with_confirmation(task_id, kind, true)
    }

    fn journal_action_with_confirmation(
        &self,
        task_id: TaskId,
        kind: &ActionKind,
        confirmed: bool,
    ) -> Option<AssistantAction> {
        let turn = lock(&self.current_turn);
        let message_id = turn.as_ref()?.message_id;
        serde_json::to_value(kind)
            .ok()
            .map(|action| AssistantAction {
                message_id,
                task_id,
                action,
                confirmed,
            })
    }

    async fn journal_standalone(
        &self,
        task_id: TaskId,
        kind: &ActionKind,
    ) -> Result<(), AssistantToolError> {
        self.journal_standalone_with_confirmation(task_id, kind, true)
            .await
    }

    async fn journal_standalone_with_confirmation(
        &self,
        task_id: TaskId,
        kind: &ActionKind,
        confirmed: bool,
    ) -> Result<(), AssistantToolError> {
        if let Some(action) = self.journal_action_with_confirmation(task_id, kind, confirmed) {
            self.store
                .writer()
                .record_assistant_action(action)
                .await
                .map_err(map_store_error)?;
        }
        Ok(())
    }

    async fn run(&self, call: AssistantCall) -> Result<Value, AssistantToolError> {
        match call {
            AssistantCall::CreateTask {
                project_id,
                title,
                brief,
                attachments,
            } => {
                self.create_task(project_id, title, brief, attachments)
                    .await
            }
            AssistantCall::SpawnCrewmate {
                task_id,
                prompt,
                base,
                attachments,
            } => on_heap(|| self.spawn_crewmate(task_id, prompt, base, attachments)).await,
            AssistantCall::SteerCrewmate {
                task_id,
                text,
                attachments,
            } => self.steer_crewmate(task_id, text, attachments).await,
            AssistantCall::InterruptCrewmate { task_id } => self.interrupt_crewmate(task_id).await,
            AssistantCall::RecoverCrewmate { task_id } => {
                on_heap(|| self.recover_crewmate(task_id)).await
            }
            AssistantCall::ReadState { task_id } => self.read_state(task_id).await,
            AssistantCall::ReadAttachment {
                attachment_id,
                offset,
            } => self.read_attachment(attachment_id, offset).await,
            AssistantCall::PostCard {
                task_id,
                title,
                body_html,
                shape,
            } => self.post_card(task_id, title, body_html, shape).await,
            AssistantCall::SettleTask {
                task_id,
                outcome,
                reason,
            } => on_heap(|| self.settle_task(task_id, outcome, reason)).await,
            AssistantCall::SaveDirection { scope, text } => self.save_direction(scope, &text).await,
            AssistantCall::Ticket(call) => on_heap(|| self.ticket(call)).await,
        }
    }

    async fn ticket(&self, call: TicketCall) -> Result<Value, AssistantToolError> {
        let turn = {
            let current = lock(&self.current_turn);
            tickets::Turn {
                message_id: current.as_ref().map(|turn| turn.message_id),
                project_id: current.as_ref().and_then(|turn| turn.project_id),
            }
        };
        let done = tickets::call(&self.tickets, call, &turn, |task_id, kind| {
            self.journal_action(task_id, kind)
        })
        .await?;
        if let Some(action) = done.action {
            self.record(action);
        }
        done.result
    }

    pub(crate) async fn answer_ticket_card(&self, card_id: CardId) -> Option<String> {
        on_heap(|| tickets::answer(&self.tickets, card_id)).await
    }

    async fn save_direction(
        &self,
        scope: DirectionScope,
        text: &str,
    ) -> Result<Value, AssistantToolError> {
        let message_id = lock(&self.current_turn)
            .as_ref()
            .map(|turn| turn.message_id);
        let kept = directions::keep(&self.store, message_id, scope, text).await?;
        if let Some(turn) = lock(&self.current_turn).as_mut()
            && !turn.kept_directions.contains(&kept.reply)
        {
            turn.kept_directions.push(kept.reply);
        }
        Ok(kept.result)
    }

    async fn create_task(
        &self,
        project_id: Option<ProjectId>,
        title: String,
        brief: String,
        attachments: Option<Vec<AttachmentId>>,
    ) -> Result<Value, AssistantToolError> {
        self.require_stored(attachments.as_deref()).await?;
        let current = lock(&self.current_turn).clone();
        let projects = read_store(&self.store, |reader| reader.projects()).await?;
        let project_id =
            match project_id.or_else(|| current.as_ref().and_then(|turn| turn.project_id)) {
                Some(project_id) => project_id,
                None if projects.len() == 1 => projects[0].id,
                None => {
                    return Err(AssistantToolError::Refused(
                        "projectId is required".to_owned(),
                    ));
                }
            };
        let (task, created) = if let Some(turn) = current {
            self.store
                .writer()
                .create_task_from_message(project_id, title, brief, turn.message_id, attachments)
                .await
                .map_err(map_store_error)?
        } else {
            (
                self.store
                    .writer()
                    .create_task(project_id, title, brief)
                    .await
                    .map_err(map_store_error)?,
                true,
            )
        };
        self.record(TurnAction {
            task_id: task.id,
            kind: ActionKind::CreatedTask {
                title: task.title.clone(),
            },
            confirmed: true,
        });
        let project =
            read_store(&self.store, move |reader| reader.project(task.project_id)).await?;
        Ok(json!({"task": task_json(&task, project.as_ref()), "created": created}))
    }

    async fn spawn_crewmate(
        &self,
        task_id: TaskId,
        prompt: String,
        base: Option<String>,
        attachments: Option<Vec<AttachmentId>>,
    ) -> Result<Value, AssistantToolError> {
        self.require_stored(attachments.as_deref()).await?;
        let (task, project, sessions) = self.task_project_sessions(task_id).await?;
        if is_finished(task.state) {
            return Err(AssistantToolError::Refused(format!(
                "task {task_id} is already {}; it cannot get a crewmate",
                task.state
            )));
        }
        if let Some(session) = open_session(&sessions) {
            if session.state == SessionState::Active {
                return Ok(json!({"session": session, "alreadyRunning": true}));
            }
            return Err(AssistantToolError::Refused(
                "the crewmate on this task stopped; use recover_crewmate".to_owned(),
            ));
        }
        let events = read_store(&self.store, move |reader| reader.events(task_id)).await?;
        let saved = saved_start(&events);
        let base = base.map(crewdeck_git::shared_name);
        let base = match (saved, base) {
            (Some(saved), Some(base)) if base != saved.base => {
                return Err(AssistantToolError::Refused(format!(
                    "task {task_id} starts from saved work and lands on `{}`, so it cannot use `{base}`; leave base out",
                    saved.base
                )));
            }
            (Some(saved), _) => saved.base.clone(),
            (None, Some(base)) => base,
            (None, None) => Git::new(project.repo_path.clone(), "")
                .current_branch()
                .await
                .map_err(|error| AssistantToolError::Refused(error_chain(&error)))?,
        };
        let (_, worker_location) = project.next_builder(&sessions, saved);
        let attachments = match attachments {
            Some(attachments) => attachments,
            None => self.default_attachments(task_id, None).await?,
        };
        let chosen = attachments.clone();
        read_store(&self.store, move |reader| {
            reader.check_task_room(task_id, &chosen)
        })
        .await?;
        let named_here = match saved {
            Some(saved) => Some(SavedStart {
                base: self.local_base(project.id, &saved.base).await?,
                ..saved.clone()
            }),
            None => None,
        };
        let assistant_action = self.journal_action(task_id, &ActionKind::SpawnedCrewmate);
        let session = self
            .crew
            .spawn_with_action(
                SpawnRequest {
                    task_id,
                    base,
                    mode: self.crew_mode.clone(),
                    prompt: crewmate_brief(
                        &task,
                        worker_location,
                        named_here.as_ref(),
                        moved_here(&events),
                        &prompt,
                    ),
                    attachments,
                },
                assistant_action,
            )
            .await
            .map_err(map_crew_error)?;
        Ok(json!({
            "session": session,
            "alreadyRunning": false,
            "filesNotSent": self.files_not_sent(task_id).await,
        }))
    }

    async fn steer_crewmate(
        &self,
        task_id: TaskId,
        text: String,
        attachments: Option<Vec<AttachmentId>>,
    ) -> Result<Value, AssistantToolError> {
        self.require_stored(attachments.as_deref()).await?;
        let session = self.required_open_session(task_id).await?;
        let attachments = match attachments {
            Some(attachments) => attachments,
            None => self.default_attachments(task_id, Some(session.id)).await?,
        };
        let assistant_action =
            self.journal_action(task_id, &ActionKind::SteeredCrewmate { text: text.clone() });
        let message = self
            .crew
            .steer_with_action(
                session.id,
                MessageContent { text, attachments },
                assistant_action,
            )
            .await
            .map_err(map_crew_error)?;
        Ok(json!({
            "message": message,
            "filesNotSent": self.files_not_sent(task_id).await,
        }))
    }

    async fn files_not_sent(&self, task_id: TaskId) -> Value {
        let found = read_store(&self.store, move |reader| {
            let sent = reader.sent_task_attachments(task_id)?;
            let mut files = reader.task_attachments(task_id)?;
            files.retain(|file| !sent.contains(&file.id));
            Ok(files)
        })
        .await;
        match found {
            Ok(files) => json!(files),
            Err(error) => {
                tracing::warn!(?error, %task_id, "the files a crewmate did not get could not be read");
                Value::Null
            }
        }
    }

    async fn require_stored(
        &self,
        attachments: Option<&[AttachmentId]>,
    ) -> Result<(), AssistantToolError> {
        let Some(ids) = attachments.filter(|ids| !ids.is_empty()) else {
            return Ok(());
        };
        let ids = ids.to_vec();
        read_store(&self.store, move |reader| reader.stored_attachments(&ids)).await?;
        Ok(())
    }

    async fn default_attachments(
        &self,
        task_id: TaskId,
        session_id: Option<AgentSessionId>,
    ) -> Result<Vec<AttachmentId>, AssistantToolError> {
        let message_id = lock(&self.current_turn)
            .as_ref()
            .map(|turn| turn.message_id);
        let (own, unchosen) = read_store(&self.store, move |reader| {
            let mut own = reader.task_attachments(task_id)?;
            let mut unchosen = Vec::new();
            if let Some(message_id) = message_id
                && reader.task_is_older(task_id, message_id)?
            {
                unchosen = reader.message_attachments(message_id)?;
                unchosen.retain(|file| !own.contains(file));
            }
            if let Some(session_id) = session_id {
                let sent = reader.sent_session_attachments(session_id)?;
                own.retain(|file| !sent.contains(&file.id));
            }
            Ok((own, unchosen))
        })
        .await?;
        if !unchosen.is_empty() {
            return Err(AssistantToolError::Refused(format!(
                "nothing was sent: the user's message has files that do not belong to task {task_id}, and crewdeck does not guess whether its crewmate needs them:\n{}Call again with attachments: pass the ids to send, or an empty list for none. A list replaces the default, so add the ids of any files of the task that the crewmate still needs.",
                attachment_list(&unchosen)
            )));
        }
        let own = own.into_iter().map(|file| file.id).collect::<Vec<_>>();
        self.require_stored(Some(&own)).await?;
        Ok(own)
    }

    async fn interrupt_crewmate(&self, task_id: TaskId) -> Result<Value, AssistantToolError> {
        let sessions = read_store(&self.store, move |reader| reader.sessions(task_id)).await?;
        if let Some(reviewer) = sessions.iter().find(|session| {
            session.role == crewdeck_types::SessionRole::Reviewer
                && session.state == SessionState::Active
        }) {
            let stopped = self
                .crew
                .stop_unfinished_review(
                    reviewer.id,
                    "the assistant interrupted the review; it was stopped without a verdict"
                        .to_owned(),
                    None,
                )
                .await
                .map_err(map_crew_error)?;
            if stopped {
                return Ok(json!({
                    "interrupted": true,
                    "reviewStopped": true,
                    "review": "stopped without a verdict; call settle_task with outcome done again for a fresh review"
                }));
            }
        }
        let session = open_session(&sessions).cloned().ok_or_else(|| {
            AssistantToolError::Refused(format!("task {task_id} has no crewmate session"))
        })?;
        self.journal_standalone_with_confirmation(task_id, &ActionKind::InterruptedCrewmate, false)
            .await?;
        self.crew
            .interrupt(session.id)
            .await
            .map_err(map_crew_error)?;
        crewdeck_types::crash_point("assistant.interrupt.before-confirm");
        self.journal_standalone(task_id, &ActionKind::InterruptedCrewmate)
            .await?;
        Ok(json!({"interrupted": true}))
    }

    async fn recover_crewmate(&self, task_id: TaskId) -> Result<Value, AssistantToolError> {
        let session = self.required_open_session(task_id).await?;
        self.journal_standalone_with_confirmation(task_id, &ActionKind::RecoveredCrewmate, false)
            .await?;
        let recovered = self
            .crew
            .recover(session.id)
            .await
            .map_err(map_crew_error)?;
        self.journal_standalone(task_id, &ActionKind::RecoveredCrewmate)
            .await?;
        Ok(json!({"session": recovered}))
    }

    async fn read_attachment(
        &self,
        id: AttachmentId,
        offset: usize,
    ) -> Result<Value, AssistantToolError> {
        let (attachment, content) = read_store(&self.store, move |reader| {
            let attachment = reader.stored_attachments(&[id])?.pop();
            Ok((attachment, reader.attachment_content(id)?))
        })
        .await?;
        let (Some(attachment), Some(content)) = (attachment, content) else {
            return Err(AssistantToolError::Refused(format!(
                "attachment {id} is no longer stored"
            )));
        };
        if attachment.media_type.is_picture() {
            return Err(AssistantToolError::Refused(format!(
                "\"{}\" is a picture, not text; the crewmate gets it from crewdeck",
                attachment.name
            )));
        }
        let text = String::from_utf8_lossy(&content);
        let total = text.chars().count();
        let part = text
            .chars()
            .skip(offset)
            .take(ATTACHMENT_READ_CHARS)
            .collect::<String>();
        let end = offset.saturating_add(ATTACHMENT_READ_CHARS);
        Ok(json!({
            "name": attachment.name,
            "text": part,
            "totalCharacters": total,
            "nextOffset": (end < total).then_some(end),
        }))
    }

    async fn read_state(&self, task_id: Option<TaskId>) -> Result<Value, AssistantToolError> {
        match task_id {
            Some(task_id) => {
                read_store(&self.store, move |reader| {
                    let task = require_task(reader, task_id)?;
                    let project = reader.project(task.project_id)?;
                    let cards = reader.cards_for_agents(task_id)?;
                    let events = reader.events(task_id)?;
                    let sessions = reader.sessions(task_id)?;
                    let first_event = events.len().saturating_sub(50);
                    Ok(json!({
                        "task": task_json(&task, project.as_ref()),
                        "cards": cards,
                        "events": events.into_iter().skip(first_event).collect::<Vec<_>>(),
                        "sessions": sessions,
                        "pullRequests": reader.task_pull_requests(task_id)?,
                        "attachments": reader.task_attachments(task_id)?,
                        "sentAttachments": reader.sent_task_attachments(task_id)?,
                        "ownTicket": reader.task_ticket(task_id)?.map(|own| own.ticket),
                    }))
                })
                .await
            }
            None => {
                read_store(&self.store, |reader| {
                    let projects = reader.projects()?;
                    let mut tasks = Vec::new();
                    for project in &projects {
                        for task in reader.tasks(project.id)? {
                            let session = reader.sessions(task.id)?.into_iter().find(|session| {
                                matches!(session.state, SessionState::Active | SessionState::Dead)
                            });
                            tasks.push(json!({
                                "task": task_json(&task, Some(project)),
                                "session": session,
                            }));
                        }
                    }
                    Ok(json!({
                        "projects": projects,
                        "tasks": tasks,
                        "directions": directions::current(reader)?,
                        "ticketSettings": reader.ticket_settings()?,
                    }))
                })
                .await
            }
        }
    }

    async fn post_card(
        &self,
        task_id: TaskId,
        title: String,
        body_html: String,
        shape: crewdeck_types::CardShape,
    ) -> Result<Value, AssistantToolError> {
        let assistant_action = self.journal_action(
            task_id,
            &ActionKind::PostedCard {
                title: title.clone(),
            },
        );
        let card = self
            .store
            .writer()
            .post_assistant_card_with_action(task_id, title, body_html, shape, assistant_action)
            .await
            .map_err(map_store_error)?;
        serde_json::to_value(card).map_err(|error| AssistantToolError::Internal(error.to_string()))
    }

    async fn settle_task(
        &self,
        task_id: TaskId,
        outcome: SettleOutcome,
        reason: String,
    ) -> Result<Value, AssistantToolError> {
        if outcome == SettleOutcome::Done {
            let _turn = self.batches.lock().await;
            if let Some(task) = self.local().finish_answered_batch(task_id).await? {
                let project =
                    read_store(&self.store, move |reader| reader.project(task.project_id)).await?;
                return Ok(json!({
                    "task": task_json(&task, project.as_ref()),
                    "finishedByLocalMerge": true,
                }));
            }
            if let Some(task) =
                on_heap(|| self.pull_requests.finish_answered_batch(task_id)).await?
            {
                let project =
                    read_store(&self.store, move |reader| reader.project(task.project_id)).await?;
                return Ok(json!({
                    "task": task_json(&task, project.as_ref()),
                    "finishedByPullRequest": true,
                }));
            }
        }
        let mut result = on_heap(|| self.settle_one(task_id, outcome, reason)).await;
        let news = on_heap(|| self.offer_batches(task_id, Look::AfterNews)).await;
        if let Ok(Value::Object(fields)) = &mut result
            && !news.is_empty()
        {
            fields.insert("landTogether".to_owned(), json!(news.join(" ")));
        }
        result
    }

    async fn offer_batches(&self, task_id: TaskId, look: Look) -> Vec<String> {
        match read_store(&self.store, move |reader| reader.task(task_id)).await {
            Ok(Some(task)) => self.offer_batches_of(task.project_id, look).await,
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::warn!(?error, %task_id, "offering finished tasks together failed");
                Vec::new()
            }
        }
    }

    async fn offer_batches_of(&self, project_id: ProjectId, look: Look) -> Vec<String> {
        let _turn = self.batches.lock().await;
        let local = self.local();
        let mut news = Vec::new();
        for offered in [
            on_heap(|| local.offer_batches(project_id)).await,
            on_heap(|| self.pull_requests.offer_batches(project_id, look)).await,
        ] {
            match offered {
                Ok(offered) => news.extend(offered),
                Err(error) => {
                    tracing::warn!(?error, %project_id, "offering finished tasks together failed");
                }
            }
        }
        news
    }

    pub(crate) async fn offer_reviewed_batch(&self, session_id: AgentSessionId, head: String) {
        let lead = read_store(&self.store, move |reader| {
            let Some(session) = reader.session(session_id)? else {
                return Ok(None);
            };
            let batch = reader.merge_batch_led_by(session.task_id, &head)?;
            Ok(batch.map(|_| session.task_id))
        })
        .await;
        match lead {
            Ok(Some(lead)) => {
                self.offer_batches(lead, Look::AfterReview).await;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(?error, %session_id, "finding the tasks of a combined review failed");
            }
        }
    }

    fn local(&self) -> LocalFinish<C> {
        LocalFinish::new(Arc::clone(&self.store), self.crew.clone())
    }

    async fn settle_one(
        &self,
        task_id: TaskId,
        outcome: SettleOutcome,
        reason: String,
    ) -> Result<Value, AssistantToolError> {
        if outcome == SettleOutcome::Done {
            if let Some(resumed) = on_heap(|| self.resume_discard(task_id)).await? {
                return Ok(resumed);
            }
            self.fetch_cloud_work(task_id).await?;
        }
        let (task, project, sessions, model_identities, events) =
            read_store(&self.store, move |reader| {
                let task = require_task(reader, task_id)?;
                let project = require_project(reader, task.project_id)?;
                let sessions = reader.sessions(task_id)?;
                let model_identities = reader.session_model_identities(task_id)?;
                let events = reader.events(task_id)?;
                Ok((task, project, sessions, model_identities, events))
            })
            .await?;
        if unsettled_move(&events).is_some() {
            return Err(AssistantToolError::Refused(
                crewdeck_store::Error::TaskMoving(task_id).to_string(),
            ));
        }
        let to = TaskState::from(outcome);
        let settling_done = outcome == SettleOutcome::Done && !is_finished(task.state);
        let verify_reviewed_head = settling_done && project.care == CareLevel::Default;
        let gate = ReviewGate::new(
            &self.crew,
            &self.store,
            &project,
            &sessions,
            &events,
            &model_identities,
        );
        let mut passed = PassedChecks::default();
        if settling_done {
            let local = self.local();
            let has_checks = local
                .has_required_checks(&local.state(task_id).await?)
                .await?;
            if has_checks
                && let Some(ended) = on_heap(|| self.settle_ended(task_id, &project)).await?
            {
                return Ok(ended);
            }
            match on_heap(|| self.wait_for_checks(&task, &project)).await? {
                Ok(checks) => passed = checks,
                Err(waiting) => return Ok(waiting),
            }
        }
        if verify_reviewed_head {
            match on_heap(|| gate.before_done(&task, &passed)).await? {
                GateOutcome::Pass => {}
                GateOutcome::Waiting(value) => return Ok(value),
            }
        }
        if is_finished(task.state) && task.state != to {
            return Err(AssistantToolError::Refused(format!(
                "task {task_id} is already {}; it cannot settle as {to}",
                task.state
            )));
        }
        let through_running = task.state == TaskState::Waiting
            && !task.state.can_transition_to(to)
            && TaskState::Running.can_transition_to(to);
        if !is_finished(task.state) && !through_running && !task.state.can_transition_to(to) {
            return Err(AssistantToolError::Refused(format!(
                "task {task_id} is {} and cannot become {to}; cancel it instead",
                task.state
            )));
        }
        if settling_done
            && let Some(result) = on_heap(|| self.offer_pull_request(task_id, &project)).await?
        {
            return Ok(result);
        }
        if settling_done {
            let finish = LocalFinish::new(Arc::clone(&self.store), self.crew.clone());
            let merge_action = self.journal_action(task_id, &ActionKind::WaitingOnLocalMerge);
            match on_heap(|| finish.prepare_done(task_id, merge_action)).await? {
                PrepareLocalMerge::Ready => {}
                PrepareLocalMerge::Waiting {
                    task,
                    card,
                    posted,
                    rebase_onto,
                } => {
                    if !posted {
                        self.journal_standalone(task_id, &ActionKind::WaitingOnLocalMerge)
                            .await?;
                    }
                    let mut result = json!({
                        "task": task_json(&task, Some(&project)),
                        "localMergeCard": card,
                        "waitingFor": "localMerge",
                        "posted": posted,
                    });
                    if let Some(base) = rebase_onto {
                        let how = if works_in_cloud(&project, &sessions, &events) {
                            self.cloud_rebase_steps(&project, task_id).await?
                        } else {
                            let target = self.local_base(project.id, &base).await?;
                            format!(
                                "have the crewmate rebase its task branch onto the current target branch `{target}` in its own worktree, then call settle_task with outcome done again"
                            )
                        };
                        result["rebaseNeeded"] = json!(format!(
                            "the task branch is not a fast-forward onto the target branch, so the merge card offers Discard only; {how}"
                        ));
                    }
                    return Ok(result);
                }
                PrepareLocalMerge::Finished { task, overtaken } => {
                    let mut result = json!({
                        "task": task_json(&task, Some(&project)),
                        "finishedByLocalMerge": true,
                    });
                    if !overtaken.is_empty() {
                        result["overtakenTasks"] = json!(overtaken_guidance(&overtaken));
                    }
                    return Ok(result);
                }
                PrepareLocalMerge::DirtyWorktree { files } => {
                    return Err(AssistantToolError::Refused(format!(
                        "the task worktree has uncommitted changes: {}; ask the crewmate to commit or remove them before settling",
                        dirty_file_list(&files)
                    )));
                }
            }
        }
        let open = sessions
            .iter()
            .filter(|session| matches!(session.state, SessionState::Active | SessionState::Dead))
            .map(|session| session.id)
            .collect::<Vec<_>>();
        let mut session_closed = false;
        for session_id in open {
            self.crew.close(session_id).await.map_err(map_crew_error)?;
            session_closed = true;
        }
        if settling_done && session_closed {
            self.fetch_cloud_work(task_id).await?;
        }
        if verify_reviewed_head {
            match on_heap(|| gate.before_done(&task, &passed)).await? {
                GateOutcome::Pass => {}
                GateOutcome::Waiting(value) => return Ok(value),
            }
        }
        let cleanup = if settling_done {
            Some(
                LocalFinish::new(Arc::clone(&self.store), self.crew.clone())
                    .cleanup_landed(task_id)
                    .await?,
            )
        } else {
            None
        };
        if task.state != to || session_closed {
            let receipt_title = format!("{}: {}", receipt_kind(outcome), task.title);
            let receipt_body = format!("<p>{}</p>", escape_html(&reason));
            let (settled, receipt) = self
                .store
                .writer()
                .settle_task_with_action(
                    task_id,
                    to,
                    reason,
                    receipt_title,
                    receipt_body,
                    self.journal_action(task_id, &ActionKind::SettledTask { state: to }),
                )
                .await
                .map_err(map_store_error)?;
            let mut result =
                json!({"task": task_json(&settled, Some(&project)), "receipt": receipt});
            if cleanup.is_some_and(|cleanup| cleanup.worktree_kept_for_ignored_files) {
                result["localMergeNotice"] = json!(
                    "the task is landed; its folder was kept because it holds ignored files the user may want"
                );
            }
            Ok(result)
        } else {
            Ok(json!({"task": task_json(&task, Some(&project)), "alreadySettled": true}))
        }
    }

    async fn wait_for_checks(
        &self,
        task: &Task,
        project: &Project,
    ) -> Result<Result<PassedChecks, Value>, AssistantToolError> {
        let action = self.journal_action(task.id, &ActionKind::ShowedFailedChecks);
        let outcome = self.local().checks_before_done(task.id, action).await?;
        self.checks_result(task, project, outcome).await
    }

    async fn checks_result(
        &self,
        task: &Task,
        project: &Project,
        outcome: ChecksOutcome,
    ) -> Result<Result<PassedChecks, Value>, AssistantToolError> {
        Ok(match outcome {
            ChecksOutcome::Pass(passed) => Ok(passed),
            ChecksOutcome::Waiting { started, commands } => Err(json!({
                "task": task_json(task, Some(project)),
                "waitingFor": CHECKS_WAIT,
                "started": started,
                "commands": commands,
            })),
            ChecksOutcome::Failed(failed) => {
                if !failed.posted {
                    self.journal_standalone(task.id, &ActionKind::ShowedFailedChecks)
                        .await?;
                }
                Err(json!({
                    "task": task_json(task, Some(project)),
                    "waitingFor": CHECKS_WAIT,
                    "checksFailed": failed_checks_guidance(&failed),
                    "posted": failed.posted,
                }))
            }
        })
    }

    pub(crate) async fn checks_ended(&self, task_id: TaskId, head: String) -> ChecksNews {
        let ended = async {
            let asked = head.clone();
            let of_batch = read_store(&self.store, move |reader| {
                reader.merge_batch_led_by(task_id, &asked)
            })
            .await?;
            if of_batch.is_some() {
                self.offer_batches(task_id, Look::AfterNews).await;
                return Ok(ChecksNews::Handled);
            }
            let ended = on_heap(|| self.pull_requests.settle_ended(task_id, None)).await?;
            if ended.is_some() {
                return Ok(ChecksNews::Handled);
            }
            if let Some(news) =
                on_heap(|| self.pull_requests.second_checks_ended(task_id, &head)).await?
            {
                return Ok(news);
            }
            let local = self.local();
            let outcome = on_heap(|| local.checks_ended(task_id)).await?;
            let state = local.state(task_id).await?;
            let on_card = has_pull_request(&state.events)
                && !is_finished(state.task.state)
                && on_heap(|| self.pull_requests.show_checks(task_id)).await?;
            self.offer_batches(task_id, Look::AfterNews).await;
            Ok::<_, AssistantToolError>(match outcome {
                None | Some(ChecksOutcome::Waiting { .. }) => ChecksNews::Handled,
                Some(ChecksOutcome::Pass(passed))
                    if on_card && pushed(&state.events, passed.head()) =>
                {
                    ChecksNews::Handled
                }
                Some(ChecksOutcome::Pass(_)) => ChecksNews::Passed,
                Some(ChecksOutcome::Failed(failed)) => ChecksNews::Failed(failed),
            })
        };
        match ended.await {
            Ok(news) => news,
            Err(AssistantToolError::Refused(reason) | AssistantToolError::Internal(reason)) => {
                ChecksNews::Unknown { reason }
            }
        }
    }

    pub(crate) async fn run_checks(&self, stop: tokio::sync::watch::Receiver<Stop>) {
        let worktrees_dir = self.crew.worktrees_dir().to_path_buf();
        crate::checks::run_waiting_checks(Arc::clone(&self.store), worktrees_dir, stop).await;
    }

    async fn resume_discard(&self, task_id: TaskId) -> Result<Option<Value>, AssistantToolError> {
        let Some(prepared) = self.pull_requests.resume_discard(task_id).await? else {
            return Ok(None);
        };
        let project = read_store(&self.store, move |reader| {
            require_project(reader, require_task(reader, task_id)?.project_id)
        })
        .await?;
        self.pull_request_result(task_id, &project, prepared).await
    }

    async fn settle_ended(
        &self,
        task_id: TaskId,
        project: &Project,
    ) -> Result<Option<Value>, AssistantToolError> {
        let action = self.journal_action(task_id, &ActionKind::WaitingOnPullRequest);
        let Some(ended) = self.pull_requests.settle_ended(task_id, action).await? else {
            return Ok(None);
        };
        self.pull_request_result(task_id, project, ended).await
    }

    async fn offer_pull_request(
        &self,
        task_id: TaskId,
        project: &Project,
    ) -> Result<Option<Value>, AssistantToolError> {
        let action = self.journal_action(task_id, &ActionKind::WaitingOnPullRequest);
        let prepared = self.pull_requests.prepare_done(task_id, action).await?;
        self.pull_request_result(task_id, project, prepared).await
    }

    async fn pull_request_result(
        &self,
        task_id: TaskId,
        project: &Project,
        prepared: PreparePullRequest,
    ) -> Result<Option<Value>, AssistantToolError> {
        let kind = ActionKind::WaitingOnPullRequest;
        match prepared {
            PreparePullRequest::NotUsed => Ok(None),
            PreparePullRequest::Waiting {
                task,
                card,
                posted,
                problem,
                host,
                second_target,
            } => {
                if !posted {
                    self.journal_standalone(task_id, &kind).await?;
                }
                let mut result = json!({
                    "task": task_json(&task, Some(project)),
                    "pullRequestCard": card,
                    "waitingFor": PULL_REQUEST_WAIT,
                    "posted": posted,
                });
                let guidance = match &second_target {
                    Some(_) => SECOND_TARGET_GUIDANCE,
                    None => PULL_REQUEST_GUIDANCE,
                };
                if let Some(target) = second_target {
                    result["secondTarget"] = json!(target);
                }
                if let Some(problem) = problem {
                    result["notReady"] = json!(format!(
                        "{problem} crewdeck checks {host} again by itself and updates the card. {guidance}"
                    ));
                }
                Ok(Some(result))
            }
            PreparePullRequest::Held {
                task,
                card,
                posted,
                reason,
            } => {
                if !posted {
                    self.journal_standalone(task_id, &kind).await?;
                }
                Ok(Some(json!({
                    "task": task_json(&task, Some(project)),
                    "pullRequestCard": card,
                    "waitingFor": PULL_REQUEST_WAIT,
                    "posted": posted,
                    "pullRequestEnded": format!("{reason} {ENDED_GUIDANCE}"),
                })))
            }
            PreparePullRequest::Finished { task } => Ok(Some(json!({
                "task": task_json(&task, Some(project)),
                "finishedByPullRequest": true,
            }))),
            PreparePullRequest::WithTester {
                task,
                card,
                posted,
                target,
            } => {
                self.journal_standalone(task_id, &ActionKind::WaitingForTester)
                    .await?;
                Ok(Some(json!({
                    "task": task_json(&task, Some(project)),
                    "testerCard": card,
                    "waitingFor": PULL_REQUEST_WAIT,
                    "posted": posted,
                    "withTester": with_tester_guidance(&target),
                })))
            }
            PreparePullRequest::Untested {
                task,
                card,
                posted,
                target,
            } => {
                self.journal_standalone(task_id, &ActionKind::AskedAboutUntestedWork)
                    .await?;
                Ok(Some(json!({
                    "task": task_json(&task, Some(project)),
                    "untestedCard": card,
                    "waitingFor": PULL_REQUEST_WAIT,
                    "posted": posted,
                    "notTested": untested_guidance(&target),
                })))
            }
            PreparePullRequest::SecondChecks(outcome) => {
                let task = self.local().state(task_id).await?.task;
                match self.checks_result(&task, project, outcome).await? {
                    Ok(_) => Err(try_again()),
                    Err(waiting) => Ok(Some(waiting)),
                }
            }
            PreparePullRequest::SecondReview(review) => {
                on_heap(|| self.review_second(task_id, &review))
                    .await
                    .map(Some)
            }
            PreparePullRequest::DirtyWorktree { files } => {
                Err(AssistantToolError::Refused(format!(
                    "the task worktree has uncommitted changes: {}; ask the crewmate to commit or remove them before settling",
                    dirty_file_list(&files)
                )))
            }
        }
    }

    async fn review_second(
        &self,
        task_id: TaskId,
        review: &SecondReview,
    ) -> Result<Value, AssistantToolError> {
        let state = self.local().state(task_id).await?;
        let passed_checks = self.local().required_checks(&review.change).await?;
        let gate = ReviewGate::new(
            &self.crew,
            &self.store,
            &state.project,
            &state.sessions,
            &state.events,
            &state.model_identities,
        );
        let subject = ReviewSubject {
            task: &state.task,
            git: &review.git,
            dir: &review.dir,
            change: &review.change,
        };
        let outcome = gate
            .review_of(subject, |request, material| {
                let target = &review.change.base;
                second_reviewer_brief(&state.task, target, &passed_checks, request, material)
            })
            .await?;
        match outcome {
            GateOutcome::Waiting(value) => Ok(value),
            GateOutcome::Pass => Err(try_again()),
        }
    }

    pub(crate) async fn answer_pull_request(
        &self,
        card_id: CardId,
    ) -> Result<PullRequestAnswer, AssistantToolError> {
        let answer = self.pull_requests.answer_card(card_id).await?;
        if answer != PullRequestAnswer::NotPullRequest {
            let card = read_store(&self.store, move |reader| reader.card(card_id)).await?;
            if let Some(card) = card {
                on_heap(|| self.offer_batches(card.task_id, Look::AfterNews)).await;
            }
        }
        Ok(answer)
    }

    pub(crate) async fn watch_code_hosts(
        &self,
        every: std::time::Duration,
        mut stop: tokio::sync::watch::Receiver<Stop>,
    ) {
        let ticks = || {
            let mut ticks = tokio::time::interval(every);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticks
        };
        let mut ticket_ticks = ticks();
        let mut pull_request_ticks = ticks();
        tokio::select! {
            () = stop_requested(&mut stop) => {}
            () = async {
                loop {
                    ticket_ticks.tick().await;
                    self.tickets.settle().await;
                }
            } => {}
            () = async {
                loop {
                    pull_request_ticks.tick().await;
                    self.look_at_pull_requests().await;
                }
            } => {}
        }
    }

    async fn look_at_pull_requests(&self) {
        for project_id in self.pull_requests.refresh_open_cards().await {
            let _turn = self.batches.lock().await;
            let offered = on_heap(|| {
                self.pull_requests
                    .offer_batches(project_id, Look::ByTheClock)
            })
            .await;
            if let Err(error) = offered {
                tracing::warn!(?error, %project_id, "offering pull requests together failed");
            }
        }
    }

    async fn fetch_cloud_work(&self, task_id: TaskId) -> Result<(), AssistantToolError> {
        self.crew.fetch_cloud_work(task_id).await.map_err(|error| {
            AssistantToolError::Refused(format!(
                "the task was not settled and stays open, because crewdeck could not take over the newest work from origin: {}; call settle_task again once this is fixed",
                error_chain(&error)
            ))
        })
    }

    pub(crate) async fn local_base(
        &self,
        project_id: ProjectId,
        base: &str,
    ) -> Result<String, AssistantToolError> {
        let project = read_store(&self.store, move |reader| {
            require_project(reader, project_id)
        })
        .await?;
        Git::new(project.repo_path, "")
            .local_base(base)
            .await
            .map_err(|error| AssistantToolError::Refused(error_chain(&error)))
    }

    async fn cloud_rebase_steps(
        &self,
        project: &Project,
        task_id: TaskId,
    ) -> Result<String, AssistantToolError> {
        let git = Git::new(
            project.repo_path.clone(),
            self.crew.worktrees_dir().to_path_buf(),
        );
        let refused = |error: crewdeck_git::Error| AssistantToolError::Refused(error_chain(&error));
        let base = git.open_worktree(task_id).await.map_err(refused)?.base;
        let commit = git.require_base_head(&base).await.map_err(refused)?;
        let steer = format!(
            "steer the cloud crewmate (use recover_crewmate first if it stopped, or spawn_crewmate if the task has no open crewmate session) to fetch origin, rebase its task branch onto commit {commit} (the current {base}), and push it with --force-with-lease; when its report says crewdeck fetched the rebased branch, call settle_task with outcome done again"
        );
        Ok(match git.commit_on_remote(&commit).await {
            Ok(true) => steer,
            Ok(false) => format!(
                "the cloud crewmate can only rebase onto commits that are on origin, and the current {base} is not there yet; first ask the user with post_card to push {base} to origin, and after that {steer}"
            ),
            Err(error) => format!(
                "crewdeck could not check whether the current {base} is on origin ({}), and the cloud crewmate can only rebase onto commits that are there; make sure {base} is pushed, and after that {steer}",
                error_chain(&error)
            ),
        })
    }

    pub(crate) async fn answer_cloud_reload(
        &self,
        card_id: CardId,
    ) -> Result<Option<CloudReloadAnswer>, AssistantToolError> {
        self.crew
            .answer_cloud_reload(card_id)
            .await
            .map_err(map_crew_error)
    }

    pub(crate) async fn answer_local_merge(
        &self,
        card_id: CardId,
        stop: &tokio::sync::watch::Receiver<Stop>,
    ) -> Result<LocalMergeAnswer, AssistantToolError> {
        let turn = self.batches.lock().await;
        let finish = self.local();
        let quitting = || *stop.borrow() != Stop::No;
        let pressed = on_heap(|| self.pull_requests.answer_batch(card_id, quitting)).await?;
        let answer = match pressed {
            BatchPress::Paused => return Ok(LocalMergeAnswer::RequestsPaused),
            BatchPress::Ended(outcome) => LocalMergeAnswer::Requests(outcome),
            BatchPress::NotRequests => match on_heap(|| finish.answer_batch(card_id)).await? {
                Some(answer) => answer,
                None => on_heap(|| finish.answer_card(card_id)).await?,
            },
        };
        drop(turn);
        if answer != LocalMergeAnswer::NotLocal {
            let card = read_store(&self.store, move |reader| reader.card(card_id)).await?;
            if let Some(card) = card {
                on_heap(|| self.offer_batches(card.task_id, Look::AfterNews)).await;
            }
        }
        Ok(answer)
    }

    pub(crate) async fn tasks_overtaken_by(&self, card_id: CardId) -> Vec<OvertakenTask> {
        LocalFinish::new(Arc::clone(&self.store), self.crew.clone())
            .tasks_overtaken_by(card_id)
            .await
    }

    async fn task_project_sessions(
        &self,
        task_id: TaskId,
    ) -> Result<(Task, Project, Vec<AgentSession>), AssistantToolError> {
        read_store(&self.store, move |reader| {
            let task = require_task(reader, task_id)?;
            let project = require_project(reader, task.project_id)?;
            let sessions = reader.sessions(task_id)?;
            Ok((task, project, sessions))
        })
        .await
    }

    async fn required_open_session(
        &self,
        task_id: TaskId,
    ) -> Result<AgentSession, AssistantToolError> {
        let sessions = read_store(&self.store, move |reader| reader.sessions(task_id)).await?;
        open_session(&sessions).cloned().ok_or_else(|| {
            AssistantToolError::Refused(format!("task {task_id} has no crewmate session"))
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) async fn read_store<T, F>(store: &Arc<Store>, query: F) -> Result<T, AssistantToolError>
where
    T: Send + 'static,
    F: FnOnce(&Reader) -> crewdeck_store::Result<T> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || store.reader().and_then(|reader| query(&reader)))
        .await
        .map_err(|error| AssistantToolError::Internal(format!("a blocking read failed: {error}")))?
        .map_err(map_store_error)
}

pub(crate) fn open_session(sessions: &[AgentSession]) -> Option<&AgentSession> {
    sessions.iter().find(|session| {
        session.role == crewdeck_types::SessionRole::Builder
            && matches!(session.state, SessionState::Active | SessionState::Dead)
    })
}

pub(crate) fn works_in_cloud(
    project: &Project,
    sessions: &[AgentSession],
    events: &[TaskEvent],
) -> bool {
    let location = open_session(sessions).map_or_else(
        || project.next_builder(sessions, saved_start(events)).1,
        |session| session.worker_location,
    );
    location == WorkerLocation::Cloud
}

pub(crate) fn is_finished(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Done | TaskState::Failed | TaskState::Cancelled
    )
}

fn try_again() -> AssistantToolError {
    AssistantToolError::Refused(
        "the checks or the review for the second target ended just now; call settle_task with outcome done again"
            .to_owned(),
    )
}

fn receipt_kind(outcome: SettleOutcome) -> &'static str {
    match outcome {
        SettleOutcome::Done => "Done",
        SettleOutcome::Failed => "Failed",
        SettleOutcome::Cancelled => "Cancelled",
    }
}

pub(crate) fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn map_store_error(error: crewdeck_store::Error) -> AssistantToolError {
    let chain = error_chain(&error);
    let refused = matches!(
        error,
        crewdeck_store::Error::NotFound { .. }
            | crewdeck_store::Error::InvalidTransition { .. }
            | crewdeck_store::Error::OpenSessionExists { .. }
            | crewdeck_store::Error::CardExpired(_)
            | crewdeck_store::Error::Invalid(_)
            | crewdeck_store::Error::Direction(_)
            | crewdeck_store::Error::Attachment(_)
            | crewdeck_store::Error::AlreadyExists(_)
    );
    drop(error);
    if refused {
        AssistantToolError::Refused(chain)
    } else {
        AssistantToolError::Internal(chain)
    }
}

pub(crate) fn map_crew_error(error: crewdeck_crew::Error) -> AssistantToolError {
    match error {
        crewdeck_crew::Error::Worktree { .. }
        | crewdeck_crew::Error::CommitsNotHere(_)
        | crewdeck_crew::Error::TaskHasOpenSession { .. }
        | crewdeck_crew::Error::TaskFinished { .. }
        | crewdeck_crew::Error::UnknownTask(_)
        | crewdeck_crew::Error::UnknownSession(_)
        | crewdeck_crew::Error::SessionNotLive(_)
        | crewdeck_crew::Error::SessionStarting(_)
        | crewdeck_crew::Error::ShuttingDown
        | crewdeck_crew::Error::SessionClosed(_)
        | crewdeck_crew::Error::WrongAgent { .. }
        | crewdeck_crew::Error::NoRuntime { .. }
        | crewdeck_crew::Error::WorktreeMismatch { .. }
        | crewdeck_crew::Error::ReviewerNotResumable(_)
        | crewdeck_crew::Error::AgentModelUnknown { .. }
        | crewdeck_crew::Error::ReviewStartupTimeout { .. }
        | crewdeck_crew::Error::ReviewerCloseTimeout { .. }
        | crewdeck_crew::Error::ReviewerCloseNotSent { .. }
        | crewdeck_crew::Error::PicturesRefused(_)
        | crewdeck_crew::Error::StaysHere(_)
        | crewdeck_crew::Error::BuilderModelRefused { .. }
        | crewdeck_crew::Error::ReviewerModelIsBuilder { .. } => {
            AssistantToolError::Refused(error_chain(&error))
        }
        crewdeck_crew::Error::Store(source)
        | crewdeck_crew::Error::Inbox(crewdeck_inbox::Error::Store(source)) => {
            map_store_error(source)
        }
        crewdeck_crew::Error::Agent { .. }
        | crewdeck_crew::Error::DeliveryExhausted(_)
        | crewdeck_crew::Error::Cloud { .. }
        | crewdeck_crew::Error::CloudBaseNotPushed { .. }
        | crewdeck_crew::Error::CloudBranchNotPushed { .. }
        | crewdeck_crew::Error::CloudBranchDiverged { .. }
        | crewdeck_crew::Error::CloudFetch { .. } => {
            AssistantToolError::Refused(error_chain(&error))
        }
        crewdeck_crew::Error::Io(_)
        | crewdeck_crew::Error::Inbox(crewdeck_inbox::Error::Join(_))
        | crewdeck_crew::Error::Mcp(_)
        | crewdeck_crew::Error::ModelCheck { .. }
        | crewdeck_crew::Error::ModelCheckTimeout
        | crewdeck_crew::Error::Join(_) => AssistantToolError::Internal(error_chain(&error)),
    }
}

fn require_project(reader: &Reader, project_id: ProjectId) -> crewdeck_store::Result<Project> {
    reader
        .project(project_id)?
        .ok_or_else(|| crewdeck_store::Error::NotFound {
            kind: "project",
            id: project_id.to_string(),
        })
}

fn require_task(reader: &Reader, task_id: TaskId) -> crewdeck_store::Result<Task> {
    reader
        .task(task_id)?
        .ok_or_else(|| crewdeck_store::Error::NotFound {
            kind: "task",
            id: task_id.to_string(),
        })
}
