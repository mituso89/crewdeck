use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use crewdeck_acp::{AgentSession, Error as AcpError, SessionEvent, SteerMode, StopReason};
use crewdeck_git::{Git, SyncOutcome, TaskWorktree};
use crewdeck_inbox::Inbox;
use crewdeck_mcp::{GrantId, McpServer};
use crewdeck_store::Store;
use crewdeck_types::{
    AgentSessionId, InboxMessage, InboxMessageBody, InboxMessageId, InboxRecipient,
    LocalMergeAction, SessionRole, TaskEventKind,
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::{CrewEvent, MAX_DELIVERY_ATTEMPTS, delivery_limit_reason};

const MAX_REPORT_CHARS: usize = 8_000;
const REPORT_CUT_PREFIX: &str = "...(earlier reply cut)\n";

pub(crate) struct LiveSession<S> {
    pub(crate) session: S,
    pub(crate) role: SessionRole,
    pub(crate) grant: GrantId,
    pub(crate) control: mpsc::UnboundedSender<()>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) driver: JoinHandle<()>,
}

pub(crate) enum Slot<S> {
    Starting(CancellationToken),
    Live(LiveSession<S>),
}

pub(crate) struct Registry<S> {
    state: Mutex<RegistryState<S>>,
    pub(crate) changed: Notify,
}

pub(crate) struct RegistryState<S> {
    pub(crate) sessions: HashMap<AgentSessionId, Slot<S>>,
    shutting_down: bool,
}

impl<S> Registry<S> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(RegistryState {
                sessions: HashMap::new(),
                shutting_down: false,
            }),
            changed: Notify::new(),
        }
    }
}

pub(crate) type LiveMap<S> = Arc<Registry<S>>;

pub(crate) fn lock<S>(live: &LiveMap<S>) -> MutexGuard<'_, RegistryState<S>> {
    live.state.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) enum Reserve<S> {
    Reserved(Reservation<S>),
    Live,
    Starting,
    ShuttingDown,
}

pub(crate) struct Reservation<S> {
    live: LiveMap<S>,
    session_id: AgentSessionId,
    cancellation: CancellationToken,
    armed: bool,
}

pub(crate) fn reserve<S>(live: &LiveMap<S>, session_id: AgentSessionId) -> Reserve<S> {
    let mut state = lock(live);
    if state.shutting_down {
        return Reserve::ShuttingDown;
    }
    match state.sessions.get(&session_id) {
        Some(Slot::Live(_)) => Reserve::Live,
        Some(Slot::Starting(_)) => Reserve::Starting,
        None => {
            let cancellation = CancellationToken::new();
            state
                .sessions
                .insert(session_id, Slot::Starting(cancellation.clone()));
            Reserve::Reserved(Reservation {
                live: Arc::clone(live),
                session_id,
                cancellation,
                armed: true,
            })
        }
    }
}

pub(crate) enum Claim<S> {
    Claimed(Reservation<S>, Option<LiveSession<S>>),
    Starting,
    ShuttingDown,
}

pub(crate) fn claim<S>(live: &LiveMap<S>, session_id: AgentSessionId) -> Claim<S> {
    let mut state = lock(live);
    if state.shutting_down {
        return Claim::ShuttingDown;
    }
    if matches!(state.sessions.get(&session_id), Some(Slot::Starting(_))) {
        return Claim::Starting;
    }
    let cancellation = CancellationToken::new();
    let current = match state
        .sessions
        .insert(session_id, Slot::Starting(cancellation.clone()))
    {
        Some(Slot::Live(session)) => Some(session),
        _ => None,
    };
    Claim::Claimed(
        Reservation {
            live: Arc::clone(live),
            session_id,
            cancellation,
            armed: true,
        },
        current,
    )
}

pub(crate) struct Drained<S> {
    pub(crate) live: Vec<(AgentSessionId, LiveSession<S>)>,
    pub(crate) starting: bool,
}

