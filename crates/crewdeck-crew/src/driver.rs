use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use crewdeck_acp::{
    AgentSession, Error as AcpError, Prompt, PromptPart, SessionEvent, SteerMode, StopReason,
};
use crewdeck_git::SyncOutcome;
use crewdeck_inbox::Inbox;
use crewdeck_mcp::{GrantId, McpServer};
use crewdeck_store::Store;
use crewdeck_types::{
    AgentSessionId, Attachment, InboxMessage, InboxMessageBody, InboxMessageId, InboxRecipient,
    SessionRole,
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::attachments::{AttachmentReader, attachment_parts, has_picture, with_list};
use crate::cloud::CloudSync;
use crate::error::{builder_stopped_reason, reviewer_stopped_reason};
use crate::{CrewEvent, MAX_DELIVERY_ATTEMPTS, delivery_limit_reason, error_chain};

const MAX_REPORT_CHARS: usize = 8_000;
const REPORT_CUT_PREFIX: &str = "...(earlier reply cut)\n";

pub(crate) struct LiveSession<S> {
    pub(crate) session: S,
    pub(crate) role: SessionRole,
    pub(crate) grant: GrantId,
    pub(crate) control: mpsc::UnboundedSender<()>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) driver: JoinHandle<Vec<InboxMessageId>>,
}

pub(crate) enum Slot<S> {
    Starting(CancellationToken),
    Live(LiveSession<S>),
}

pub(crate) struct Registry<S> {
    state: Mutex<RegistryState<S>>,
    pub(crate) changed: Notify,
    pub(crate) deliveries_stopped: AtomicBool,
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
            deliveries_stopped: AtomicBool::new(false),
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

impl<S> DriverContext<S> {
    fn deliveries_blocked(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.live.deliveries_stopped.load(Ordering::SeqCst)
    }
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

const AGENT_EXITED: &str = "the agent process exited";

pub(crate) async fn run_driver<S>(parts: DriverParts<S>) -> Vec<InboxMessageId>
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
        return Vec::new();
    }
    let mut events = Some(parts.events);
    let death_session = context.session.clone();
    let mut death = tokio::spawn(async move { death_session.wait_closed().await });
    let mut inbox_changes = context.store.subscribe_inbox();
    let mut in_flight = Vec::<InFlight>::new();
    let mut ready = VecDeque::<Completion>::new();
    let mut interrupted = Vec::new();
    let mut reply = crewdeck_acp::MessageText::default();
    let recipient = InboxRecipient::CrewSession {
        session_id: context.session_id,
    };
    if try_deliver(&context, &recipient, &mut in_flight, &mut ready, &mut reply).await {
        return Vec::new();
    }

    let stopped = 'driver: loop {
        while let Some(completion) = ready.pop_front() {
            drain_events(&mut events, &context, &mut reply).await;
            if let ControlFlow::Break(stopped) = handle_completion(
                completion,
                &context,
                &mut in_flight,
                &mut interrupted,
                &reply,
                &mut control_rx,
            )
            .await
            {
                break 'driver stopped;
            }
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
                break stopped.is_some();
            }
            _ = &mut death => {
                let stopping = context.stop.load(Ordering::SeqCst);
                if !stopping {
                    mark_dead(&context, AGENT_EXITED.to_owned()).await;
                }
                break stopping;
            }
            event = event_recv => {
                match event {
                    Some(event) => record_event(&context, event, &mut reply).await,
                    None => events = None,
                }
                false
            }
            completion = poll_in_flight(&mut in_flight) => {
                drain_events(&mut events, &context, &mut reply).await;
                if let ControlFlow::Break(stopped) = handle_completion(
                    completion,
                    &context,
                    &mut in_flight,
                    &mut interrupted,
                    &reply,
                    &mut control_rx,
                )
                .await
                {
                    break stopped;
                }
                true
            }
            changed = inbox_changes.changed() => {
                if changed.is_err() {
                    unexpected_exit(&context, "session inbox watch closed").await;
                    break false;
                }
                true
            }
        };
        if deliver
            && try_deliver(&context, &recipient, &mut in_flight, &mut ready, &mut reply).await
        {
            break false;
        }
    };
    if !stopped {
        return Vec::new();
    }
    while let Some(completion) = match ready.pop_front() {
        Some(completion) => Some(completion),
        None => finished_prompt(&mut in_flight).await,
    } {
        drain_events(&mut events, &context, &mut reply).await;
        if let ControlFlow::Break(false) = handle_completion(
            completion,
            &context,
            &mut in_flight,
            &mut interrupted,
            &reply,
            &mut control_rx,
        )
        .await
        {
            return Vec::new();
        }
    }
    interrupted.extend(in_flight.into_iter().map(|item| item.message_id));
    interrupted
}

