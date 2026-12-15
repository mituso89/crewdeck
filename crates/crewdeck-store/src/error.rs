use crewdeck_types::{TaskId, TaskState};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("database schema version {found} is newer than this build supports ({known})")]
    DatabaseTooNew { found: i64, known: i64 },
    #[error("{kind} {id} not found")]
    NotFound { kind: &'static str, id: String },
    #[error("task {task_id}: transition {from} -> {to} is not allowed")]
    InvalidTransition {
        task_id: TaskId,
        from: TaskState,
        to: TaskState,
    },
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("corrupt row: {0}")]
    Corrupt(String),
    #[error("cannot start the writer thread: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("the task service has stopped")]
    Closed,
}
