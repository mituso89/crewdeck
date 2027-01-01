use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crewdeck_acp::{
    AgentRuntime, AgentSession, BuiltInTools, McpServerSpec, PermissionDecision, PermissionRequest,
    Prompt, PromptPart, StartRequest,
};
use crewdeck_crew::{AttachmentReader, CloudReloadAnswer, attachment_parts};
use crewdeck_inbox::Inbox;
use crewdeck_mcp::{AssistantBackend, GrantId, McpServer};
use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    InboxMessage, InboxMessageBody, InboxRecipient, TaskEventKind, TicketWriteResult, first_target,
    moved_here, saved_start,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::backend::{
    ActionKind, Backend, ChecksNews, CurrentTurn, CurrentTurnSlot, TurnAction, changed_tasks,
    open_session as open_crew_session, works_in_cloud,
};
use crate::directions;
use crate::finish::LocalMergeAnswer;
use crate::keyed_task::KeyedTask;
use crate::on_heap;
use crate::prompt::{self, BatchContext, LocalMergeOutcome, RenderContext};
use crate::pull_request::PullRequestAnswer;
use crate::unhandled::{report_interrupted, report_unhandled, report_while_unavailable};
use crate::{AssistantConfig, AssistantEvent, Error, Result};

pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);
pub const MAX_TURN_ATTEMPTS: u32 = 3;
pub const TURN_RETRY_DELAY: Duration = Duration::from_secs(5);
const DEATH_GRACE: Duration = Duration::from_millis(500);
const SESSION_LOAD_ATTEMPTS: u32 = 3;
const SESSION_LOAD_RETRY_DELAY: Duration = Duration::from_millis(100);
const EMPTY_RESPONSE_RPC_CODE: i32 = -32021;
const FALLBACK_TITLE_LIMIT: usize = 80;
const MCP_SERVER_NAME: &str = "crewdeck";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    No,
    AfterTurn,
    Now,
}

pub(crate) async fn stop_requested(stop: &mut watch::Receiver<Stop>) {
    let _ = stop.wait_for(|stop| *stop != Stop::No).await.is_ok();
}

async fn stop_now_requested(stop: &mut watch::Receiver<Stop>) {
    let _ = stop.wait_for(|stop| *stop == Stop::Now).await.is_ok();
}

pub(crate) struct SeatParts {
    pub(crate) initial_resumed: Option<bool>,
    pub(crate) events: broadcast::Sender<AssistantEvent>,
    pub(crate) stop: watch::Sender<Stop>,
    pub(crate) task: JoinHandle<()>,
    pub(crate) terminal: Arc<Mutex<Option<Error>>>,
    pub(crate) down: Arc<AtomicBool>,
}

struct RunningSession<S: AgentSession> {
    session: S,
    grant: GrantId,
    death: oneshot::Receiver<()>,
    events: JoinHandle<()>,
    turn_text: mpsc::UnboundedSender<oneshot::Sender<String>>,
    used: bool,
    resumed: bool,
}

struct LaunchGrant<'a> {
    mcp: &'a McpServer,
    id: Option<GrantId>,
}

impl Drop for LaunchGrant<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.mcp.revoke(id);
        }
    }
}

pub(crate) async fn start_seat<M, C>(
    store: Arc<Store>,
    mcp: Arc<McpServer>,
    runtime: M,
    crew: crewdeck_crew::CrewSupervisor<C>,
    config: AssistantConfig,
) -> Result<SeatParts>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    std::fs::create_dir_all(&config.cwd)?;
    std::fs::create_dir_all(&config.state_dir)?;
    let (events, _) = broadcast::channel(256);
    let current_turn = crate::backend::current_turn_slot();
    let backend = Arc::new(Backend::new(
        Arc::clone(&store),
        crew.clone(),
        config.crew_mode.clone(),
        Arc::clone(&current_turn),
        config.gh_search_path.clone(),
        config.keys.clone(),
    ));
    let first = match open_session(&store, &runtime, &config, &mcp, &backend, &events).await {
        Ok(running) => Ok(running),
        Err(error) if is_lasting(&error) => return Err(error),
        Err(error) => {
            tracing::warn!(%error, "the assistant could not start; retrying");
            Err(error.to_string())
        }
    };
    let initial_resumed = first.as_ref().ok().map(|running| running.resumed);
    let terminal = Arc::new(Mutex::new(None));
    let down = Arc::new(AtomicBool::new(false));
    let fallback_down = Arc::clone(&down);
    let (stop, shutdown) = watch::channel(Stop::No);
    let fallback_shutdown = shutdown.clone();
    let watcher = {
        let backend = Arc::clone(&backend);
        let every = config.pull_request_poll;
        let stop = shutdown.clone();
        async move { backend.watch_code_hosts(every, stop).await }
    };
    let checks = {
        let backend = Arc::clone(&backend);
        let stop = shutdown.clone();
        async move { backend.run_checks(stop).await }
    };
    let fallback_terminal = Arc::clone(&terminal);
    let fallback_store = Arc::clone(&store);
    let loop_events = events.clone();
    let task = tokio::spawn(async move {
        let watcher = tokio::spawn(watcher);
        let checks = tokio::spawn(checks);
        let Some(error) = seat_loop(
            store,
            mcp,
            runtime,
            backend,
            crew,
            config,
            first,
            current_turn,
            loop_events,
            shutdown,
        )
        .await
        else {
            let _ = tokio::join!(watcher, checks);
            return;
        };
        let reason = stop_reason(&error);
        *lock(&fallback_terminal) = Some(error);
        fallback_down.store(true, Ordering::SeqCst);
        report_while_unavailable(fallback_store, reason, fallback_shutdown, fallback_terminal)
            .await;
        let _ = tokio::join!(watcher, checks);
    });
    Ok(SeatParts {
        initial_resumed,
        events,
        stop,
        task,
        terminal,
        down,
    })
}

