mod error;
mod migrations;
mod queries;
mod reader;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crewdeck_types::{AgentModel, ClaudeSignIn, Clock, SystemClock};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use tokio::sync::watch;

pub use error::{Error, Result};
pub use migrations::SCHEMA_VERSION;
pub use reader::Reader;
pub use writer::{LocalMergeCardDetails, LocalMergeDetails, NewAgentSession, Writer};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSettings {
    pub claude_sign_in: ClaudeSignIn,
    pub agent_models: Vec<AgentModel>,
}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    writer: Writer,
    clock: Arc<dyn Clock>,
    timers_version: watch::Sender<u64>,
    inbox_version: watch::Sender<u64>,
    cards_version: watch::Sender<u64>,
    changes_version: watch::Sender<u64>,
    closed: AtomicBool,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_clock(path, Arc::new(SystemClock))
    }

    pub fn open_with_clock(path: impl AsRef<Path>, clock: Arc<dyn Clock>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut conn = Connection::open(&path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        enable_wal(&conn)?;
        conn.pragma_update(None, "synchronous", "normal")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrations::apply(&mut conn)?;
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
            clock,
            timers_version,
            inbox_version,
            cards_version,
            changes_version,
            closed: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub fn writer(&self) -> Writer {
        self.writer.clone()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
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
