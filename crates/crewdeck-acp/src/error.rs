use crate::AuthMethodInfo;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("sign-in required: {message}")]
    SignInRequired {
        message: String,
        auth_methods: Vec<AuthMethodInfo>,
    },
    #[error("the agent failed to start: {0}")]
    Spawn(String),
    #[error("the agent session is closed")]
    Closed,
    #[error("agent RPC error {code}: {message}")]
    Rpc { code: i32, message: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
