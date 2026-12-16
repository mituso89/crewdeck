use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use crewdeck_acp::{AgentSession, Error as AcpError, SessionEvent, SteerMode};
use crewdeck_inbox::Inbox;
use crewdeck_mcp::{GrantId, McpServer};
use crewdeck_store::Store;
use crewdeck_types::{
    AgentSessionId, InboxMessage, InboxMessageBody, InboxMessageId, InboxRecipient,
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::CrewEvent;

pub(crate) struct LiveSession<S> {
    pub(crate) session: S,
    pub(crate) grant: GrantId,
    pub(crate) control: mpsc::UnboundedSender<()>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) driver: JoinHandle<()>,
}

pub(crate) enum Slot<S> {
    Starting,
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
    armed: bool,
}

pub(crate) fn reserve<S>(live: &LiveMap<S>, session_id: AgentSessionId) -> Reserve<S> {
    let mut state = lock(live);
    if state.shutting_down {
        return Reserve::ShuttingDown;
    }
    match state.sessions.get(&session_id) {
        Some(Slot::Live(_)) => Reserve::Live,
        Some(Slot::Starting) => Reserve::Starting,
        None => {
            state.sessions.insert(session_id, Slot::Starting);
            Reserve::Reserved(Reservation {
                live: Arc::clone(live),
                session_id,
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
    if matches!(state.sessions.get(&session_id), Some(Slot::Starting)) {
        return Claim::Starting;
    }
    let current = match state.sessions.insert(session_id, Slot::Starting) {
        Some(Slot::Live(session)) => Some(session),
        _ => None,
    };
    Claim::Claimed(
        Reservation {
            live: Arc::clone(live),
            session_id,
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
            Slot::Starting => {
                drained.starting = true;
                state.sessions.insert(session_id, Slot::Starting);
            }
        }
    }
    drained
}

impl<S> Reservation<S> {
    pub(crate) fn session_id(&self) -> AgentSessionId {
        self.session_id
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
            if matches!(state.sessions.get(&self.session_id), Some(Slot::Starting)) {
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
}

struct DriverContext<S> {
    session_id: AgentSessionId,
    session: S,
    grant: GrantId,
    store: Arc<Store>,
    inbox: Inbox,
    mcp: Arc<McpServer>,
    live: LiveMap<S>,
    crew_events: broadcast::Sender<CrewEvent>,
    steer: SteerMode,
    stop: Arc<AtomicBool>,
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
        grant: parts.grant,
        store: parts.store,
        inbox: parts.inbox,
        mcp: parts.mcp,
        live: parts.live,
        crew_events: parts.crew_events,
        steer: parts.steer,
        stop: parts.stop,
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
    let recipient = InboxRecipient::CrewSession {
        session_id: context.session_id,
    };
    try_deliver(&context, &recipient, &mut in_flight, &mut ready).await;

    loop {
        let mut stop = false;
        while let Some(completion) = ready.pop_front() {
            if handle_completion(completion, &context, &mut in_flight).await {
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
                    Some(event) => emit(
                        &context.crew_events,
                        CrewEvent::Session {
                            session_id: context.session_id,
                            event,
                        },
                    ),
                    None => events = None,
                }
                false
            }
            completion = poll_in_flight(&mut in_flight) => {
                if handle_completion(completion, &context, &mut in_flight).await {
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
        if deliver {
            try_deliver(&context, &recipient, &mut in_flight, &mut ready).await;
        }
    }
}

async fn handle_completion<S>(
    completion: Completion,
    context: &DriverContext<S>,
    in_flight: &mut [InFlight],
) -> bool
where
    S: AgentSession + Clone + 'static,
{
    match completion.result {
        Ok(outcome) => {
            if let Err(error) = context.inbox.acknowledge(completion.message_id).await {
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
        }
        Err(AcpError::Closed) => {}
        Err(error @ AcpError::SignInRequired { .. }) => {
            context.stop.store(true, Ordering::SeqCst);
            let reason = format!("sign-in required: {error}");
            mark_dead(context, reason).await;
            if let Err(detach_error) = context.session.clone().detach().await {
                tracing::warn!(%detach_error, session_id = %context.session_id, "sign-in session detach failed");
            }
            return true;
        }
        Err(error) => {
            if let Err(ack_error) = context.inbox.acknowledge(completion.message_id).await {
                tracing::warn!(%ack_error, session_id = %context.session_id, "failed crew message acknowledgement failed");
            }
            let text = error.to_string();
            emit(
                &context.crew_events,
                CrewEvent::TurnFailed {
                    session_id: context.session_id,
                    error: text.clone(),
                },
            );
            if let Err(report_error) = context
                .inbox
                .post_crew_report(InboxRecipient::FirstMate, context.session_id, text)
                .await
            {
                tracing::warn!(%report_error, session_id = %context.session_id, "crew failure report failed");
            }
        }
    }
    false
}

async fn try_deliver<S>(
    context: &DriverContext<S>,
    recipient: &InboxRecipient,
    in_flight: &mut Vec<InFlight>,
    ready: &mut VecDeque<Completion>,
) where
    S: AgentSession + Clone + 'static,
{
    let pending = match context.inbox.unacknowledged(recipient).await {
        Ok(pending) => pending,
        Err(error) => {
            tracing::warn!(%error, session_id = %context.session_id, "crew inbox read failed");
            return;
        }
    };
    let mut deliverable = Vec::new();
    for message in pending {
        if in_flight.iter().any(|item| item.message_id == message.id) {
            continue;
        }
        match message_text(&message) {
            Some(text) => deliverable.push((message.id, text)),
            None => {
                tracing::warn!(session_id = %context.session_id, message_id = %message.id, "unsupported crew inbox message");
                if let Err(error) = context.inbox.acknowledge(message.id).await {
                    tracing::warn!(%error, session_id = %context.session_id, "unsupported crew message acknowledgement failed");
                }
            }
        }
    }
    if deliverable.is_empty() {
        return;
    }
    if in_flight.is_empty() {
        let (message_id, text) = deliverable.remove(0);
        send_prompt(
            context.session.clone(),
            message_id,
            text,
            false,
            in_flight,
            ready,
        )
        .await;
        if context.steer != SteerMode::Merge {
            return;
        }
    }
    if context.steer == SteerMode::Merge {
        for (message_id, text) in deliverable {
            send_prompt(
                context.session.clone(),
                message_id,
                text,
                true,
                in_flight,
                ready,
            )
            .await;
        }
    }
}

async fn send_prompt<S>(
    session: S,
    message_id: InboxMessageId,
    text: String,
    steer: bool,
    in_flight: &mut Vec<InFlight>,
    ready: &mut VecDeque<Completion>,
) where
    S: AgentSession + Clone + 'static,
{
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
