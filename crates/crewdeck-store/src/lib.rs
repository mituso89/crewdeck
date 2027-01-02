mod attachments;
mod batches;
mod checks;
mod code_hosts;
mod computers;
mod copies;
mod directions;
mod error;
mod hooks;
mod leaving;
mod migrations;
mod notice_marks;
mod picture;
mod queries;
mod reader;
mod second_targets;
mod service_keys;
mod shares;
mod tickets;
mod waiting_messages;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crewdeck_types::{AgentKind, CardPurpose, Clock, InboxMessageId, SystemClock, TaskId};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use tokio::sync::watch;

pub use attachments::{
    AttachmentError, AttachmentFile, CONTENT_KEPT_MS, MessageContent, check_attachment,
};
pub use batches::{BatchState, BatchTask, MergeBatch, NewMergeBatch};
pub use checks::WaitingCheck;
pub use computers::SavedView;
pub use copies::{
    HeldCopy, KeptCopy, UnfinishedWork, put_aside, record_has_moved_task, schema_version_of,
};
pub use directions::{DIRECTION_MAX_CHARS, DIRECTIONS_PER_SCOPE, DirectionError};
pub use error::{Error, Result};
pub use hooks::{
    DueHookRun, HOOK_FAILURES_BEFORE_PAUSE, HOOK_NAME_MAX_CHARS, HOOK_RUNS_BEFORE_PAUSE,
    HOOK_RUNS_WINDOW_MS, HOOK_TRIES, HookError, HookOutcome, NewHook, NewHookRun, StartScript,
    StartText,
};
pub use leaving::{ExitGuard, Leaving, StaysHere};
pub use migrations::SCHEMA_VERSION;
pub use reader::Reader;
pub use shares::{ShareError, StoredShare};
pub use tickets::{TaskTicket, TicketPlace, TicketWrite};
pub use writer::{
    ClosingNote, LANDED_TOGETHER_REASON, LocalMergeCardDetails, LocalMergeDetails, NewAgentSession,
    NewMovedTask, NewTicketWrite, OpenedPullRequest, PullRequestCardDetails, RequestStart,
    TicketCard, TicketStart, Writer,
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSettings {
    pub claude_api_key_was_chosen: bool,
    pub assistant_agent: Option<AgentKind>,
    pub reviewer_agent: Option<AgentKind>,
    pub notify_cards: bool,
    pub stay_awake: bool,
    pub let_computers_in: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingCard {
    pub purpose: CardPurpose,
    pub task_key: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssistantAction {
    pub message_id: InboxMessageId,
    pub task_id: TaskId,
    pub action: serde_json::Value,
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAssistantSession {
    pub agent: AgentKind,
    pub acp_session_id: String,
    pub first_prompt_done: bool,
}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    writer: Writer,
    clock: Arc<dyn Clock>,
    opened_at_ms: i64,
    timers_version: watch::Sender<u64>,
    inbox_version: watch::Sender<u64>,
    cards_version: watch::Sender<u64>,
    changes_version: watch::Sender<u64>,
    closed: AtomicBool,
    exit: OnceLock<Arc<dyn ExitGuard>>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_clock(path, Arc::new(SystemClock))
    }

    pub fn open_with_clock(path: impl AsRef<Path>, clock: Arc<dyn Clock>) -> Result<Self> {
        Self::open_record(path.as_ref(), clock, None)
    }

    pub fn open_after_take_over(path: impl AsRef<Path>, number: i64) -> Result<Self> {
        Self::open_record(path.as_ref(), Arc::new(SystemClock), Some(number))
    }

    fn open_record(path: &Path, clock: Arc<dyn Clock>, taken_over: Option<i64>) -> Result<Self> {
        let path = path.to_path_buf();
        let mut conn = open_connection(&path)?;
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(|error| corrupt_or(&path, error.into()))?;
        enable_wal(&conn).map_err(|error| corrupt_or(&path, error))?;
        conn.pragma_update(None, "synchronous", "full")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        quick_check(&conn, &path)?;
        migrations::apply(&mut conn)?;
        if let Some(number) = taken_over {
            copies::start_after_take_over(&conn, number)?;
        }
        attachments::log_failed_clean_up(attachments::remove_old_content(&conn, clock.now_ms()));
        let (timers_version, _) = watch::channel(0);
        let (inbox_version, _) = watch::channel(0);
        let (cards_version, _) = watch::channel(0);
        let (changes_version, _) = watch::channel(0);
        Ok(Self {
            path,
            writer: Writer::spawn(
                conn,
                Arc::clone(&clock),
                timers_version.clone(),
                inbox_version.clone(),
                cards_version.clone(),
                changes_version.clone(),
            )?,
            opened_at_ms: clock.now_ms(),
            clock,
            timers_version,
            inbox_version,
            cards_version,
            changes_version,
            closed: AtomicBool::new(false),
            exit: OnceLock::new(),
        })
    }

    #[must_use]
    pub fn writer(&self) -> Writer {
        self.writer.clone()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    #[must_use]
    pub fn opened_at_ms(&self) -> i64 {
        self.opened_at_ms
    }

    pub fn subscribe_timers(&self) -> watch::Receiver<u64> {
        self.timers_version.subscribe()
    }

    pub fn subscribe_inbox(&self) -> watch::Receiver<u64> {
        self.inbox_version.subscribe()
    }

    pub fn subscribe_cards(&self) -> watch::Receiver<u64> {
        self.cards_version.subscribe()
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes_version.subscribe()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn reader(&self) -> Result<Reader> {
        open_read_only(&self.path).map(Reader::new)
    }

    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.writer.stop().await;
        self.inbox_version.send_modify(|version| *version += 1);
        self.timers_version.send_modify(|version| *version += 1);
        self.cards_version.send_modify(|version| *version += 1);
        self.changes_version.send_modify(|version| *version += 1);
    }
}

fn open_read_only(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(conn)
}

fn open_connection(path: &Path) -> Result<Connection> {
    Connection::open(path).map_err(|error| corrupt_or(path, error.into()))
}

fn corrupt_or(path: &Path, error: Error) -> Error {
    if let Error::Sqlite(source) = &error
        && is_corruption(source)
    {
        return corrupt_error(path, &source.to_string());
    }
    error
}

fn is_corruption(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt) | Some(ErrorCode::NotADatabase)
    )
}

fn corrupt_error(path: &Path, detail: &str) -> Error {
    Error::Corrupt(format!(
        "the crewdeck database at {} is damaged ({detail}); crewdeck did not change it",
        path.display()
    ))
}

fn quick_check(conn: &Connection, path: &Path) -> Result<()> {
    let result: String = conn
        .pragma_query_value(None, "quick_check", |row| row.get(0))
        .map_err(|error| corrupt_or(path, error.into()))?;
    if result == "ok" {
        Ok(())
    } else {
        Err(corrupt_error(path, &result))
    }
}

fn enable_wal(conn: &Connection) -> Result<()> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        match conn.pragma_update(None, "journal_mode", "wal") {
            Err(err)
                if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                thread::sleep(BUSY_RETRY);
            }
            result => return Ok(result?),
        }
    }
}