pub(crate) fn drain_for_shutdown<S>(live: &LiveMap<S>) -> Drained<S> {
    let mut state = lock(live);
    state.shutting_down = true;
    let mut drained = Drained {
        live: Vec::new(),
        starting: false,
    };
    for (session_id, slot) in std::mem::take(&mut state.sessions) {
        match slot {
            Slot::Live(session) => {
                session.stop.store(true, Ordering::SeqCst);
                drained.live.push((session_id, session));
            }
            Slot::Starting(cancellation) => {
                cancellation.cancel();
                drained.starting = true;
                state
                    .sessions
                    .insert(session_id, Slot::Starting(cancellation));
            }
        }
    }
    drained
}

impl<S> Reservation<S> {
    pub(crate) fn session_id(&self) -> AgentSessionId {
        self.session_id
    }

    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    pub(crate) fn fill(mut self, session: LiveSession<S>) -> Result<(), Refused<S>> {
        let mut state = lock(&self.live);
        if state.shutting_down {
            drop(state);
            return Err(Refused {
                reservation: self,
                session,
            });
        }
        state.sessions.insert(self.session_id, Slot::Live(session));
        drop(state);
        self.armed = false;
        self.live.changed.notify_waiters();
        Ok(())
    }
}

pub(crate) struct Refused<S> {
    pub(crate) reservation: Reservation<S>,
    pub(crate) session: LiveSession<S>,
}

impl<S> Drop for Reservation<S> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        {
            let mut state = lock(&self.live);
            if matches!(
                state.sessions.get(&self.session_id),
                Some(Slot::Starting(_))
            ) {
                state.sessions.remove(&self.session_id);
            }
        }
        self.live.changed.notify_waiters();
    }
}

pub(crate) fn remove_if_owned<S>(
    live: &LiveMap<S>,
    session_id: AgentSessionId,
    stop: &Arc<AtomicBool>,
) {
    let mut state = lock(live);
    if let Some(Slot::Live(entry)) = state.sessions.get(&session_id)
        && Arc::ptr_eq(&entry.stop, stop)
    {
        state.sessions.remove(&session_id);
    }
}

pub(crate) struct CloudSync {
    pub(crate) git: Git,
    pub(crate) worktree: TaskWorktree,
}

pub(crate) struct DriverParts<S> {
    pub(crate) session_id: AgentSessionId,
    pub(crate) session: S,
    pub(crate) role: SessionRole,
    pub(crate) events: mpsc::UnboundedReceiver<SessionEvent>,
    pub(crate) grant: GrantId,
    pub(crate) control: mpsc::UnboundedReceiver<()>,
    pub(crate) start: oneshot::Receiver<()>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) store: Arc<Store>,
    pub(crate) inbox: Inbox,
    pub(crate) mcp: Arc<McpServer>,
    pub(crate) live: LiveMap<S>,
    pub(crate) crew_events: broadcast::Sender<CrewEvent>,
    pub(crate) steer: SteerMode,
    pub(crate) cloud_sync: Option<CloudSync>,
}

struct DriverContext<S> {
    session_id: AgentSessionId,
    session: S,
    role: SessionRole,
    grant: GrantId,
    store: Arc<Store>,
    inbox: Inbox,
    mcp: Arc<McpServer>,
    live: LiveMap<S>,
    crew_events: broadcast::Sender<CrewEvent>,
    steer: SteerMode,
    stop: Arc<AtomicBool>,
    cloud_sync: Option<CloudSync>,
}

struct Completion {
    message_id: InboxMessageId,
    result: crewdeck_acp::Result<crewdeck_acp::TurnOutcome>,
}

type PromptFuture =
    Pin<Box<dyn Future<Output = crewdeck_acp::Result<crewdeck_acp::TurnOutcome>> + Send>>;

struct InFlight {
    message_id: InboxMessageId,
    future: PromptFuture,
}

pub(crate) fn emit(sender: &broadcast::Sender<CrewEvent>, event: CrewEvent) {
    if sender.receiver_count() == 0 {
        return;
    }
    if let Err(error) = sender.send(event) {
        tracing::warn!(%error, "crew event receiver lagged behind");
    }
}

