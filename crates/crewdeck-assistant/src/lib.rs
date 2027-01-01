mod backend;
mod checks;
mod directions;
mod finish;
mod keyed_task;
mod prompt;
mod pull_request;
mod review;
mod seat;
mod tickets;
mod unhandled;

use std::ffi::OsString;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crewdeck_acp::AgentRuntime;
use crewdeck_crew::CrewSupervisor;
use crewdeck_mcp::McpServer;
use crewdeck_store::Store;
use crewdeck_types::{InboxMessageId, Keys};
use tokio::sync::broadcast;

use crate::seat::Stop;

pub use seat::{MAX_RESTART_DELAY, MAX_TURN_ATTEMPTS, TURN_RETRY_DELAY};
pub use unhandled::{INTERRUPTED_CARD_TITLE, UNHANDLED_CARD_TITLE};

#[derive(Debug, Clone)]
pub struct AssistantConfig {
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub crew_mode: Option<String>,
    pub restart_delay: Duration,
    pub pull_request_poll: Duration,
    pub gh_search_path: Option<OsString>,
    pub keys: Keys,
}

pub struct Assistant {
    events: broadcast::Sender<AssistantEvent>,
    stop: tokio::sync::watch::Sender<Stop>,
    task: tokio::task::JoinHandle<()>,
    terminal: Arc<Mutex<Option<Error>>>,
    down: Arc<AtomicBool>,
    initial_resumed: Option<bool>,
}

impl Assistant {
    pub async fn start<M, C>(
        store: Arc<Store>,
        mcp: Arc<McpServer>,
        runtime: M,
        crew: CrewSupervisor<C>,
        config: AssistantConfig,
    ) -> Result<Assistant>
    where
        M: AgentRuntime + 'static,
        M::Session: Clone + 'static,
        C: AgentRuntime + 'static,
        C::Session: Clone + 'static,
    {
        let parts = seat::start_seat(store, mcp, runtime, crew, config).await?;
        Ok(Assistant {
            events: parts.events,
            stop: parts.stop,
            task: parts.task,
            terminal: parts.terminal,
            down: parts.down,
            initial_resumed: parts.initial_resumed,
        })
    }

    #[must_use]
    pub fn initial_session_resumed(&self) -> Option<bool> {
        self.initial_resumed
    }

    #[must_use]
    pub fn unavailable(store: Arc<Store>, reason: String) -> Assistant {
        let (events, _) = broadcast::channel(16);
        let (stop, shutdown) = tokio::sync::watch::channel(Stop::No);
        let terminal = Arc::new(Mutex::new(None));
        let task = tokio::spawn(unhandled::report_while_unavailable(
            store,
            reason,
            shutdown,
            Arc::clone(&terminal),
        ));
        Assistant {
            events,
            stop,
            task,
            terminal,
            down: Arc::new(AtomicBool::new(true)),
            initial_resumed: None,
        }
    }

    #[must_use]
    pub fn is_down(&self) -> bool {
        self.down.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AssistantEvent> {
        self.events.subscribe()
    }

    pub async fn shutdown(self) -> Result<()> {
        self.finish(std::future::ready(())).await
    }

    pub async fn finish(mut self, hurry: impl Future<Output = ()>) -> Result<()> {
        let _ = self.stop.send(Stop::AfterTurn);
        let joined = tokio::select! {
            biased;
            () = hurry => None,
            joined = &mut self.task => Some(joined),
        };
        match joined {
            Some(joined) => joined,
            None => {
                let _ = self.stop.send(Stop::Now);
                self.task.await
            }
        }
        .map_err(Error::Join)?;
        if let Some(error) = lock(&self.terminal).take() {
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum AssistantEvent {
    Session(crewdeck_acp::SessionEvent),
    SessionOpened {
        resumed: bool,
    },
    TurnStarted {
        message_id: InboxMessageId,
    },
    TurnEnded {
        message_id: InboxMessageId,
        outcome: crewdeck_acp::TurnOutcome,
    },
    TurnFailed {
        message_id: InboxMessageId,
        error: String,
        retry_at_ms: Option<i64>,
    },
    Restarting {
        reason: String,
        delay: Duration,
    },
    Stopped {
        reason: String,
    },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] crewdeck_store::Error),
    #[error(transparent)]
    Inbox(#[from] crewdeck_inbox::Error),
    #[error(transparent)]
    Mcp(#[from] crewdeck_mcp::Error),
    #[error(transparent)]
    Agent(#[from] crewdeck_acp::Error),
    #[error("the attachments of a message could not be read: {0}")]
    Attachments(#[source] crewdeck_crew::Error),
    #[error("the assistant seat task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
}

#[must_use]
pub fn could_not_start(error: &Error) -> String {
    explain("The assistant could not start", error)
}

fn explain(lead: &str, error: &Error) -> String {
    match error {
        Error::Agent(crewdeck_acp::Error::NotInstalled { agent, program }) => format!(
            "{lead}: {error}. Install {agent} so `{}` is on your PATH, then press Check again in Settings or restart crewdeck.",
            program.display()
        ),
        _ => format!("{lead}: {error}"),
    }
}

#[inline(never)]
pub fn on_heap<F: Future>(make: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(make())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