async fn record_event<S>(
    context: &DriverContext<S>,
    event: SessionEvent,
    reply: &mut crewdeck_acp::MessageText,
) where
    S: AgentSession + Clone + 'static,
{
    reply.push_event(&event);
    if let SessionEvent::Model { model } = &event {
        if let Err(error) = context
            .store
            .writer()
            .record_session_model_identity(context.session_id, model.clone())
            .await
        {
            tracing::warn!(%error, session_id = %context.session_id, "the model identity could not be recorded");
        }
        if context.role == SessionRole::Reviewer
            && !context.stop.load(Ordering::SeqCst)
            && model_built_the_work(context, model).await
        {
            end_session(
                context,
                format!(
                    "the review ran on {model}, the model that built the work, so it does not count"
                ),
            )
            .await;
        }
    }
    emit(
        &context.crew_events,
        CrewEvent::Session {
            session_id: context.session_id,
            event,
        },
    );
}

async fn model_built_the_work<S>(context: &DriverContext<S>, model: &str) -> bool {
    let store = Arc::clone(&context.store);
    let session_id = context.session_id;
    let model = model.to_owned();
    let found = tokio::task::spawn_blocking(move || {
        let reader = store.reader()?;
        let Some(session) = reader.session(session_id)? else {
            return Ok(false);
        };
        let events = reader.events(session.task_id)?;
        let head = events.iter().rev().find_map(|event| match &event.kind {
            crewdeck_types::TaskEventKind::ReviewRequested {
                session_id: requested,
                request,
            } if *requested == session_id => Some(request.head.as_str()),
            _ => None,
        });
        let (sessions, models) =
            reader.review_builders(session.task_id, head.unwrap_or_default())?;
        Ok::<_, crewdeck_store::Error>(crewdeck_types::built_with_model(&sessions, &models, &model))
    })
    .await;
    match found {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => {
            tracing::warn!(%error, session_id = %session_id, "the reviewer model could not be compared");
            false
        }
        Err(error) => {
            tracing::warn!(%error, session_id = %session_id, "the reviewer model could not be compared");
            false
        }
    }
}

async fn end_session<S>(context: &DriverContext<S>, reason: String)
where
    S: AgentSession + Clone + 'static,
{
    context.stop.store(true, Ordering::SeqCst);
    mark_dead(context, reason).await;
    let reviewer = context.role == SessionRole::Reviewer;
    let result = if reviewer {
        context.session.clone().close().await.map(|_| ())
    } else {
        context.session.clone().detach().await
    };
    if let Err(finish_error) = result {
        let operation = if reviewer { "close" } else { "detach" };
        tracing::warn!(%finish_error, session_id = %context.session_id, operation, "stopped session finish failed");
    }
}