pub(crate) async fn run_driver<S>(parts: DriverParts<S>)
where
    S: AgentSession + Clone + 'static,
{
    let context = DriverContext {
        session_id: parts.session_id,
        session: parts.session,
        role: parts.role,
        grant: parts.grant,
        store: parts.store,
        inbox: parts.inbox,
        mcp: parts.mcp,
        live: parts.live,
        crew_events: parts.crew_events,
        steer: parts.steer,
        stop: parts.stop,
        cloud_sync: parts.cloud_sync,
    };
    let mut control_rx = parts.control;
    if parts.start.await.is_err() {
        tracing::warn!(session_id = %context.session_id, "session driver was dropped before it started");
        return;
    }
    let mut events = Some(parts.events);
    let death_session = context.session.clone();
    let mut death = tokio::spawn(async move { death_session.wait_closed().await });
    let mut inbox_changes = context.store.subscribe_inbox();
    let mut in_flight = Vec::<InFlight>::new();
    let mut ready = VecDeque::<Completion>::new();
    let mut reply = crewdeck_acp::MessageText::default();
    let recipient = InboxRecipient::CrewSession {
        session_id: context.session_id,
    };
    if try_deliver(&context, &recipient, &mut in_flight, &mut ready, &mut reply).await {
        return;
    }

    loop {
        let mut stop = false;
        while let Some(completion) = ready.pop_front() {
            drain_events(&mut events, &context, &mut reply);
            if handle_completion(
                completion,
                &context,
                &mut in_flight,
                &reply,
                &mut control_rx,
            )
            .await
            {
                stop = true;
                break;
            }
        }
        if stop {
            break;
        }

        let event_recv = async {
            match &mut events {
                Some(events) => events.recv().await,
                None => std::future::pending().await,
            }
        };
        let deliver = tokio::select! {
            stopped = control_rx.recv() => {
                if stopped.is_none() {
                    unexpected_exit(&context, "session driver control channel closed").await;
                }
                break;
            }
            _ = &mut death => {
                if !context.stop.load(Ordering::SeqCst) {
                    mark_dead(&context, "the agent process exited".to_owned()).await;
                }
                break;
            }
            event = event_recv => {
                match event {
                    Some(event) => record_event(&context, event, &mut reply),
                    None => events = None,
                }
                false
            }
            completion = poll_in_flight(&mut in_flight) => {
                drain_events(&mut events, &context, &mut reply);
                if handle_completion(
                    completion,
                    &context,
                    &mut in_flight,
                    &reply,
                    &mut control_rx,
                )
                .await
                {
                    break;
                }
                true
            }
            changed = inbox_changes.changed() => {
                if changed.is_err() {
                    unexpected_exit(&context, "session inbox watch closed").await;
                    break;
                }
                true
            }
        };
        if deliver
            && try_deliver(&context, &recipient, &mut in_flight, &mut ready, &mut reply).await
        {
            break;
        }
    }
}

fn record_event<S>(
    context: &DriverContext<S>,
    event: SessionEvent,
    reply: &mut crewdeck_acp::MessageText,
) {
    reply.push_event(&event);
    emit(
        &context.crew_events,
        CrewEvent::Session {
            session_id: context.session_id,
            event,
        },
    );
}

fn drain_events<S>(
    events: &mut Option<mpsc::UnboundedReceiver<SessionEvent>>,
    context: &DriverContext<S>,
    reply: &mut crewdeck_acp::MessageText,
) {
    let Some(mut receiver) = events.take() else {
        return;
    };
    let mut closed = false;
    loop {
        match receiver.try_recv() {
            Ok(event) => record_event(context, event, reply),
            Err(mpsc::error::TryRecvError::Empty) => break,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                closed = true;
                break;
            }
        }
    }
    if !closed {
        *events = Some(receiver);
    }
}

