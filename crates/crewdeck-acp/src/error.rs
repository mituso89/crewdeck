use std::path::PathBuf;

use crewdeck_types::AgentKind;

use crate::AuthMethodInfo;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{agent} sign-in required: {message}")]
    SignInRequired {
        agent: AgentKind,
        message: String,
        auth_methods: Vec<AuthMethodInfo>,
    },
    #[error("{agent} is not installed: `{}` is not on PATH", program.display())]
    NotInstalled { agent: AgentKind, program: PathBuf },
    #[error("{agent} cannot turn off its built-in tools")]
    BuiltInToolsUnsupported { agent: AgentKind },
    #[error("the agent failed to start: {0}")]
    Spawn(String),
    #[error("the agent startup did not finish in time")]
    StartupTimeout,
    #[error("the agent session is closed")]
    Closed,
    #[error("the agent did not answer session/close in time")]
    CloseTimeout,
    #[error("agent RPC error {code}: {message}{}", details_suffix(.details.as_deref()))]
    Rpc {
        code: i32,
        message: String,
        details: Option<String>,
    },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

fn details_suffix(details: Option<&str>) -> String {
    details
        .map(|details| format!(": {details}"))
        .unwrap_or_default()
}
