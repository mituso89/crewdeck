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
}