async fn handle_completion<S>(
    completion: Completion,
    context: &DriverContext<S>,
    in_flight: &mut [InFlight],
    reply: &crewdeck_acp::MessageText,
    control: &mut mpsc::UnboundedReceiver<()>,
) -> bool
where
    S: AgentSession + Clone + 'static,
{
    match completion.result {
        Ok(outcome) => {
            crewdeck_types::crash_point("crew.turn.before-ack");
            let mut stopped = false;
            let acknowledged = if in_flight.is_empty() {
                let mut report = report_text(reply.as_str(), outcome.stop_reason);
                if let Some(sync) = &context.cloud_sync {
                    let fetched = tokio::select! {
                        fetched = sync.git.fetch_task_branch(&sync.worktree) => Some(fetched),
                        _ = control.recv() => None,
                    };
                    stopped = fetched.is_none();
                    let line = cloud_sync_line(context, sync, fetched).await;
                    report = format!("{report}\n\n{line}");
                }
                context
                    .inbox
                    .acknowledge_with_crew_report(completion.message_id, context.session_id, report)
                    .await
                    .map(|_| ())
            } else {
                context
                    .inbox
                    .acknowledge(completion.message_id)
                    .await
                    .map(|_| ())
            };
            if let Err(error) = acknowledged {
                tracing::warn!(%error, session_id = %context.session_id, "crew message acknowledgement failed");
            } else {
                emit(
                    &context.crew_events,
                    CrewEvent::MessageDelivered {
                        session_id: context.session_id,
                        message_id: completion.message_id,
                    },
                );
            }
            if in_flight.is_empty() {
                emit(
                    &context.crew_events,
                    CrewEvent::TurnEnded {
                        session_id: context.session_id,
                        outcome,
                    },
                );
            }
            return stopped;
        }
        Err(AcpError::Closed) => {}
        Err(error @ AcpError::SignInRequired { .. }) => {
            context.stop.store(true, Ordering::SeqCst);
            let reason = format!("sign-in required: {error}");
            mark_dead(context, reason).await;
            let reviewer = context.role == SessionRole::Reviewer;
            let result = if reviewer {
                context.session.clone().close().await.map(|_| ())
            } else {
                context.session.clone().detach().await
            };
            if let Err(finish_error) = result {
                let operation = if reviewer { "close" } else { "detach" };
                tracing::warn!(%finish_error, session_id = %context.session_id, operation, "sign-in session finish failed");
            }
            return true;
        }
        Err(error) => {
            let text = error.to_string();
            if let Err(report_error) = context
                .inbox
                .acknowledge_with_crew_report(
                    completion.message_id,
                    context.session_id,
                    text.clone(),
                )
                .await
            {
                tracing::warn!(%report_error, session_id = %context.session_id, "crew failure report failed");
            }
            emit(
                &context.crew_events,
                CrewEvent::TurnFailed {
                    session_id: context.session_id,
                    error: text,
                },
            );
        }
    }
    false
}

fn report_text(reply: &str, stop_reason: StopReason) -> String {
    let trimmed = reply.trim();
    let report = if trimmed.is_empty() {
        format!(
            "The crewmate's turn ended ({}) without a reply.",
            stop_reason_text(stop_reason)
        )
    } else if stop_reason == StopReason::EndTurn {
        trimmed.to_owned()
    } else {
        format!(
            "{trimmed}\n\nThe turn ended because of {}.",
            stop_reason_text(stop_reason)
        )
    };
    cap_report(&report)
}