async fn drain_events<S>(
    events: &mut Option<mpsc::UnboundedReceiver<SessionEvent>>,
    context: &DriverContext<S>,
    reply: &mut crewdeck_acp::MessageText,
) where
    S: AgentSession + Clone + 'static,
{
    let Some(mut receiver) = events.take() else {
        return;
    };
    let mut closed = false;
    loop {
        match receiver.try_recv() {
            Ok(event) => record_event(context, event, reply).await,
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
    interrupted: &mut Vec<InboxMessageId>,
    reply: &crewdeck_acp::MessageText,
    control: &mut mpsc::UnboundedReceiver<()>,
) -> ControlFlow<bool>
where
    S: AgentSession + Clone + 'static,
{
    match completion.result {
        Ok(outcome) => {
            crewdeck_types::crash_point("crew.turn.before-ack");
            let mut flow = ControlFlow::Continue(());
            let acknowledged = if in_flight.is_empty() {
                let mut report = report_text(reply.as_str(), outcome.stop_reason);
                if let Some(sync) = &context.cloud_sync {
                    let fetched = if context.stop.load(Ordering::SeqCst) {
                        None
                    } else {
                        tokio::select! {
                            fetched = sync.fetch() => Some(fetched),
                            _ = control.recv() => None,
                        }
                    };
                    if fetched.is_none() {
                        flow = ControlFlow::Break(true);
                    }
                    let line = cloud_sync_line(&context.store, sync, fetched).await;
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
            return flow;
        }
        Err(AcpError::Closed) => {
            if !context.stop.load(Ordering::SeqCst) {
                mark_dead(context, AGENT_EXITED.to_owned()).await;
                return ControlFlow::Break(false);
            }
            interrupted.push(completion.message_id);
        }
        Err(error @ AcpError::SignInRequired { .. }) => {
            end_session(context, format!("sign-in required: {error}")).await;
            return ControlFlow::Break(false);
        }
        Err(error @ AcpError::ModelRefused { .. }) => {
            let writer = context.store.writer();
            let kept = std::iter::once(completion.message_id)
                .chain(in_flight.iter().map(|item| item.message_id))
                .collect::<Vec<_>>();
            for message_id in kept {
                if let Err(return_error) = writer.return_inbox_delivery(message_id).await {
                    tracing::warn!(%return_error, session_id = %context.session_id, "refused delivery could not be returned");
                }
            }
            if let Err(mark_error) = writer.mark_session_model_refused(context.session_id).await {
                tracing::warn!(%mark_error, session_id = %context.session_id, "model refusal could not be recorded");
            }
            let reason = if context.role == SessionRole::Reviewer {
                reviewer_stopped_reason(&error)
            } else {
                builder_stopped_reason(&error)
            };
            end_session(context, reason).await;
            return ControlFlow::Break(false);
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
    ControlFlow::Continue(())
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

async fn cloud_sync_line(
    store: &Arc<Store>,
    sync: &CloudSync,
    fetched: Option<crate::Result<Option<String>>>,
) -> String {
    let branch = &sync.worktree.branch;
    let head = match fetched {
        None => {
            return format!(
                "crewdeck stopped this worker before it could fetch {branch}; the pushed work is still on origin, and crewdeck fetches it when the task is settled as done."
            );
        }
        Some(Ok(None)) => {
            return format!("The cloud worker did not push {branch}; nothing came back.");
        }
        Some(Err(error)) => {
            return format!(
                "{}; crewdeck tries again when the task is settled as done.",
                error_chain(&error)
            );
        }
        Some(Ok(Some(head))) => head,
    };
    let short: String = head.chars().take(12).collect();
    match sync.apply(store, &head).await {
        Ok(SyncOutcome::Updated { .. }) => {
            format!("crewdeck fetched {branch} at {short} into the task worktree.")
        }
        Ok(SyncOutcome::Rebased { kept_ref, .. }) => format!(
            "crewdeck fetched the rebased {branch} at {short} into the task worktree; the commits from before the rebase are kept at {kept_ref}."
        ),
        Ok(SyncOutcome::Unchanged) => format!("{branch} on origin has no new commits."),
        Ok(SyncOutcome::Diverged { .. }) => format!(
            "{branch} on origin does not fast-forward the local task branch, and it is not a rebase that crewdeck asked for; crewdeck left the worktree unchanged."
        ),
        Err(error) => format!(
            "crewdeck fetched {branch} at {short} but could not update the task worktree: {}",
            error_chain(&error)
        ),
    }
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
    if context.deliveries_blocked() {
        return false;
    }
    let mut deliverable = Vec::new();
    for message in pending {
        if in_flight.iter().any(|item| item.message_id == message.id) {
            continue;
        }
        if message.delivery_attempts >= MAX_DELIVERY_ATTEMPTS {
            stop_after_delivery_attempts(context, &message).await;
            return true;
        }
        match message_content(&message) {
            Some((_, attachments))
                if has_picture(&attachments) && !context.session.accepts_pictures() =>
            {
                let reason = "a message for this crewmate has a picture, and its agent does not accept pictures; crewdeck did not send the message without it".to_owned();
                stop_session(context, reason).await;
                return true;
            }
            Some((text, attachments)) => deliverable.push(Delivery {
                message_id: message.id,
                text,
                attachments,
                redelivered: message.delivery_attempts > 0,
            }),
            None => {
                tracing::warn!(session_id = %context.session_id, message_id = %message.id, "unsupported crew inbox message");
                if let Err(error) = context.inbox.acknowledge(message.id).await {
                    tracing::warn!(%error, session_id = %context.session_id, "unsupported crew message acknowledgement failed");
                }
            }
        }
    }
    if deliverable.is_empty()
        || (context.cloud_sync.is_some() && context.store.may_leave().await.is_err())
    {
        return false;
    }
    if in_flight.is_empty() {
        reply.clear();
        let delivery = deliverable.remove(0);
        if !send_prompt(context, delivery, false, in_flight, ready).await {
            return true;
        }
        if context.steer != SteerMode::Merge {
            return false;
        }
    }
    if context.steer == SteerMode::Merge {
        for delivery in deliverable {
            if !send_prompt(context, delivery, true, in_flight, ready).await {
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
    stop_session(context, delivery_limit_reason(message)).await;
}

async fn stop_session<S>(context: &DriverContext<S>, reason: String)
where
    S: AgentSession + Clone + 'static,
{
    context.stop.store(true, Ordering::SeqCst);
    mark_dead(context, reason).await;
    if let Err(error) = context.session.clone().detach().await {
        tracing::warn!(%error, session_id = %context.session_id, "stopped session detach failed");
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
    delivery: Delivery,
    steer: bool,
    in_flight: &mut Vec<InFlight>,
    ready: &mut VecDeque<Completion>,
) -> bool
where
    S: AgentSession + Clone + 'static,
{
    let Delivery {
        message_id,
        text,
        attachments,
        redelivered,
    } = delivery;
    if context.deliveries_blocked() {
        return true;
    }
    let text = with_list(text, &attachments);
    let attached = match attachment_parts(&context.store, attachments, AttachmentReader::Crewmate)
        .await
    {
        Ok(attached) => attached,
        Err(error) => {
            tracing::warn!(%error, session_id = %context.session_id, message_id = %message_id, "attachments could not be read");
            stop_session(
                context,
                format!("crewdeck could not read the attachments of a message: {error}"),
            )
            .await;
            return false;
        }
    };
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
    if context.deliveries_blocked() {
        if let Err(error) = context
            .store
            .writer()
            .return_inbox_delivery(message_id)
            .await
        {
            tracing::warn!(%error, session_id = %context.session_id, message_id = %message_id, "unsent delivery could not be returned");
        }
        return true;
    }
    let text = if redelivered {
        format!(
            "An earlier attempt to deliver this message did not finish. Check the worktree for work already done before repeating anything.\n\n{text}"
        )
    } else {
        text
    };
    let mut parts = vec![PromptPart::Text(text)];
    parts.extend(attached);
    let prompt = Prompt(parts);
    let session = context.session.clone();
    let future = Box::pin(async move {
        if steer {
            session.steer(prompt).await
        } else {
            session.prompt(prompt).await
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

fn poll_prompts(in_flight: &mut Vec<InFlight>, task_context: &mut Context<'_>) -> Poll<Completion> {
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
}

async fn poll_in_flight(in_flight: &mut Vec<InFlight>) -> Completion {
    std::future::poll_fn(|task_context| poll_prompts(in_flight, task_context)).await
}

async fn finished_prompt(in_flight: &mut Vec<InFlight>) -> Option<Completion> {
    std::future::poll_fn(|task_context| match poll_prompts(in_flight, task_context) {
        Poll::Ready(completion) => Poll::Ready(Some(completion)),
        Poll::Pending => Poll::Ready(None),
    })
    .await
}

struct Delivery {
    message_id: InboxMessageId,
    text: String,
    attachments: Vec<Attachment>,
    redelivered: bool,
}

fn message_content(message: &InboxMessage) -> Option<(String, Vec<Attachment>)> {
    match &message.body {
        InboxMessageBody::UserText { text, attachments } => {
            Some((text.clone(), attachments.clone()))
        }
        InboxMessageBody::TimerFired { payload, .. } => Some((payload.clone(), Vec::new())),
        InboxMessageBody::CrewReport { report, .. } => Some((report.clone(), Vec::new())),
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use crewdeck_acp::{
        AgentInfo, AgentProfile, AgentRuntime, CheckReport, CheckRequest, CloseOutcome,
        StartRequest, Started, TurnOutcome,
    };
    use crewdeck_store::NewAgentSession;
    use crewdeck_types::AgentKind;
    use tokio::sync::watch;

    use super::*;
    use crate::{CrewConfig, CrewRuntime, CrewRuntimes, CrewSupervisor, DriverSetup, Refusal};

    fn work(message_id: InboxMessageId) -> Delivery {
        Delivery {
            message_id,
            text: "work".to_owned(),
            attachments: Vec::new(),
            redelivered: false,
        }
    }

    #[derive(Clone)]
    struct FakeSession {
        prompts: Arc<AtomicUsize>,
        prompt_ended: Arc<Notify>,
        connection_closed: watch::Sender<bool>,
        turn_finished: watch::Sender<bool>,
        agent_exited: bool,
        answers_when_closed: bool,
    }

    impl FakeSession {
        fn new(agent_exited: bool) -> Self {
            Self {
                prompts: Arc::new(AtomicUsize::new(0)),
                prompt_ended: Arc::new(Notify::new()),
                connection_closed: watch::Sender::new(false),
                turn_finished: watch::Sender::new(false),
                agent_exited,
                answers_when_closed: false,
            }
        }
    }

    impl AgentSession for FakeSession {
        fn acp_session_id(&self) -> &'static str {
            "fake-session"
        }

        fn accepts_pictures(&self) -> bool {
            false
        }

        async fn prompt(
            &self,
            _prompt: impl Into<Prompt> + Send,
        ) -> crewdeck_acp::Result<TurnOutcome> {
            self.prompts.fetch_add(1, Ordering::SeqCst);
            let mut finished = self.turn_finished.subscribe();
            let mut closed = self.connection_closed.subscribe();
            tokio::select! {
                biased;
                finished = finished.wait_for(|finished| *finished) => {
                    finished.expect("turn watch");
                    return Ok(TurnOutcome {
                        stop_reason: StopReason::EndTurn,
                        usage: None,
                    });
                }
                closed = closed.wait_for(|closed| *closed) => {
                    closed.expect("connection watch");
                }
            }
            self.prompt_ended.notify_one();
            Err(AcpError::Closed)
        }

        async fn steer(
            &self,
            prompt: impl Into<Prompt> + Send,
        ) -> crewdeck_acp::Result<TurnOutcome> {
            self.prompt(prompt).await
        }

        async fn cancel(&self) -> crewdeck_acp::Result<()> {
            Ok(())
        }

        async fn wait_closed(&self) {
            std::future::pending().await
        }

        fn is_closed(&self) -> bool {
            self.agent_exited || *self.connection_closed.borrow()
        }

        async fn detach(self) -> crewdeck_acp::Result<()> {
            self.connection_closed.send_replace(true);
            Ok(())
        }

        async fn close(self) -> crewdeck_acp::Result<CloseOutcome> {
            if self.answers_when_closed {
                self.turn_finished.send_replace(true);
                return Ok(CloseOutcome::Sent);
            }
            self.connection_closed.send_replace(true);
            Ok(CloseOutcome::NotSent)
        }
    }

    struct FakeRuntime(AgentProfile);

    impl AgentRuntime for FakeRuntime {
        type Session = FakeSession;

        fn profile(&self) -> &AgentProfile {
            &self.0
        }

        async fn new_session(
            &self,
            _req: StartRequest,
        ) -> crewdeck_acp::Result<Started<FakeSession>> {
            Err(AcpError::Closed)
        }

        async fn load_session(
            &self,
            _req: StartRequest,
            _acp_session_id: String,
        ) -> crewdeck_acp::Result<Started<FakeSession>> {
            Err(AcpError::Closed)
        }

        async fn check(&self, _req: CheckRequest) -> crewdeck_acp::Result<CheckReport> {
            Err(AcpError::Closed)
        }
    }

    struct Fixture {
        temp: tempfile::TempDir,
        store: Arc<Store>,
        supervisor: CrewSupervisor<FakeRuntime>,
        session_id: AgentSessionId,
        events: mpsc::UnboundedSender<SessionEvent>,
    }

    impl Fixture {
        async fn with_waiting_prompt(session: &FakeSession, earlier_attempts: u32) -> Self {
            Self::with_waiting_prompt_as(SessionRole::Builder, session, earlier_attempts).await
        }

        async fn with_waiting_prompt_as(
            role: SessionRole,
            session: &FakeSession,
            earlier_attempts: u32,
        ) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).expect("store"));
            let mcp = Arc::new(McpServer::start(Arc::clone(&store)).await.expect("mcp"));
            let project = store
                .writer()
                .create_project("demo", temp.path().to_string_lossy().into_owned())
                .await
                .expect("project");
            let task = store
                .writer()
                .create_task(project.id, "work", "brief")
                .await
                .expect("task");
            let session_id = AgentSessionId::new();
            store
                .writer()
                .record_session(
                    NewAgentSession {
                        id: session_id,
                        task_id: task.id,
                        agent: AgentKind::Devin,
                        model: Some("test-model".to_owned()),
                        mode: None,
                        acp_session_id: "fake-session".to_owned(),
                        worktree_path: None,
                        role,
                        worker_location: crewdeck_types::WorkerLocation::Local,
                    },
                    "work".to_owned(),
                )
                .await
                .expect("session");
            let supervisor = CrewSupervisor::new(
                Arc::clone(&store),
                Arc::clone(&mcp),
                CrewRuntimes::new([CrewRuntime {
                    runtime: FakeRuntime(AgentProfile::devin()),
                    builder_model: Some("test-model".to_owned()),
                }]),
                CrewConfig {
                    worktrees_dir: temp.path().join("worktrees"),
                    state_dir: temp.path().join("state"),
                    data_dir: temp.path().to_path_buf(),
                    taken_over_in: None,
                },
            );
            let (events, event_rx) = mpsc::unbounded_channel();
            let fixture = Self {
                temp,
                store,
                supervisor,
                session_id,
                events,
            };
            let message_id = fixture.message().id;
            for _ in 0..earlier_attempts {
                fixture
                    .store
                    .writer()
                    .start_inbox_delivery(message_id)
                    .await
                    .expect("earlier attempt");
            }
            let grant = mcp
                .register_session(task.id, session_id, role)
                .await
                .expect("grant");
            let Reserve::Reserved(reservation) =
                reserve(&fixture.supervisor.inner.live, session_id)
            else {
                panic!("the session is already reserved")
            };
            fixture
                .supervisor
                .start_driver(
                    reservation,
                    Started {
                        session: session.clone(),
                        events: event_rx,
                        agent: AgentInfo {
                            name: "fake".to_owned(),
                            title: None,
                            version: "1.0".to_owned(),
                            auth_methods: Vec::new(),
                        },
                        model: None,
                    },
                    &grant,
                    Refusal::Detach,
                    DriverSetup {
                        role,
                        steer: SteerMode::Merge,
                        cloud_sync: None,
                    },
                )
                .await
                .expect("driver");
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while session.prompts.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("the first prompt");
            fixture
        }

        fn pending(&self) -> Vec<InboxMessage> {
            self.store
                .reader()
                .expect("reader")
                .unacknowledged_inbox_messages(&InboxRecipient::CrewSession {
                    session_id: self.session_id,
                })
                .expect("crew inbox")
        }

        fn message(&self) -> InboxMessage {
            self.pending().remove(0)
        }

        fn driver_context(&self, session: &FakeSession) -> DriverContext<FakeSession> {
            let inner = &self.supervisor.inner;
            let registry = lock(&inner.live);
            let Some(Slot::Live(live)) = registry.sessions.get(&self.session_id) else {
                panic!("the session is not live")
            };
            DriverContext {
                session_id: self.session_id,
                session: session.clone(),
                role: SessionRole::Builder,
                grant: live.grant,
                store: Arc::clone(&self.store),
                inbox: inner.inbox.clone(),
                mcp: Arc::clone(&inner.mcp),
                live: Arc::clone(&inner.live),
                crew_events: inner.events.clone(),
                steer: SteerMode::Merge,
                stop: Arc::clone(&live.stop),
                cloud_sync: None,
            }
        }

        fn session_state(&self) -> crewdeck_types::SessionState {
            self.store
                .reader()
                .expect("reader")
                .open_sessions()
                .expect("open sessions")
                .into_iter()
                .find(|session| session.id == self.session_id)
                .expect("the session is still open")
                .state
        }
    }

    #[tokio::test]
    async fn a_stop_while_a_delivery_is_recorded_sends_nothing_and_returns_the_attempt() {
        for (steer, app_quit) in [(false, false), (true, false), (false, true), (true, true)] {
            let session = FakeSession::new(false);
            let fixture = Fixture::with_waiting_prompt(&session, 0).await;
            let context = fixture.driver_context(&session);
            let message_id = fixture.message().id;
            let write_lock =
                rusqlite::Connection::open(fixture.temp.path().join("crewdeck.db")).expect("lock");
            write_lock
                .execute_batch("BEGIN IMMEDIATE")
                .expect("hold the write lock");
            let mut in_flight = Vec::new();
            let mut ready = VecDeque::new();
            {
                let mut sending = std::pin::pin!(send_prompt(
                    &context,
                    work(message_id),
                    steer,
                    &mut in_flight,
                    &mut ready,
                ));
                let recording = std::future::poll_fn(|task_context| {
                    Poll::Ready(sending.as_mut().poll(task_context).is_pending())
                })
                .await;
                assert!(recording, "steer {steer}, app quit {app_quit}");
                if app_quit {
                    fixture.supervisor.stop_deliveries();
                } else {
                    context.stop.store(true, Ordering::SeqCst);
                }
                write_lock
                    .execute_batch("ROLLBACK")
                    .expect("release the write lock");
                assert!(sending.await, "steer {steer}, app quit {app_quit}");
            }

            assert_eq!(
                session.prompts.load(Ordering::SeqCst),
                1,
                "steer {steer}, app quit {app_quit}"
            );
            assert_eq!(
                fixture.message().delivery_attempts,
                1,
                "steer {steer}, app quit {app_quit}"
            );
            assert!(
                in_flight.is_empty() && ready.is_empty(),
                "steer {steer}, app quit {app_quit}"
            );
            assert_eq!(
                fixture.session_state(),
                crewdeck_types::SessionState::Active,
                "steer {steer}, app quit {app_quit}"
            );
            fixture.supervisor.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_stop_before_a_delivery_is_recorded_uses_no_attempt() {
        for (steer, app_quit) in [(false, false), (true, false), (false, true), (true, true)] {
            let session = FakeSession::new(false);
            let fixture = Fixture::with_waiting_prompt(&session, 0).await;
            let context = fixture.driver_context(&session);
            if app_quit {
                fixture.supervisor.stop_deliveries();
            } else {
                context.stop.store(true, Ordering::SeqCst);
            }
            let mut in_flight = Vec::new();
            let mut ready = VecDeque::new();

            assert!(
                send_prompt(
                    &context,
                    work(fixture.message().id),
                    steer,
                    &mut in_flight,
                    &mut ready,
                )
                .await,
                "steer {steer}, app quit {app_quit}"
            );

            assert_eq!(
                session.prompts.load(Ordering::SeqCst),
                1,
                "steer {steer}, app quit {app_quit}"
            );
            assert_eq!(
                fixture.message().delivery_attempts,
                1,
                "steer {steer}, app quit {app_quit}"
            );
            assert!(
                in_flight.is_empty() && ready.is_empty(),
                "steer {steer}, app quit {app_quit}"
            );
            assert_eq!(
                fixture.session_state(),
                crewdeck_types::SessionState::Active,
                "steer {steer}, app quit {app_quit}"
            );
            fixture.supervisor.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_prompt_that_ends_after_the_stop_flag_is_not_delivered_again() {
        let session = FakeSession::new(false);
        let fixture = Fixture::with_waiting_prompt(&session, 0).await;
        let mut crew_events = fixture.supervisor.subscribe();
        match lock(&fixture.supervisor.inner.live)
            .sessions
            .get(&fixture.session_id)
        {
            Some(Slot::Live(live)) => live.stop.store(true, Ordering::SeqCst),
            _ => panic!("the session is not live"),
        }

        session.connection_closed.send_replace(true);
        session.prompt_ended.notified().await;
        fixture
            .events
            .send(SessionEvent::AgentMessageChunk {
                text: "marker".to_owned(),
                message_id: None,
            })
            .expect("marker");
        tokio::time::timeout(std::time::Duration::from_secs(10), crew_events.recv())
            .await
            .expect("the driver handled the ended prompt")
            .expect("crew event");

        assert_eq!(session.prompts.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.message().delivery_attempts, 1);
        fixture.supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn an_agent_that_dies_during_a_turn_uses_one_attempt_only() {
        let session = FakeSession::new(false);
        let fixture = Fixture::with_waiting_prompt(&session, 0).await;
        let mut crew_events = fixture.supervisor.subscribe();

        session.connection_closed.send_replace(true);
        let reason = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let CrewEvent::SessionDied { reason, .. } =
                    crew_events.recv().await.expect("crew event")
                {
                    return reason;
                }
            }
        })
        .await
        .expect("the driver noticed the death");

        assert_eq!(reason, "the agent process exited");
        assert_eq!(session.prompts.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.message().delivery_attempts, 1);
        fixture.supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn a_normal_stop_returns_the_attempt_it_interrupted() {
        let fixture = Fixture::with_waiting_prompt(&FakeSession::new(false), 1).await;
        assert_eq!(fixture.message().delivery_attempts, 2);

        fixture.supervisor.shutdown().await;

        assert_eq!(fixture.message().delivery_attempts, 1);
    }

    #[tokio::test]
    async fn a_turn_that_finished_just_before_the_stop_is_not_delivered_again() {
        for run in 0..20 {
            let session = FakeSession::new(false);
            let fixture = Fixture::with_waiting_prompt(&session, 0).await;

            session.turn_finished.send_replace(true);
            fixture.supervisor.shutdown().await;

            assert!(fixture.pending().is_empty(), "run {run}");
        }
    }

    #[tokio::test]
    async fn an_agent_that_exited_before_the_stop_keeps_its_attempt() {
        let fixture = Fixture::with_waiting_prompt(&FakeSession::new(true), 1).await;
        assert_eq!(fixture.message().delivery_attempts, 2);

        fixture.supervisor.shutdown().await;

        assert_eq!(fixture.message().delivery_attempts, 2);
    }

    #[tokio::test]
    async fn a_review_turn_that_ends_because_of_the_quit_is_not_finished() {
        for run in 0..3 {
            let mut session = FakeSession::new(false);
            session.answers_when_closed = true;
            let fixture = Fixture::with_waiting_prompt_as(SessionRole::Reviewer, &session, 0).await;
            let write_lock =
                rusqlite::Connection::open(fixture.temp.path().join("crewdeck.db")).expect("lock");
            write_lock
                .execute_batch("BEGIN IMMEDIATE")
                .expect("hold the write lock");
            fixture
                .events
                .send(SessionEvent::Model {
                    model: "test-model".to_owned(),
                })
                .expect("a model report that keeps the driver busy");
            tokio::task::yield_now().await;
            let mut answered = session.turn_finished.subscribe();

            tokio::join!(fixture.supervisor.shutdown(), async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(200),
                    answered.wait_for(|answered| *answered),
                )
                .await;
                write_lock
                    .execute_batch("ROLLBACK")
                    .expect("release the write lock");
            });

            assert_eq!(fixture.pending().len(), 1, "run {run}");
        }
    }

    #[tokio::test]
    async fn a_review_turn_that_finished_just_before_the_quit_stays_finished() {
        for run in 0..3 {
            let session = FakeSession::new(false);
            let fixture = Fixture::with_waiting_prompt_as(SessionRole::Reviewer, &session, 0).await;

            session.turn_finished.send_replace(true);
            fixture.supervisor.shutdown().await;

            assert!(fixture.pending().is_empty(), "run {run}");
        }
    }
}
