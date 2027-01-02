use crewdeck_types::{AgentSessionId, CardId, TaskId, TaskState};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(
        "this data was made by a newer crewdeck (database version {found}; this crewdeck knows up to {known}), so it was not opened and nothing was changed; update crewdeck on this computer"
    )]
    DatabaseTooNew { found: i64, known: i64 },
    #[error(
        "database schema version {found} is older than this build reads ({known}); start crewdeck once to upgrade it"
    )]
    DatabaseTooOld { found: i64, known: i64 },
    #[error("{kind} {id} not found")]
    NotFound { kind: &'static str, id: String },
    #[error("task {task_id}: transition {from} -> {to} is not allowed")]
    InvalidTransition {
        task_id: TaskId,
        from: TaskState,
        to: TaskState,
    },
    #[error("task {task_id} already has open session {session_id}")]
    OpenSessionExists {
        task_id: TaskId,
        session_id: AgentSessionId,
    },
    #[error("card {0} has expired")]
    CardExpired(CardId),
    #[error(
        "this task is on its way to another computer; open its record and press Move to a computer to finish that first"
    )]
    TaskMoving(TaskId),
    #[error("this project has open tasks; finish or cancel them first")]
    ProjectHasOpenTasks(crewdeck_types::ProjectId),
    #[error("project {0} is already added")]
    ProjectAlreadyAdded(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error(transparent)]
    Direction(#[from] crate::DirectionError),
    #[error(transparent)]
    Attachment(#[from] crate::AttachmentError),
    #[error(transparent)]
    Share(#[from] crate::ShareError),
    #[error(transparent)]
    Hook(#[from] crate::HookError),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("corrupt row: {0}")]
    Corrupt(String),
    #[error("cannot start the writer thread: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("the task service has stopped")]
    Closed,
}
