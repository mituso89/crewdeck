use std::error::Error as _;
use std::sync::OnceLock;
use std::time::Duration;

use crewdeck_types::SecretText;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION, USER_AGENT};
use reqwest::{Client, Method, StatusCode, redirect};
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

use crate::connection::{is_this_computer, web_address};
use crate::text::command_message;
use crate::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
const JSON: &str = "application/json";
const ANSWER_MAX_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct WebApi {
    host: &'static str,
    address: String,
    root: String,
    client: Client,
    timeout: Duration,
    token_header: HeaderName,
    token: HeaderValue,
    extra_header: Option<(HeaderName, HeaderValue)>,
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) error: Error,
    pub(crate) status: Option<u16>,
    pub(crate) was_sent: bool,
}

impl Failure {
    pub(crate) fn proves_nothing_happened(&self) -> bool {
        match self.status {
            Some(status) => status < 500 && status != 408,
            None => !self.was_sent,
        }
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        failure.error
    }
}

impl WebApi {
    pub(crate) fn new(
        host: &'static str,
        address: &str,
        api_folder: &str,
        token_header: HeaderName,
        token: &SecretText,
        timeout: Duration,
    ) -> Result<Self> {
        let web = web_address(address);
        let on_this_computer = Url::parse(&web)
            .ok()
            .and_then(|server| server.host_str().map(is_this_computer))
            .unwrap_or_default();
        let client = client(on_this_computer).map_err(|error| Error::Offline {
            host,
            stderr: reason(error),
        })?;
        let mut token =
            HeaderValue::from_str(token.reveal())
                .ok()
                .ok_or_else(|| Error::TokenRefused {
                    host,
                    address: address.to_owned(),
                })?;
        token.set_sensitive(true);
        Ok(Self {
            host,
            address: address.to_owned(),
            root: format!("{web}/{api_folder}/"),
            client,
            timeout,
            token_header,
            token,
            extra_header: None,
        })
    }

    pub(crate) fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.extra_header = Some((name, value));
        self
    }

    pub(crate) async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Failure> {
        self.ask(Method::GET, path, query, None).await
    }

    pub(crate) async fn ask<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<T, Failure> {
        let answer = self.send(method, path, query, body).await?;
        self.read(&answer)
    }

    pub(crate) fn read<T: DeserializeOwned>(&self, answer: &[u8]) -> Result<T, Failure> {
        serde_json::from_slice(answer).map_err(|error| self.malformed(error.to_string()))
    }

    pub(crate) async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Vec<u8>, Failure> {
        self.send_as(method, path, query, body, JSON).await
    }

    pub(crate) async fn send_as(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        body_type: &'static str,
    ) -> Result<Vec<u8>, Failure> {
        let mut url = Url::parse(&format!("{}{path}", self.root))
            .map_err(|error| self.malformed(error.to_string()))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .client
            .request(method, url)
            .timeout(self.timeout)
            .header(USER_AGENT, "crewdeck")
            .header(ACCEPT, "application/json")
            .header(self.token_header.clone(), self.token.clone());
        if let Some((name, value)) = &self.extra_header {
            request = request.header(name.clone(), value.clone());
        }
        if let Some(body) = body {
            request = request
                .header(CONTENT_TYPE, body_type)
                .body(body.to_string());
        }
        let mut response = request.send().await.map_err(|error| self.lost(error))?;
        let status = response.status();
        let moved_to = response
            .headers()
            .get(LOCATION)
            .and_then(|to| to.to_str().ok())
            .map(command_message);
        let mut answer = Vec::new();
        while let Some(part) = response.chunk().await.map_err(|error| self.lost(error))? {
            if answer.len() + part.len() > ANSWER_MAX_BYTES {
                return Err(self.malformed("the answer was too large".to_owned()));
            }
            answer.extend_from_slice(&part);
        }
        if status.is_success() && status != StatusCode::NON_AUTHORITATIVE_INFORMATION {
            return Ok(answer);
        }
        Err(Failure {
            error: self.refusal(status, moved_to, &answer),
            status: Some(status.as_u16()),
            was_sent: true,
        })
    }

    fn lost(&self, error: reqwest::Error) -> Failure {
        let was_sent = !error.is_connect() && !error.is_builder();
        let error = if error.is_timeout() {
            Error::TimedOut { host: self.host }
        } else {
            Error::Offline {
                host: self.host,
                stderr: reason(error),
            }
        };
        Failure {
            error,
            status: None,
            was_sent,
        }
    }

    fn malformed(&self, detail: String) -> Failure {
        Failure {
            error: Error::MalformedAnswer {
                host: self.host,
                detail,
            },
            status: None,
            was_sent: true,
        }
    }

    fn refusal(&self, status: StatusCode, moved_to: Option<String>, answer: &[u8]) -> Error {
        let host = self.host;
        let address = self.address.clone();
        let stderr = said(answer).unwrap_or_else(|| format!("HTTP {status}"));
        match status.as_u16() {
            300..=399 => Error::Redirected {
                host,
                address,
                to: moved_to.unwrap_or_else(|| "another address".to_owned()),
            },
            203 | 401 => Error::TokenRefused { host, address },
            403 => Error::NotPermitted {
                host,
                by: host,
                stderr,
            },
            404 => Error::NotFoundOnHost { host, address },
            429 => Error::RateLimited {
                host,
                by: host,
                stderr,
            },
            502..=504 => Error::Offline { host, stderr },
            status => Error::HostRefused {
                host,
                status,
                stderr,
            },
        }
    }
}