async fn cloud_sync_line<S>(
    context: &DriverContext<S>,
    sync: &CloudSync,
    fetched: Option<crewdeck_git::Result<Option<String>>>,
) -> String {
    let branch = &sync.worktree.branch;
    let head = match fetched {
        None => {
            return format!(
                "crewdeck stopped this worker before it could fetch {branch}; the pushed work is still on origin."
            );
        }
        Some(Ok(None)) => {
            return format!("The cloud worker did not push {branch}; nothing came back.");
        }
        Some(Err(error)) => return format!("crewdeck could not fetch {branch}: {error}"),
        Some(Ok(Some(head))) => head,
    };
    let applied = match requested_rebase_bases(context, sync).await {
        Ok(bases) => sync
            .git
            .apply_task_branch(&sync.worktree, &head, &bases)
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    let short: String = head.chars().take(12).collect();
    match applied {
        Ok(SyncOutcome::Updated { .. }) => {
            format!("crewdeck fetched {branch} at {short} into the task worktree.")
        }
        Ok(SyncOutcome::Rebased { kept_ref, .. }) => format!(
            "crewdeck fetched the rebased {branch} at {short} into the task worktree; the commits from before the rebase are kept at {kept_ref}."
        ),
        Ok(SyncOutcome::Unchanged) => format!("{branch} on origin has no new commits."),
        Ok(SyncOutcome::Diverged) => format!(
            "{branch} on origin does not fast-forward the local task branch, and it is not a rebase that crewdeck asked for; crewdeck left the worktree unchanged."
        ),
        Err(error) => format!(
            "crewdeck fetched {branch} at {short} but could not update the task worktree: {error}"
        ),
    }
}

async fn requested_rebase_bases<S>(
    context: &DriverContext<S>,
    sync: &CloudSync,
) -> crate::Result<Vec<String>> {
    let store = Arc::clone(&context.store);
    let task_id = sync.worktree.task_id;
    let events = tokio::task::spawn_blocking(move || store.reader()?.events(task_id)).await??;
    let mut bases = Vec::new();
    let mut land_refused = false;
    for event in events {
        match event.kind {
            TaskEventKind::LocalMergeCardPosted {
                base_head: Some(base_head),
                ..
            } => bases.push(base_head),
            TaskEventKind::LocalMergeRefused {
                action: LocalMergeAction::Land,
                ..
            } => land_refused = true,
            _ => {}
        }
    }
    if land_refused {
        let base_head = sync
            .git
            .require_base_head(&sync.worktree.base)
            .await
            .map_err(|source| crate::Error::Cloud { task_id, source })?;
        bases.push(base_head);
    }
    Ok(bases)
}

fn stop_reason_text(reason: StopReason) -> &'static str {
    match reason {
        StopReason::EndTurn => "end turn",
        StopReason::MaxTokens => "max tokens",
        StopReason::MaxTurnRequests => "max turn requests",
        StopReason::Refusal => "refusal",
        StopReason::Cancelled => "cancelled",
    }
}

fn cap_report(report: &str) -> String {
    if report.chars().count() <= MAX_REPORT_CHARS {
        return report.to_owned();
    }
    let keep = MAX_REPORT_CHARS - REPORT_CUT_PREFIX.chars().count();
    let skip = report.chars().count() - keep;
    let start = report
        .char_indices()
        .nth(skip)
        .map(|(index, _)| index)
        .unwrap_or(report.len());
    format!("{REPORT_CUT_PREFIX}{}", &report[start..])
}

async fn try_deliver<S>(
    context: &DriverContext<S>,
    recipient: &InboxRecipient,
    in_flight: &mut Vec<InFlight>,
    ready: &mut VecDeque<Completion>,
    reply: &mut crewdeck_acp::MessageText,
) -> bool
where
    S: AgentSession + Clone + 'static,
{
    let pending = match context.inbox.unacknowledged(recipient).await {
        Ok(pending) => pending,
        Err(error) => {
            tracing::warn!(%error, session_id = %context.session_id, "crew inbox read failed");
            return false;
        }
    };
    let mut deliverable = Vec::new();
    for message in pending {
        if in_flight.iter().any(|item| item.message_id == message.id) {
            continue;
        }
        if message.delivery_attempts >= MAX_DELIVERY_ATTEMPTS {
            stop_after_delivery_attempts(context, &message).await;
            return true;
        }
        match message_text(&message) {
            Some(text) => deliverable.push((message.id, text, message.delivery_attempts > 0)),
            None => {
                tracing::warn!(session_id = %context.session_id, message_id = %message.id, "unsupported crew inbox message");
                if let Err(error) = context.inbox.acknowledge(message.id).await {
                    tracing::warn!(%error, session_id = %context.session_id, "unsupported crew message acknowledgement failed");
                }
            }
        }
    }
    if deliverable.is_empty() {
        return false;
    }
    if in_flight.is_empty() {
        reply.clear();
        let (message_id, text, redelivered) = deliverable.remove(0);
        if !send_prompt(
            context,
            message_id,
            text,
            redelivered,
            false,
            in_flight,
            ready,
        )
        .await
        {
            return true;
        }
        if context.steer != SteerMode::Merge {
            return false;
        }
    }
    if context.steer == SteerMode::Merge {
        for (message_id, text, redelivered) in deliverable {
            if !send_prompt(
                context,
                message_id,
                text,
                redelivered,
                true,
                in_flight,
                ready,
            )
            .await
            {
                return true;
            }
        }
    }
    false
}