async fn open_session<M, C>(
    store: &Arc<Store>,
    runtime: &M,
    config: &AssistantConfig,
    mcp: &Arc<McpServer>,
    backend: &Arc<Backend<C>>,
    events: &broadcast::Sender<AssistantEvent>,
) -> Result<RunningSession<M::Session>>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    let backend: Arc<dyn AssistantBackend> = Arc::<Backend<C>>::clone(backend);
    let grant = match mcp.register_assistant(backend) {
        Ok(grant) => grant,
        Err(error) => return Err(error.into()),
    };
    let mut launch = LaunchGrant {
        mcp,
        id: Some(grant.id),
    };
    let request = StartRequest {
        cwd: config.cwd.clone(),
        state_dir: config.state_dir.clone(),
        model: config.model.clone(),
        mode: config.mode.clone(),
        permissions: Arc::new(|request: PermissionRequest| async move { decide(&request) }),
        mcp_servers: vec![McpServerSpec {
            name: MCP_SERVER_NAME.to_owned(),
            url: grant.url.clone(),
            headers: grant.headers(),
        }],
        shell_report: None,
        built_in_tools: BuiltInTools::Disabled,
        review_only: false,
        placement: crewdeck_acp::Placement::Local,
        github_tokens: crewdeck_acp::GitHubTokens::Inherited,
        sandbox: crewdeck_acp::SandboxPaths::default(),
    };
    let agent = runtime.profile().agent;
    let stored = {
        let store = Arc::clone(store);
        let read = tokio::task::spawn_blocking(move || {
            store.reader().and_then(|reader| reader.assistant_session())
        })
        .await
        .map_err(Error::Join)?;
        match read {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(%error, "the stored assistant session could not be read; starting fresh");
                None
            }
        }
    };
    let mut resumed = false;
    let mut first_prompt_done = false;
    let mut started = None;
    if let Some(stored_session) = stored
        && stored_session.agent == agent
    {
        first_prompt_done = stored_session.first_prompt_done;
        let stored_id = stored_session.acp_session_id;
        let mut delay = SESSION_LOAD_RETRY_DELAY;
        let mut attempt = 0;
        while started.is_none() {
            attempt += 1;
            match runtime
                .load_session(request.clone(), stored_id.clone())
                .await
            {
                Ok(loaded) => {
                    resumed = true;
                    started = Some(loaded);
                }
                Err(error) => {
                    let error = Error::from(error);
                    if is_lasting(&error) {
                        return Err(error);
                    }
                    if transient_session_load_error(&error) && attempt < SESSION_LOAD_ATTEMPTS {
                        tracing::warn!(%error, attempt, "the assistant session load failed; retrying");
                        tokio::time::sleep(delay).await;
                        delay = delay.saturating_mul(2);
                    } else {
                        tracing::warn!(%error, "the assistant session could not be loaded; starting fresh");
                        break;
                    }
                }
            }
        }
    }
    let mut started = match started {
        Some(started) => started,
        None => runtime.new_session(request).await?,
    };
    if !resumed
        && let Err(error) = store
            .writer()
            .record_assistant_session(agent, started.session.acp_session_id().to_owned())
            .await
    {
        tracing::warn!(%error, "the assistant session id could not be stored");
    }
    if resumed {
        while started.events.try_recv().is_ok() {}
    }
    let used = resumed && first_prompt_done;
    let death = death_watch(&started.session);
    let (turn_text, control) = mpsc::unbounded_channel();
    let forward = forward_events(started.events, control, events.clone());
    let _ = events.send(AssistantEvent::SessionOpened { resumed });
    launch.id = None;
    Ok(RunningSession {
        session: started.session,
        grant: grant.id,
        death,
        events: forward,
        turn_text,
        used,
        resumed,
    })
}

fn decide(request: &PermissionRequest) -> PermissionDecision {
    let own_tool = request
        .rule
        .as_deref()
        .and_then(|rule| rule.strip_prefix("mcp__"))
        .and_then(|rule| rule.strip_prefix(MCP_SERVER_NAME))
        .is_some_and(|tool| tool.starts_with("__"));
    if own_tool {
        PermissionDecision::AllowOnce
    } else {
        PermissionDecision::RejectOnce
    }
}

fn death_watch<S>(session: &S) -> oneshot::Receiver<()>
where
    S: AgentSession + Clone + 'static,
{
    let session = session.clone();
    let (send, receive) = oneshot::channel();
    tokio::spawn(async move {
        session.wait_closed().await;
        let _ = send.send(());
    });
    receive
}

fn forward_events(
    mut input: mpsc::UnboundedReceiver<crewdeck_acp::SessionEvent>,
    mut control: mpsc::UnboundedReceiver<oneshot::Sender<String>>,
    events: broadcast::Sender<AssistantEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buffer = crewdeck_acp::MessageText::default();
        loop {
            tokio::select! {
                biased;
                event = input.recv() => {
                    match event {
                        Some(event) => {
                            buffer.push_event(&event);
                            let _ = events.send(AssistantEvent::Session(event));
                        }
                        None => return,
                    }
                }
                Some(reply_to) = control.recv() => {
                    let _ = reply_to.send(buffer.take());
                }
            }
        }
    })
}

async fn take_turn_text<S: AgentSession>(running: &RunningSession<S>) -> String {
    let (send, receive) = oneshot::channel();
    if running.turn_text.send(send).is_err() {
        return String::new();
    }
    receive.await.unwrap_or_default()
}

enum WaitOutcome {
    Message(crewdeck_inbox::Result<InboxMessage>),
    Death,
    Shutdown,
}

enum TurnRace {
    Finished(crewdeck_acp::Result<crewdeck_acp::TurnOutcome>),
    Death,
    Shutdown,
}

enum Restart<S: AgentSession> {
    Running(RunningSession<S>),
    Shutdown,
    Failed(Error),
}

struct PendingMessage {
    message: InboxMessage,
    attempts: u32,
    actions: Vec<TurnAction>,
}

fn record_attempt<'a>(
    pending: &'a mut Option<PendingMessage>,
    message: &InboxMessage,
    actions: Vec<TurnAction>,
) -> &'a mut PendingMessage {
    if pending
        .as_ref()
        .is_some_and(|entry| entry.message.id != message.id)
    {
        *pending = None;
    }
    let entry = pending.get_or_insert_with(|| PendingMessage {
        message: message.clone(),
        attempts: 0,
        actions: Vec::new(),
    });
    entry.attempts += 1;
    for action in actions {
        if !entry.actions.contains(&action) {
            entry.actions.push(action);
        }
    }
    entry
}