pub(crate) fn encoded(path: &str) -> String {
    let mut text = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            text.push(char::from(byte));
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

fn client(on_this_computer: bool) -> reqwest::Result<Client> {
    static DIRECT: OnceLock<Client> = OnceLock::new();
    static USUAL: OnceLock<Client> = OnceLock::new();
    let shared = if on_this_computer { &DIRECT } else { &USUAL };
    if let Some(client) = shared.get() {
        return Ok(client.clone());
    }
    let builder = Client::builder()
        .redirect(redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .connect_timeout(CONNECT_TIMEOUT);
    let client = if on_this_computer {
        builder.no_proxy()
    } else {
        builder
    }
    .build()?;
    Ok(shared.get_or_init(|| client).clone())
}

fn reason(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    command_message(&text)
}

fn said(answer: &[u8]) -> Option<String> {
    let answer: Value = serde_json::from_slice(answer).ok()?;
    let mut words = Vec::new();
    for field in ["message", "error", "error_description"] {
        collect_texts(answer.get(field), &mut words);
    }
    (!words.is_empty()).then(|| command_message(&words.join("; ")))
}

fn collect_texts(value: Option<&Value>, words: &mut Vec<String>) {
    match value {
        Some(Value::String(text)) => words.push(text.clone()),
        Some(Value::Array(values)) => {
            for value in values {
                collect_texts(Some(value), words);
            }
        }
        Some(Value::Object(fields)) => {
            for (field, value) in fields {
                let mut texts = Vec::new();
                collect_texts(Some(value), &mut texts);
                words.extend(texts.into_iter().map(|text| format!("{field}: {text}")));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::said;

    #[test]
    fn the_reason_is_read_from_every_form_of_error_answer() {
        for (answer, expected) in [
            (
                r#"{"message":"SHA does not match HEAD of source branch: abc"}"#,
                Some("SHA does not match HEAD of source branch: abc"),
            ),
            (
                r#"{"message":["Another open merge request already exists for this source branch: !1"]}"#,
                Some("Another open merge request already exists for this source branch: !1"),
            ),
            (
                r#"{"message":{"base":["is wrong"],"title":["is too long"]}}"#,
                Some("base: is wrong; title: is too long"),
            ),
            (
                r#"{"error":"insufficient_scope","error_description":"The request requires higher privileges."}"#,
                Some("insufficient_scope; The request requires higher privileges."),
            ),
            (r#"{"other":1}"#, None),
            ("<html>Bad gateway</html>", None),
        ] {
            assert_eq!(said(answer.as_bytes()).as_deref(), expected, "{answer}");
        }
    }
}