async fn stop_after_delivery_attempts<S>(context: &DriverContext<S>, message: &InboxMessage)
where
    S: AgentSession + Clone + 'static,
{
    context.stop.store(true, Ordering::SeqCst);
    let reason = delivery_limit_reason(message);
    mark_dead(context, reason).await;
    if let Err(error) = context.session.clone().detach().await {
        tracing::warn!(%error, session_id = %context.session_id, "delivery-limited session detach failed");
    }
}

async fn delivery_write_failed<S>(context: &DriverContext<S>, error: &crewdeck_store::Error)
where
    S: AgentSession + Clone + 'static,
{
    context.stop.store(true, Ordering::SeqCst);
    let reason = format!("crewdeck could not record an inbox delivery: {error}");
    mark_dead(context, reason).await;
    if let Err(detach_error) = context.session.clone().detach().await {
        tracing::warn!(%detach_error, session_id = %context.session_id, "delivery-error session detach failed");
    }
}

async fn send_prompt<S>(
    context: &DriverContext<S>,
    message_id: InboxMessageId,
    text: String,
    redelivered: bool,
    steer: bool,
    in_flight: &mut Vec<InFlight>,
    ready: &mut VecDeque<Completion>,
) -> bool
where
    S: AgentSession + Clone + 'static,
{
    if let Err(error) = context
        .store
        .writer()
        .start_inbox_delivery(message_id)
        .await
    {
        tracing::warn!(%error, session_id = %context.session_id, message_id = %message_id, "crew inbox delivery recording failed");
        delivery_write_failed(context, &error).await;
        return false;
    }
    let text = if redelivered {
        format!(
            "An earlier attempt to deliver this message did not finish. Check the worktree for work already done before repeating anything.\n\n{text}"
        )
    } else {
        text
    };
    let session = context.session.clone();
    let future = Box::pin(async move {
        if steer {
            session.steer(text).await
        } else {
            session.prompt(text).await
        }
    });
    let mut item = InFlight { message_id, future };
    let result = std::future::poll_fn(|task_context| {
        Poll::Ready(match item.future.as_mut().poll(task_context) {
            Poll::Ready(result) => Some(result),
            Poll::Pending => None,
        })
    })
    .await;
    match result {
        Some(result) => ready.push_back(Completion { message_id, result }),
        None => in_flight.push(item),
    }
    true
}

async fn poll_in_flight(in_flight: &mut Vec<InFlight>) -> Completion {
    std::future::poll_fn(|task_context| {
        let mut index = 0;
        while index < in_flight.len() {
            if let Poll::Ready(result) = in_flight[index].future.as_mut().poll(task_context) {
                let item = in_flight.remove(index);
                return Poll::Ready(Completion {
                    message_id: item.message_id,
                    result,
                });
            }
            index += 1;
        }
        Poll::Pending
    })
    .await
}

fn message_text(message: &InboxMessage) -> Option<String> {
    match &message.body {
        InboxMessageBody::UserText { text } => Some(text.clone()),
        InboxMessageBody::TimerFired { payload, .. } => Some(payload.clone()),
        InboxMessageBody::CrewReport { report, .. } => Some(report.clone()),
        _ => None,
    }
}

async fn unexpected_exit<S>(context: &DriverContext<S>, reason: &'static str) {
    if context.stop.load(Ordering::SeqCst) {
        return;
    }
    remove_if_owned(&context.live, context.session_id, &context.stop);
    tracing::warn!(session_id = %context.session_id, reason);
}

async fn mark_dead<S>(context: &DriverContext<S>, reason: String) {
    if let Err(error) = context
        .store
        .writer()
        .set_session_state(
            context.session_id,
            crewdeck_types::SessionState::Dead,
            Some(reason.clone()),
        )
        .await
    {
        tracing::warn!(%error, session_id = %context.session_id, "session death could not be recorded");
    }
    context.mcp.revoke(context.grant);
    remove_if_owned(&context.live, context.session_id, &context.stop);
    emit(
        &context.crew_events,
        CrewEvent::SessionDied {
            session_id: context.session_id,
            reason,
        },
    );
}