fn is_empty_response(error: &crewdeck_acp::Error) -> bool {
    matches!(
        error,
        crewdeck_acp::Error::Rpc {
            code: EMPTY_RESPONSE_RPC_CODE,
            ..
        }
    )
}

fn turn_has_actions(current_turn: &CurrentTurnSlot) -> bool {
    lock(current_turn)
        .as_ref()
        .is_some_and(|turn| !turn.actions.is_empty() || !turn.kept_directions.is_empty())
}

fn take_actions(current_turn: &CurrentTurnSlot) -> Vec<TurnAction> {
    lock(current_turn)
        .take()
        .map(|turn| turn.actions)
        .unwrap_or_default()
}

fn take_kept_directions(current_turn: &CurrentTurnSlot) -> Vec<String> {
    lock(current_turn)
        .as_mut()
        .map(|turn| std::mem::take(&mut turn.kept_directions))
        .unwrap_or_default()
}

fn fallback_reply(kept: Vec<String>, actions: &[TurnAction]) -> Option<String> {
    let parts: Vec<String> = kept
        .into_iter()
        .map(|reply| format!("{reply}."))
        .chain(action_reply(actions))
        .chain(actions.iter().skip(1).filter_map(lost_comment_reply))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn comment_reply(result: Option<TicketWriteResult>) -> &'static str {
    match result {
        Some(TicketWriteResult::Sent) => "Added a comment to the task's ticket.",
        Some(TicketWriteResult::Refused | TicketWriteResult::Failed) => {
            "The comment is not on the task's ticket; the history of the task says why."
        }
        None => {
            "It is not known yet whether the comment reached the task's ticket; the history of the task will say so."
        }
    }
}

fn lost_comment_reply(action: &TurnAction) -> Option<String> {
    match action.kind {
        ActionKind::CommentedOnTicket { result, .. } if result != Some(TicketWriteResult::Sent) => {
            Some(comment_reply(result).to_owned())
        }
        _ => None,
    }
}

fn action_reply(actions: &[TurnAction]) -> Option<String> {
    let first = actions.first()?;
    if let ActionKind::CreatedTask { title } = &first.kind
        && actions.iter().any(|action| {
            action.task_id == first.task_id && matches!(&action.kind, ActionKind::SpawnedCrewmate)
        })
    {
        return Some(format!("Started {}.", reply_title(title)));
    }
    Some(match &first.kind {
        ActionKind::CreatedTask { title } => format!("Created {}.", reply_title(title)),
        ActionKind::SpawnedCrewmate => "Started the crewmate.".to_owned(),
        ActionKind::SteeredCrewmate { .. } => "Steered the crewmate.".to_owned(),
        ActionKind::InterruptedCrewmate => "Interrupted the crewmate.".to_owned(),
        ActionKind::RecoveredCrewmate => "Restarted the crewmate.".to_owned(),
        ActionKind::PostedCard { title } => {
            format!("Posted \"{}\" for you.", reply_title(title))
        }
        ActionKind::SettledTask { .. } => "Settled the task.".to_owned(),
        ActionKind::WaitingOnLocalMerge => {
            "Posted the merge question; the task is waiting for your answer.".to_owned()
        }
        ActionKind::WaitingOnPullRequest => {
            "The pull request has a card that shows its state.".to_owned()
        }
        ActionKind::WaitingForTester => {
            "The work is with the tester; its card waits for what the tester says.".to_owned()
        }
        ActionKind::AskedAboutUntestedWork => {
            "No tester has this work; a card asks how to go on.".to_owned()
        }
        ActionKind::WaitedForChecks { started: true } => "Started the required checks.".to_owned(),
        ActionKind::WaitedForChecks { started: false } => {
            "The required checks are still running.".to_owned()
        }
        ActionKind::ShowedFailedChecks => {
            "A required check failed, so the work cannot land yet.".to_owned()
        }
        ActionKind::LinkedTicket { ticket } => format!("Linked the task to ticket {ticket}."),
        ActionKind::CommentedOnTicket { result, .. } => comment_reply(*result).to_owned(),
        ActionKind::WaitedForReview { started: true } => {
            "Started the independent review.".to_owned()
        }
        ActionKind::WaitedForReview { started: false } => {
            "The independent review is still running.".to_owned()
        }
    })
}

fn reply_title(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = line.chars().take(FALLBACK_TITLE_LIMIT).collect();
    if line.chars().count() > FALLBACK_TITLE_LIMIT {
        short.push_str("...");
    }
    short
}

async fn report_failed(
    store: &Arc<Store>,
    message: &InboxMessage,
    actions: &[TurnAction],
    reason: &str,
) -> Result<()> {
    let tasks = changed_tasks(actions);
    if tasks.is_empty() {
        report_unhandled(store, message, reason).await
    } else {
        report_interrupted(store, message, &tasks, reason).await
    }
}

fn stop_reason(error: &Error) -> String {
    crate::explain("The assistant stopped", error)
}

async fn report_pending(store: &Arc<Store>, pending: Option<PendingMessage>, error: &Error) {
    let Some(entry) = pending.filter(|entry| !entry.actions.is_empty()) else {
        return;
    };
    let reason = stop_reason(error);
    if let Err(report_error) = report_failed(store, &entry.message, &entry.actions, &reason).await {
        tracing::warn!(%report_error, "the assistant could not report its interrupted work");
    }
}

fn stopped(events: &broadcast::Sender<AssistantEvent>, error: Error) -> Error {
    let reason = error.to_string();
    let _ = events.send(AssistantEvent::Stopped { reason });
    error
}

