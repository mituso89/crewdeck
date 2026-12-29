pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the time of the event is out of range: {0}")]
    Time(#[from] jiff::Error),
    #[error("the link of the event is not a web address: {0}")]
    Link(#[from] url::ParseError),
    #[error("the link of the event starts with `{0}:`, not with `https:` or `http:`")]
    LinkScheme(String),
    #[error("the system's random source failed: {0}")]
    Random(String),
    #[error("a signing key starts with `whsec_`")]
    KeyPrefix,
    #[error("the signing key is not valid base64")]
    KeyEncoding,
    #[error("a signing key holds 24 to 64 bytes, not {0}")]
    KeyLength(usize),
    #[error("the message could not be written as JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the address is not a web address")]
    Address,
    #[error(
        "the address must start with `https:`; `http:` works only for a service on this computer"
    )]
    AddressNotSafe,
    #[error("name the program to run")]
    NoProgram,
    #[error("write the full path of the program, not `{0}`")]
    NotAFullPath(String),
    #[error("there is no program at {0}")]
    NoSuchProgram(String),
    #[error(
        "`{0}` is inside a project folder or crewdeck's own folder, where a crewmate could change it; keep the script somewhere else"
    )]
    ScriptInProject(String),
}
