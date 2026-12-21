use crewdeck_types::{AgentKind, AgentSessionId, TaskId, TaskState};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("task {task_id}: worktree error")]
    Worktree {
        task_id: TaskId,
        #[source]
        source: crewdeck_git::Error,
    },
    #[error("session {session_id}: agent error")]
    Agent {
        session_id: AgentSessionId,
        #[source]
        source: crewdeck_acp::Error,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] crewdeck_store::Error),
    #[error(transparent)]
    Inbox(#[from] crewdeck_inbox::Error),
    #[error(transparent)]
    Mcp(#[from] crewdeck_mcp::Error),
    #[error("task {task_id} already has open session {session_id}; use recover instead")]
    TaskHasOpenSession {
        task_id: TaskId,
        session_id: AgentSessionId,
    },
    #[error("task {task_id} is already {state}; it cannot get a new crew session")]
    TaskFinished { task_id: TaskId, state: TaskState },
    #[error("task {0} not found")]
    UnknownTask(TaskId),
    #[error("session {0} not found")]
    UnknownSession(AgentSessionId),
    #[error("session {0} is not live")]
    SessionNotLive(AgentSessionId),
    #[error("session {0} is already starting")]
    SessionStarting(AgentSessionId),
    #[error("the crew supervisor is shutting down")]
    ShuttingDown,
    #[error("session {0} is closed")]
    SessionClosed(AgentSessionId),
    #[error("{0}")]
    DeliveryExhausted(String),
    #[error(
        "session {session_id} belongs to agent {agent}, but no crew runtime is configured for it"
    )]
    WrongAgent {
        session_id: AgentSessionId,
        agent: AgentKind,
    },
    #[error("no crew runtime is configured for {agent}")]
    NoRuntime { agent: AgentKind },
    #[error("could not prepare {agent} credentials: {message}")]
    Credentials { agent: AgentKind, message: String },
    #[error("session {session_id} worktree mismatch: stored {stored}, found {found}")]
    WorktreeMismatch {
        session_id: AgentSessionId,
        stored: String,
        found: String,
    },
    #[error("review session {0} cannot be resumed")]
    ReviewerNotResumable(AgentSessionId),
    #[error("session {session_id}: the agent did not report its resolved model")]
    AgentModelUnknown { session_id: AgentSessionId },
    #[error("review session {session_id} did not start in time")]
    ReviewStartupTimeout { session_id: AgentSessionId },
    #[error("review session {session_id} close did not finish in time")]
    ReviewerCloseTimeout { session_id: AgentSessionId },
    #[error("review session {session_id} could not be asked to close")]
    ReviewerCloseNotSent { session_id: AgentSessionId },
    #[error(
        "review could not run: no different model available because the reviewer model is the builder model {model}"
    )]
    ReviewerModelIsBuilder { model: String },
    #[error("model check failed")]
    ModelCheck {
        #[source]
        source: crewdeck_acp::Error,
    },
    #[error("model check timed out")]
    ModelCheckTimeout,
    #[error("a blocking task failed to join")]
    Join(#[from] tokio::task::JoinError),
    #[error("cloud worker setup for task {task_id} failed")]
    Cloud {
        task_id: TaskId,
        #[source]
        source: crewdeck_git::Error,
    },
    #[error(
        "the base {base} is not on origin; push {base} to origin first so the cloud worker can start from it"
    )]
    CloudBaseNotPushed { base: String },
    #[error(
        "the task branch {branch} has commits that are not on origin; push {branch} to origin first so the cloud worker can continue from them"
    )]
    CloudBranchNotPushed { branch: String },
    #[error(
        "the task branch {branch} on origin was rewritten in a way crewdeck did not ask for; make it contain commit {commit} from the local task worktree again"
    )]
    CloudBranchDiverged { branch: String, commit: String },
    #[error("crewdeck could not fetch the task branch {branch} from origin")]
    CloudFetch {
        branch: String,
        #[source]
        source: crewdeck_git::Error,
    },
}

pub fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = Vec::new();
    let mut current = Some(error);
    while let Some(error) = current {
        let text = error.to_string();
        if parts.last() != Some(&text) {
            parts.push(text);
        }
        current = error.source();
    }
    parts.join(": ")
}