#[expect(
    clippy::too_many_arguments,
    reason = "the seat loop owns the cooperating parts of one task"
)]
async fn seat_loop<M, C>(
    store: Arc<Store>,
    mcp: Arc<McpServer>,
    runtime: M,
    backend: Arc<Backend<C>>,
    crew: crewdeck_crew::CrewSupervisor<C>,
    config: AssistantConfig,
    first: std::result::Result<RunningSession<M::Session>, String>,
    current_turn: CurrentTurnSlot,
    events: broadcast::Sender<AssistantEvent>,
    mut shutdown: watch::Receiver<Stop>,
) -> Option<Error>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    let inbox = Inbox::new(Arc::clone(&store));
    let clock = store.clock();
    let mut backoff = config.restart_delay;
    let mut pending: Option<PendingMessage> = None;
    let mut running = match first {
        Ok(running) => running,
        Err(reason) => match reopen_session(
            &store,
            &runtime,
            &config,
            &mcp,
            &backend,
            &events,
            &mut shutdown,
            &mut backoff,
            reason,
        )
        .await
        {
            Restart::Running(running) => running,
            Restart::Shutdown => return None,
            Restart::Failed(error) => return Some(stopped(&events, error)),
        },
    };
    loop {
        let outcome = {
            tokio::select! {
                biased;
                () = stop_requested(&mut shutdown) => WaitOutcome::Shutdown,
                _ = &mut running.death => WaitOutcome::Death,
                message = inbox.wait_for_message(&InboxRecipient::Assistant) => WaitOutcome::Message(message),
            }
        };
        let message = match outcome {
            WaitOutcome::Shutdown => {
                finish_session(running, &mcp, false).await;
                return None;
            }
            WaitOutcome::Death => {
                match restart_after_death(
                    running,
                    &store,
                    &runtime,
                    &config,
                    &mcp,
                    &backend,
                    &events,
                    &mut shutdown,
                    &mut backoff,
                    "the agent stopped".to_owned(),
                )
                .await
                {
                    Restart::Running(restarted) => {
                        running = restarted;
                        continue;
                    }
                    Restart::Shutdown => return None,
                    Restart::Failed(error) => {
                        report_pending(&store, pending.take(), &error).await;
                        return Some(stopped(&events, error));
                    }
                }
            }
            WaitOutcome::Message(Err(error)) => {
                return Some(fatal_stop(running, &mcp, &events, error.into()).await);
            }
            WaitOutcome::Message(Ok(message)) => message,
        };

        if message.delivery_attempts >= MAX_TURN_ATTEMPTS {
            let reason = format!(
                "crewdeck tried to deliver this message {} times and never finished it; it was not tried again",
                message.delivery_attempts
            );
            if let Err(error) = report_failed(&store, &message, &[], &reason).await {
                return Some(fatal_stop(running, &mcp, &events, error).await);
            }
            continue;
        }
        let redelivered = message.delivery_attempts > 0;
        if let Err(error) = store.writer().start_inbox_delivery(message.id).await {
            return Some(fatal_stop(running, &mcp, &events, error.into()).await);
        }

        let mut local_merge_failure = None;
        let mut local_merge_outcome = None;
        let mut pull_request_answer = None;
        let mut joint_outcome = None;
        let mut overtaken_tasks = Vec::new();
        let mut cloud_reload_answer = None;
        let mut checks_news = None;
        let ticket_news = match &message.body {
            InboxMessageBody::DecisionAnswered { card_id, .. } => {
                backend.answer_ticket_card(*card_id).await
            }
            _ => None,
        };
        if let InboxMessageBody::DecisionAnswered {
            card_id,
            task_id,
            note,
            ..
        } = &message.body
            && ticket_news.is_none()
        {
            let has_note = note.as_deref().is_some_and(|note| !note.trim().is_empty());
            crewdeck_types::crash_point("assistant.answer.before-act");
            match on_heap(|| backend.answer_pull_request(*card_id)).await {
                Ok(PullRequestAnswer::NotPullRequest) => {}
                Ok(
                    answer @ (PullRequestAnswer::Refused { .. }
                    | PullRequestAnswer::SecondRefused { .. }
                    | PullRequestAnswer::SecondConflict { .. }
                    | PullRequestAnswer::TesterProblem { .. }
                    | PullRequestAnswer::OpenForTester { .. }
                    | PullRequestAnswer::Held { .. }
                    | PullRequestAnswer::CheckedAgain {
                        ready_to_push: true,
                    }),
                ) => pull_request_answer = Some(answer),
                Ok(answer) if has_note => pull_request_answer = Some(answer),
                Ok(_) => {
                    if let Err(error) = inbox.acknowledge(message.id).await {
                        return Some(fatal_stop(running, &mcp, &events, error.into()).await);
                    }
                    continue;
                }
                Err(
                    crewdeck_mcp::AssistantToolError::Refused(reason)
                    | crewdeck_mcp::AssistantToolError::Internal(reason),
                ) => pull_request_answer = Some(PullRequestAnswer::Refused { reason }),
            }
            let answered = if pull_request_answer.is_some() {
                Ok(LocalMergeAnswer::NotLocal)
            } else {
                on_heap(|| backend.answer_local_merge(*card_id, &shutdown)).await
            };
            if matches!(answered, Ok(LocalMergeAnswer::RequestsPaused)) {
                if let Err(error) = store.writer().return_inbox_delivery(message.id).await {
                    tracing::warn!(%error, message_id = %message.id, "paused merge delivery could not be returned");
                }
                finish_session(running, &mcp, false).await;
                return None;
            }
            overtaken_tasks = backend.tasks_overtaken_by(*card_id).await;
            match answered {
                Ok(answer) => {
                    let outcome = match answer {
                        LocalMergeAnswer::LandedTogether => Some(LocalMergeOutcome::LandedTogether),
                        LocalMergeAnswer::Requests(outcome)
                            if !has_note && !outcome.needs_attention() =>
                        {
                            if let Err(error) = inbox.acknowledge(message.id).await {
                                return Some(
                                    fatal_stop(running, &mcp, &events, error.into()).await,
                                );
                            }
                            continue;
                        }
                        LocalMergeAnswer::Requests(outcome) => {
                            joint_outcome = Some(outcome);
                            None
                        }
                        LocalMergeAnswer::Landed => Some(LocalMergeOutcome::Landed {
                            kept_ref: crewdeck_git::Git::kept_ref(*task_id),
                        }),
                        LocalMergeAnswer::Discarded => Some(LocalMergeOutcome::Discarded {
                            kept_ref: crewdeck_git::Git::kept_ref(*task_id),
                        }),
                        LocalMergeAnswer::CheckedAgain { waiting: true } if !has_note => {
                            if let Err(error) = inbox.acknowledge(message.id).await {
                                return Some(
                                    fatal_stop(running, &mcp, &events, error.into()).await,
                                );
                            }
                            continue;
                        }
                        LocalMergeAnswer::CheckedAgain { waiting } => {
                            checks_news = Some(if waiting {
                                ChecksNews::RunningAgain
                            } else {
                                ChecksNews::Passed
                            });
                            None
                        }
                        LocalMergeAnswer::NotLocal
                        | LocalMergeAnswer::Refused
                        | LocalMergeAnswer::RequestsPaused => None,
                    };
                    if let Some(outcome) = outcome {
                        if has_note || !overtaken_tasks.is_empty() {
                            local_merge_outcome = Some(outcome);
                        } else {
                            if let Err(error) = inbox.acknowledge(message.id).await {
                                return Some(
                                    fatal_stop(running, &mcp, &events, error.into()).await,
                                );
                            }
                            continue;
                        }
                    }
                }
                Err(
                    crewdeck_mcp::AssistantToolError::Refused(reason)
                    | crewdeck_mcp::AssistantToolError::Internal(reason),
                ) => local_merge_failure = Some(reason),
            }
            cloud_reload_answer = match on_heap(|| backend.answer_cloud_reload(*card_id)).await {
                Ok(answer) => answer,
                Err(
                    crewdeck_mcp::AssistantToolError::Refused(reason)
                    | crewdeck_mcp::AssistantToolError::Internal(reason),
                ) => Some(CloudReloadAnswer::StillUnreachable { reason }),
            };
        }

        if let InboxMessageBody::ReviewReported { session_id, review } = &message.body {
            on_heap(|| backend.offer_reviewed_batch(*session_id, review.head.clone())).await;
        }

        if let InboxMessageBody::ChecksEnded { task_id, head } = &message.body {
            match on_heap(|| backend.checks_ended(*task_id, head.clone())).await {
                ChecksNews::Handled => {
                    if let Err(error) = inbox.acknowledge(message.id).await {
                        return Some(fatal_stop(running, &mcp, &events, error.into()).await);
                    }
                    continue;
                }
                news => checks_news = Some(news),
            }
        }

        let (project_id, attached) = match &message.body {
            InboxMessageBody::UserMessage {
                project_id,
                attachments,
                ..
            } => (Some(*project_id), attachments.clone()),
            _ => (None, Vec::new()),
        };
        *lock(&current_turn) = Some(CurrentTurn {
            message_id: message.id,
            project_id,
            actions: Vec::new(),
            kept_directions: Vec::new(),
        });
        let attempted = pending
            .as_ref()
            .filter(|entry| entry.message.id == message.id)
            .map(|entry| entry.actions.clone())
            .unwrap_or_default();
        let mut context = match gather_context(&store, &message, !running.used, attempted).await {
            Ok(context) => context,
            Err(error) => {
                return Some(fatal_stop(running, &mcp, &events, error).await);
            }
        };
        if let Some(task) = &context.task {
            let bases = [
                context.saved.as_mut().map(|saved| &mut saved.base),
                context.rebase_target.as_mut(),
            ];
            for base in bases.into_iter().flatten() {
                match backend.local_base(task.task.project_id, base).await {
                    Ok(local) => *base = local,
                    Err(error) => {
                        tracing::warn!(?error, task_id = %task.task.id, "finding the local name of a target branch failed");
                    }
                }
            }
        }
        context.redelivered = redelivered;
        context.local_merge_failure = local_merge_failure;
        context.local_merge_outcome = local_merge_outcome;
        context.pull_request_answer = pull_request_answer;
        context.joint_outcome = joint_outcome;
        context.overtaken_tasks = overtaken_tasks;
        context.cloud_reload_answer = cloud_reload_answer;
        context.checks_news = checks_news;
        context.ticket_news = ticket_news;
        match &message.body {
            InboxMessageBody::ReviewReported { session_id, .. } => {
                if let Err(error) = crew.close(*session_id).await {
                    tracing::warn!(%error, session_id = %session_id, "reviewer close after report failed");
                }
            }
            InboxMessageBody::CrewReport { session_id, .. }
                if context.session.as_ref().is_some_and(|session| {
                    session.role == crewdeck_types::SessionRole::Reviewer
                }) =>
            {
                if context.review_recorded {
                    if let Err(error) = inbox.acknowledge(message.id).await {
                        return Some(fatal_stop(running, &mcp, &events, error.into()).await);
                    }
                    continue;
                }
                if let Err(error) = crew.close(*session_id).await {
                    tracing::warn!(%error, session_id = %session_id, "reviewer close after empty report failed");
                }
            }
            _ => {}
        }
        let rendered = prompt::render_message(&context);
        let text = if running.used {
            rendered
        } else {
            match directions::first_turn_guide(&store).await {
                Ok(guide) => prompt::first_turn_prompt(&format!("{guide}\n\n{rendered}")),
                Err(error) => {
                    return Some(fatal_stop(running, &mcp, &events, error).await);
                }
            }
        };
        let reader = AttachmentReader::Assistant {
            accepts_pictures: running.session.accepts_pictures(),
        };
        let mut parts = vec![PromptPart::Text(text)];
        match attachment_parts(&store, attached, reader).await {
            Ok(attached) => parts.extend(attached),
            Err(error) => {
                return Some(fatal_stop(running, &mcp, &events, Error::Attachments(error)).await);
            }
        }
        let _ = events.send(AssistantEvent::TurnStarted {
            message_id: message.id,
        });
        let _ = take_turn_text(&running).await;
        let race = {
            let prompting = running.session.prompt(Prompt(parts));
            tokio::select! {
                result = prompting => TurnRace::Finished(result),
                _ = &mut running.death => TurnRace::Death,
                () = stop_now_requested(&mut shutdown) => TurnRace::Shutdown,
            }
        };
        let race = match race {
            TurnRace::Finished(Err(error))
                if is_empty_response(&error) && turn_has_actions(&current_turn) =>
            {
                tracing::debug!(%error, "assistant turn ended without a response after acting");
                TurnRace::Finished(Ok(crewdeck_acp::TurnOutcome {
                    stop_reason: crewdeck_acp::StopReason::EndTurn,
                    usage: None,
                }))
            }
            other => other,
        };
        let death_reason = match race {
            TurnRace::Shutdown => {
                finish_session(running, &mcp, true).await;
                return None;
            }
            TurnRace::Death => "the agent stopped during the turn".to_owned(),
            TurnRace::Finished(Ok(outcome)) => {
                if !running.used
                    && let Err(error) = store.writer().record_assistant_prompt_done().await
                {
                    tracing::warn!(%error, "the assistant prompt completion could not be stored");
                }
                running.used = true;
                pending = None;
                let kept = take_kept_directions(&current_turn);
                let actions = take_actions(&current_turn);
                let text = take_turn_text(&running).await;
                let text = if text.trim().is_empty() {
                    fallback_reply(kept, &actions).unwrap_or(text)
                } else {
                    text
                };
                crewdeck_types::crash_point("assistant.turn.before-ack");
                if let Err(error) = inbox.acknowledge_with_reply(message.id, Some(text)).await {
                    return Some(fatal_stop(running, &mcp, &events, error.into()).await);
                }
                let _ = events.send(AssistantEvent::TurnEnded {
                    message_id: message.id,
                    outcome,
                });
                backoff = config.restart_delay;
                continue;
            }
            TurnRace::Finished(Err(error)) => {
                let died = tokio::time::timeout(DEATH_GRACE, &mut running.death)
                    .await
                    .is_ok();
                if died {
                    error.to_string()
                } else if matches!(error, crewdeck_acp::Error::SignInRequired { .. }) {
                    record_attempt(&mut pending, &message, take_actions(&current_turn));
                    let error = Error::from(error);
                    report_pending(&store, pending.take(), &error).await;
                    return Some(fatal_stop(running, &mcp, &events, error).await);
                } else {
                    let text = error.to_string();
                    tracing::warn!(%text, "assistant turn failed");
                    let entry = record_attempt(&mut pending, &message, take_actions(&current_turn));
                    let retry_at_ms = (entry.actions.is_empty()
                        && entry.attempts < MAX_TURN_ATTEMPTS)
                        .then(|| {
                            clock
                                .now_ms()
                                .saturating_add(retry_delay_ms(entry.attempts))
                        });
                    let _ = events.send(AssistantEvent::TurnFailed {
                        message_id: message.id,
                        error: text.clone(),
                        retry_at_ms,
                    });
                    if let Some(retry_at_ms) = retry_at_ms {
                        tokio::select! {
                            () = clock.sleep_until(retry_at_ms) => {}
                            () = stop_requested(&mut shutdown) => {
                                finish_session(running, &mcp, false).await;
                                return None;
                            }
                        }
                    } else {
                        let actions = pending
                            .take()
                            .map(|entry| entry.actions)
                            .unwrap_or_default();
                        if let Err(error) = report_failed(&store, &message, &actions, &text).await {
                            return Some(fatal_stop(running, &mcp, &events, error).await);
                        }
                    }
                    continue;
                }
            }
        };
        tracing::warn!(reason = %death_reason, "assistant agent stopped during a turn");
        let entry = record_attempt(&mut pending, &message, take_actions(&current_turn));
        if entry.attempts >= MAX_TURN_ATTEMPTS {
            let actions = pending
                .take()
                .map(|entry| entry.actions)
                .unwrap_or_default();
            if let Err(error) = report_failed(&store, &message, &actions, &death_reason).await {
                return Some(fatal_stop(running, &mcp, &events, error).await);
            }
        }
        match restart_after_death(
            running,
            &store,
            &runtime,
            &config,
            &mcp,
            &backend,
            &events,
            &mut shutdown,
            &mut backoff,
            death_reason,
        )
        .await
        {
            Restart::Running(restarted) => running = restarted,
            Restart::Shutdown => return None,
            Restart::Failed(error) => {
                report_pending(&store, pending.take(), &error).await;
                return Some(stopped(&events, error));
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "restarting needs the seat dependencies and the backoff state together"
)]
async fn restart_after_death<M, C>(
    old: RunningSession<M::Session>,
    store: &Arc<Store>,
    runtime: &M,
    config: &AssistantConfig,
    mcp: &Arc<McpServer>,
    backend: &Arc<Backend<C>>,
    events: &broadcast::Sender<AssistantEvent>,
    shutdown: &mut watch::Receiver<Stop>,
    backoff: &mut Duration,
    reason: String,
) -> Restart<M::Session>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    old.events.abort();
    mcp.revoke(old.grant);
    drop(old.session);
    reopen_session(
        store, runtime, config, mcp, backend, events, shutdown, backoff, reason,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "reopening needs the seat dependencies and the backoff state together"
)]
async fn reopen_session<M, C>(
    store: &Arc<Store>,
    runtime: &M,
    config: &AssistantConfig,
    mcp: &Arc<McpServer>,
    backend: &Arc<Backend<C>>,
    events: &broadcast::Sender<AssistantEvent>,
    shutdown: &mut watch::Receiver<Stop>,
    backoff: &mut Duration,
    mut reason: String,
) -> Restart<M::Session>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
    C: AgentRuntime + 'static,
    C::Session: Clone + 'static,
{
    loop {
        let delay = *backoff;
        let _ = events.send(AssistantEvent::Restarting {
            reason: reason.clone(),
            delay,
        });
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = stop_requested(shutdown) => return Restart::Shutdown,
        }
        *backoff = next_backoff(delay);
        let opened = tokio::select! {
            opened = on_heap(|| open_session(store, runtime, config, mcp, backend, events)) => Some(opened),
            () = stop_requested(shutdown) => None,
        };
        let Some(opened) = opened else {
            runtime.dropped_agents().ended().await;
            return Restart::Shutdown;
        };
        match opened {
            Ok(running) => return Restart::Running(running),
            Err(error) if is_lasting(&error) => return Restart::Failed(error),
            Err(error) => reason = error.to_string(),
        }
    }
}

fn transient_session_load_error(error: &Error) -> bool {
    matches!(
        error,
        Error::Agent(
            crewdeck_acp::Error::Rpc { .. }
                | crewdeck_acp::Error::ModelRefused { .. }
                | crewdeck_acp::Error::Io(_)
                | crewdeck_acp::Error::Spawn(_)
                | crewdeck_acp::Error::Closed
        )
    )
}

fn is_lasting(error: &Error) -> bool {
    matches!(
        error,
        Error::Agent(
            crewdeck_acp::Error::SignInRequired { .. }
                | crewdeck_acp::Error::NotInstalled { .. }
                | crewdeck_acp::Error::BuiltInToolsUnsupported { .. }
                | crewdeck_acp::Error::ToolsNotLimited { .. }
        )
    )
}

fn retry_delay_ms(attempt: u32) -> i64 {
    let delay = TURN_RETRY_DELAY.saturating_mul(2_u32.saturating_pow(attempt.saturating_sub(1)));
    i64::try_from(delay.as_millis()).unwrap_or(i64::MAX)
}

fn next_backoff(delay: Duration) -> Duration {
    delay.saturating_mul(2).min(MAX_RESTART_DELAY)
}

async fn finish_session<S>(running: RunningSession<S>, mcp: &Arc<McpServer>, mid_turn: bool)
where
    S: AgentSession,
{
    running.events.abort();
    mcp.revoke(running.grant);
    let session = running.session;
    let result = if mid_turn {
        session.detach().await
    } else {
        session.close().await.map(|_| ())
    };
    if let Err(error) = result {
        tracing::warn!(%error, "assistant session cleanup failed");
    }
}

async fn fatal_stop<S>(
    running: RunningSession<S>,
    mcp: &Arc<McpServer>,
    events: &broadcast::Sender<AssistantEvent>,
    error: Error,
) -> Error
where
    S: AgentSession,
{
    finish_session(running, mcp, false).await;
    stopped(events, error)
}

fn with_comment_result(
    reader: &Reader,
    mut action: TurnAction,
) -> crewdeck_store::Result<TurnAction> {
    if let ActionKind::CommentedOnTicket { write, result } = &mut action.kind {
        *result = reader.ticket_write(*write)?.and_then(|write| write.result);
    }
    Ok(action)
}

async fn gather_context(
    store: &Arc<Store>,
    message: &InboxMessage,
    fresh: bool,
    attempted: Vec<TurnAction>,
) -> Result<RenderContext> {
    let store = Arc::clone(store);
    let message = message.clone();
    tokio::task::spawn_blocking(move || {
        let reader = store.reader()?;
        let mut open_tasks = Vec::new();
        let mut open_cards = Vec::new();
        if fresh {
            for project in reader.projects()? {
                for task in reader.tasks(project.id)? {
                    if matches!(
                        task.state,
                        crewdeck_types::TaskState::Done
                            | crewdeck_types::TaskState::Failed
                            | crewdeck_types::TaskState::Cancelled
                    ) {
                        continue;
                    }
                    let session = reader.sessions(task.id)?.into_iter().find(|session| {
                        matches!(
                            session.state,
                            crewdeck_types::SessionState::Active
                                | crewdeck_types::SessionState::Dead
                        )
                    });
                    open_tasks.push((KeyedTask::new(task, Some(&project)), session));
                }
            }
            for card in reader.open_cards()? {
                let task = reader
                    .task(card.task_id)?
                    .map(|task| KeyedTask::load(&reader, task))
                    .transpose()?;
                open_cards.push((card, task));
            }
        }
        let mut project = None;
        let mut task = None;
        let mut session = None;
        let mut in_cloud = false;
        let mut review_recorded = false;
        let mut pinned_reviewer_refused = false;
        let mut card = None;
        let mut local_merge_refusal = None;
        let mut rebase_target = None;
        let mut refused_on_second_target = false;
        let mut batch = None;
        let mut saved = None;
        let mut saved_from = None;
        let mut moved = None;
        let mut unplaced_attachments = Vec::new();
        match &message.body {
            InboxMessageBody::UserMessage { project_id, .. } => {
                project = reader.project(*project_id)?;
                unplaced_attachments = reader.unplaced_attachments(*project_id, message.seq)?;
            }
            InboxMessageBody::CrewReport { session_id, .. }
            | InboxMessageBody::ReviewReported { session_id, .. }
            | InboxMessageBody::CardPosted { session_id, .. }
            | InboxMessageBody::StatusReported { session_id, .. }
            | InboxMessageBody::PermissionRequested { session_id, .. }
            | InboxMessageBody::SessionDied { session_id, .. } => {
                session = reader.session(*session_id)?;
                if let Some(found) = &session {
                    task = reader.task(found.task_id)?;
                    if found.role == crewdeck_types::SessionRole::Reviewer {
                        let events = reader.events(found.task_id)?;
                        let asked = events.iter().find_map(|event| match &event.kind {
                            TaskEventKind::ReviewRequested {
                                session_id: requested,
                                request,
                            } if requested == session_id => request.asked_model.as_deref(),
                            _ => None,
                        });
                        pinned_reviewer_refused = reader
                            .session_model_identities(found.task_id)?
                            .was_refused(session_id)
                            && task
                                .as_ref()
                                .map(|task| reader.project(task.project_id))
                                .transpose()?
                                .flatten()
                                .is_some_and(|project| {
                                    asked.is_some()
                                        && project.reviewer_model.as_deref().map(str::trim) == asked
                                });
                        review_recorded = events.iter().any(|event| {
                            matches!(
                                &event.kind,
                                TaskEventKind::Reviewed {
                                    session_id: reviewed_by,
                                    ..
                                } if reviewed_by == session_id
                            )
                        });
                    }
                }
            }
            InboxMessageBody::DecisionAnswered {
                task_id, card_id, ..
            } => {
                task = reader.task(*task_id)?;
                let sessions = reader.sessions(*task_id)?;
                let events = reader.events(*task_id)?;
                session = open_crew_session(&sessions).cloned();
                if let Some(found) = &task
                    && let Some(project) = reader.project(found.project_id)?
                {
                    in_cloud = works_in_cloud(&project, &sessions, &events);
                }
                let requests = reader.task_pull_requests(*task_id)?;
                let first = first_target(&events, &requests);
                let is_first = |base: &str| first.is_none_or(|first| first == base);
                refused_on_second_target = events.iter().any(|event| {
                    matches!(
                        &event.kind,
                        TaskEventKind::LocalMergeCardPosted { card_id: posted, base, .. }
                            if posted == card_id && !is_first(base)
                    )
                });
                if !in_cloud {
                    rebase_target = events.iter().rev().find_map(|event| match &event.kind {
                        TaskEventKind::LocalMergeCardPosted { base, .. } if is_first(base) => {
                            Some(base.clone())
                        }
                        _ => None,
                    });
                }
                local_merge_refusal = events.into_iter().find_map(|event| match event.kind {
                    TaskEventKind::LocalMergeRefused {
                        card_id: refused,
                        reason,
                        ..
                    } if refused == *card_id => Some(reason),
                    _ => None,
                });
            }
            InboxMessageBody::ChecksEnded { task_id, .. } => {
                task = reader.task(*task_id)?;
                session = open_crew_session(&reader.sessions(*task_id)?).cloned();
            }
            InboxMessageBody::TaskStartedAgain { task_id } => {
                task = reader.task(*task_id)?;
                let events = reader.events(*task_id)?;
                saved = saved_start(&events).cloned();
                moved = moved_here(&events).cloned();
                if let Some(saved) = &saved {
                    saved_from = reader
                        .task(saved.from_task_id)?
                        .map(|task| KeyedTask::load(&reader, task))
                        .transpose()?;
                }
            }
            InboxMessageBody::UserText { .. } | InboxMessageBody::TimerFired { .. } => {}
        }
        match &message.body {
            InboxMessageBody::ReviewReported { review, .. } => {
                if let Some(task) = &task
                    && let Some(found) = reader.merge_batch_led_by(task.id, &review.head)?
                {
                    batch = Some(BatchContext::load(&reader, &found)?);
                }
            }
            InboxMessageBody::DecisionAnswered { card_id, .. } => {
                if let Some(found) = reader.merge_batch_on_card(*card_id)? {
                    batch = Some(BatchContext::load(&reader, &found)?);
                }
            }
            _ => {}
        }
        match &message.body {
            InboxMessageBody::CardPosted { card_id, .. }
            | InboxMessageBody::PermissionRequested { card_id, .. }
            | InboxMessageBody::DecisionAnswered { card_id, .. } => {
                card = reader.card_for_agents(*card_id)?;
            }
            _ => {}
        }
        let task = task
            .map(|task| KeyedTask::load(&reader, task))
            .transpose()?;
        let prior_tasks = reader
            .tasks_from_message(message.id)?
            .into_iter()
            .map(|task| KeyedTask::load(&reader, task))
            .collect::<crewdeck_store::Result<Vec<_>>>()?;
        let mut earlier_actions = Vec::new();
        for action in reader.assistant_actions(message.id)? {
            let kind: ActionKind = serde_json::from_value(action.action).map_err(|error| {
                crewdeck_store::Error::Corrupt(format!("assistant action body: {error}"))
            })?;
            let action = TurnAction {
                task_id: action.task_id,
                kind,
                confirmed: action.confirmed,
            };
            earlier_actions.push(with_comment_result(&reader, action)?);
        }
        for action in attempted {
            let action = with_comment_result(&reader, action)?;
            if !earlier_actions.contains(&action) {
                earlier_actions.push(action);
            }
        }
        let mut action_tasks = Vec::new();
        for task_id in changed_tasks(&earlier_actions) {
            if let Some(task) = reader.task(task_id)? {
                action_tasks.push(KeyedTask::load(&reader, task)?);
            }
        }
        Ok(RenderContext {
            unplaced_attachments,
            message,
            project,
            task,
            session,
            saved,
            saved_from,
            moved,
            in_cloud,
            review_recorded,
            pinned_reviewer_refused,
            card,
            local_merge_refusal,
            rebase_target,
            refused_on_second_target,
            batch,
            local_merge_failure: None,
            local_merge_outcome: None,
            pull_request_answer: None,
            joint_outcome: None,
            overtaken_tasks: Vec::new(),
            cloud_reload_answer: None,
            checks_news: None,
            ticket_news: None,
            prior_tasks,
            earlier_actions,
            action_tasks,
            redelivered: false,
            open_tasks,
            open_cards,
        })
    })
    .await?
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use crewdeck_types::{TaskId, TicketWriteId, TicketWriteResult};

    use super::{ActionKind, TurnAction, action_reply, fallback_reply};

    #[test]
    fn review_wait_fallbacks_do_not_claim_the_task_was_settled() {
        let task_id = TaskId::new();
        let started = [TurnAction {
            task_id,
            kind: ActionKind::WaitedForReview { started: true },
            confirmed: true,
        }];
        assert_eq!(
            action_reply(&started).as_deref(),
            Some("Started the independent review.")
        );
        let waiting = [TurnAction {
            task_id,
            kind: ActionKind::WaitedForReview { started: false },
            confirmed: true,
        }];
        assert_eq!(
            action_reply(&waiting).as_deref(),
            Some("The independent review is still running.")
        );
    }

    #[test]
    fn a_task_with_the_tester_is_not_called_settled_or_waiting_for_a_merge() {
        for (kind, reply) in [
            (
                ActionKind::WaitingForTester,
                "The work is with the tester; its card waits for what the tester says.",
            ),
            (
                ActionKind::AskedAboutUntestedWork,
                "No tester has this work; a card asks how to go on.",
            ),
        ] {
            let waiting = [TurnAction {
                task_id: TaskId::new(),
                kind,
                confirmed: true,
            }];
            assert_eq!(action_reply(&waiting).as_deref(), Some(reply));
        }
    }

    #[test]
    fn a_comment_is_called_added_only_when_it_is_known_to_be_on_the_ticket() {
        let task_id = TaskId::new();
        let action = |kind| TurnAction {
            task_id,
            kind,
            confirmed: true,
        };
        for (result, reply) in [
            (
                Some(TicketWriteResult::Sent),
                "Added a comment to the task's ticket.",
            ),
            (
                Some(TicketWriteResult::Refused),
                "The comment is not on the task's ticket; the history of the task says why.",
            ),
            (
                Some(TicketWriteResult::Failed),
                "The comment is not on the task's ticket; the history of the task says why.",
            ),
            (
                None,
                "It is not known yet whether the comment reached the task's ticket; the history of the task will say so.",
            ),
        ] {
            let comment = action(ActionKind::CommentedOnTicket {
                write: TicketWriteId::new(),
                result,
            });
            assert_eq!(
                fallback_reply(Vec::new(), std::slice::from_ref(&comment)).as_deref(),
                Some(reply)
            );
            let linked = action(ActionKind::LinkedTicket { ticket: 4312 });
            let both = fallback_reply(Vec::new(), &[linked, comment]).unwrap();
            assert!(
                both.starts_with("Linked the task to ticket 4312."),
                "{both}"
            );
            assert_eq!(
                both.ends_with(reply),
                result != Some(TicketWriteResult::Sent),
                "{both}"
            );
        }
    }
}
