use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::{
    AgentInfo, AuthMethodInfo, CheckReport, CostSnapshot, Error, ModelOption, OfferedOption,
    PermissionRequest, SessionEvent, ToolCallInfo, ToolCallUpdateInfo, UsageSnapshot,
};

#[derive(Clone, Default, Debug)]
pub enum Credentials {
    #[default]
    AgentLogin,
    AnthropicApiKey(ApiKey),
}

#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

pub(crate) trait Redact {
    fn redact(self, key: &ApiKey) -> Self;
}

pub(crate) fn redact<T>(value: T, key: Option<&ApiKey>) -> T
where
    T: Redact,
{
    match key.filter(|key| !key.expose().is_empty()) {
        Some(key) => value.redact(key),
        None => value,
    }
}

fn redact_text(text: &str, key: &ApiKey) -> String {
    text.replace(key.expose(), "[redacted]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextStream {
    AgentMessage,
    AgentThought,
    UserMessage,
}

impl TextStream {
    fn of(event: &SessionEvent) -> Option<(Self, &str, Option<&str>)> {
        match event {
            SessionEvent::AgentMessageChunk { text, message_id } => {
                Some((Self::AgentMessage, text, message_id.as_deref()))
            }
            SessionEvent::AgentThoughtChunk { text, message_id } => {
                Some((Self::AgentThought, text, message_id.as_deref()))
            }
            SessionEvent::UserMessageChunk { text, message_id } => {
                Some((Self::UserMessage, text, message_id.as_deref()))
            }
            _ => None,
        }
    }

    fn event(self, text: String, message_id: Option<String>) -> SessionEvent {
        match self {
            Self::AgentMessage => SessionEvent::AgentMessageChunk { text, message_id },
            Self::AgentThought => SessionEvent::AgentThoughtChunk { text, message_id },
            Self::UserMessage => SessionEvent::UserMessageChunk { text, message_id },
        }
    }
}

#[derive(Debug)]
struct PendingText {
    seq: u64,
    message_id: Option<String>,
    text: String,
}

#[derive(Debug)]
pub(crate) struct StreamRedactor {
    key: Option<ApiKey>,
    next_seq: u64,
    emit_seq: u64,
    ready: BTreeMap<u64, Vec<SessionEvent>>,
    streams: [Vec<PendingText>; 3],
}

impl StreamRedactor {
    pub(crate) fn new(key: Option<ApiKey>) -> Self {
        Self {
            key: key.filter(|key| !key.expose().is_empty()),
            next_seq: 0,
            emit_seq: 0,
            ready: BTreeMap::new(),
            streams: [Vec::new(), Vec::new(), Vec::new()],
        }
    }

    pub(crate) fn push(&mut self, event: SessionEvent) -> Vec<SessionEvent> {
        let Some(key) = self.key.clone() else {
            return vec![event];
        };
        let seq = self.next_seq;
        self.next_seq += 1;
        match TextStream::of(&event) {
            Some((stream, text, id)) => {
                let resolved = {
                    let pending = &mut self.streams[stream.index()];
                    pending.push(PendingText {
                        seq,
                        message_id: id.map(str::to_owned),
                        text: text.to_owned(),
                    });
                    resolve_pending(stream, pending, &key, false)
                };
                if let Some(events) = resolved {
                    for (seq, events) in events {
                        self.ready.insert(seq, events);
                    }
                }
            }
            None => {
                self.ready.insert(seq, vec![event.redact(&key)]);
            }
        }
        self.drain_ready()
    }

    pub(crate) fn flush(&mut self) -> Vec<SessionEvent> {
        let Some(key) = self.key.clone() else {
            return Vec::new();
        };
        for stream in [
            TextStream::AgentMessage,
            TextStream::AgentThought,
            TextStream::UserMessage,
        ] {
            let resolved = {
                let pending = &mut self.streams[stream.index()];
                resolve_pending(stream, pending, &key, true)
            };
            if let Some(events) = resolved {
                for (seq, events) in events {
                    self.ready.insert(seq, events);
                }
            }
        }
        self.drain_ready()
    }

    fn drain_ready(&mut self) -> Vec<SessionEvent> {
        let mut output = Vec::new();
        while let Some(mut events) = self.ready.remove(&self.emit_seq) {
            output.append(&mut events);
            self.emit_seq += 1;
        }
        output
    }
}

impl TextStream {
    fn index(self) -> usize {
        match self {
            Self::AgentMessage => 0,
            Self::AgentThought => 1,
            Self::UserMessage => 2,
        }
    }
}

fn resolve_pending(
    stream: TextStream,
    pending: &mut Vec<PendingText>,
    key: &ApiKey,
    force: bool,
) -> Option<Vec<(u64, Vec<SessionEvent>)>> {
    if pending.is_empty() {
        return None;
    }
    let text = pending
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    if !force && !redact_settled(&text, key.expose()).1.is_empty() {
        return None;
    }
    let chunks = std::mem::take(pending);
    let pieces = redact_chunked(&chunks, key.expose());
    Some(
        chunks
            .into_iter()
            .zip(pieces)
            .map(|(chunk, text)| {
                let events = if text.is_empty() {
                    Vec::new()
                } else {
                    let message_id = chunk.message_id.map(|id| redact_text(&id, key));
                    vec![stream.event(text, message_id)]
                };
                (chunk.seq, events)
            })
            .collect(),
    )
}

fn redact_chunked(chunks: &[PendingText], key: &str) -> Vec<String> {
    let text = chunks
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    let mut starts = Vec::with_capacity(chunks.len());
    let mut start = 0;
    for chunk in chunks {
        starts.push(start);
        start += chunk.text.len();
    }
    let mut output = vec![String::new(); chunks.len()];
    let mut position = 0;
    let mut chunk_index = 0;
    while position < text.len() {
        while chunk_index + 1 < chunks.len() && position >= starts[chunk_index + 1] {
            chunk_index += 1;
        }
        let rest = &text[position..];
        if rest.starts_with(key) {
            output[chunk_index].push_str("[redacted]");
            position += key.len();
        } else {
            let Some(next) = rest.chars().next() else {
                break;
            };
            output[chunk_index].push(next);
            position += next.len_utf8();
        }
    }
    output
}

fn redact_settled(text: &str, key: &str) -> (String, String) {
    let mut safe = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        if rest.starts_with(key) {
            safe.push_str("[redacted]");
            rest = &rest[key.len()..];
        } else if key.starts_with(rest) {
            return (safe, rest.to_owned());
        } else {
            safe.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    (safe, String::new())
}

fn redact_value(value: &mut Value, key: &ApiKey) {
    match value {
        Value::String(text) => *text = redact_text(text, key),
        Value::Array(items) => {
            for item in items {
                redact_value(item, key);
            }
        }
        Value::Object(object) => {
            let redacted = std::mem::take(object)
                .into_iter()
                .map(|(name, mut item)| {
                    redact_value(&mut item, key);
                    (redact_text(&name, key), item)
                })
                .collect();
            *object = redacted;
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

impl Redact for String {
    fn redact(self, key: &ApiKey) -> Self {
        redact_text(&self, key)
    }
}

impl Redact for PathBuf {
    fn redact(self, key: &ApiKey) -> Self {
        if self.to_string_lossy().contains(key.expose()) {
            Self::from(redact_text(&self.to_string_lossy(), key))
        } else {
            self
        }
    }
}

impl Redact for Value {
    fn redact(mut self, key: &ApiKey) -> Self {
        redact_value(&mut self, key);
        self
    }
}

impl<T> Redact for Option<T>
where
    T: Redact,
{
    fn redact(self, key: &ApiKey) -> Self {
        self.map(|value| value.redact(key))
    }
}

impl<T> Redact for Vec<T>
where
    T: Redact,
{
    fn redact(self, key: &ApiKey) -> Self {
        self.into_iter().map(|value| value.redact(key)).collect()
    }
}

impl Redact for ToolCallInfo {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            tool_call_id: self.tool_call_id.redact(key),
            title: self.title.redact(key),
            name: self.name.redact(key),
            kind: self.kind,
            status: self.status,
            raw_input: self.raw_input.redact(key),
            locations: self.locations.redact(key),
        }
    }
}

impl Redact for ToolCallUpdateInfo {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            tool_call_id: self.tool_call_id.redact(key),
            title: self.title.redact(key),
            name: self.name.redact(key),
            kind: self.kind,
            status: self.status,
            raw_input: self.raw_input.redact(key),
        }
    }
}

impl Redact for AuthMethodInfo {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            id: self.id.redact(key),
            name: self.name.redact(key),
            description: self.description.redact(key),
        }
    }
}

impl Redact for AgentInfo {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            name: self.name.redact(key),
            title: self.title.redact(key),
            version: self.version.redact(key),
            auth_methods: self.auth_methods.redact(key),
        }
    }
}

impl Redact for ModelOption {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            id: self.id.redact(key),
            name: self.name.redact(key),
            description: self.description.redact(key),
        }
    }
}

impl Redact for CheckReport {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            agent: self.agent.redact(key),
            models: self.models.redact(key),
            current_model: self.current_model.redact(key),
            signed_in: self.signed_in,
        }
    }
}

impl Redact for CostSnapshot {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            amount: self.amount,
            currency: self.currency.redact(key),
        }
    }
}

impl Redact for UsageSnapshot {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            used: self.used,
            size: self.size,
            cost: self.cost.redact(key),
            total_acu_cost: self.total_acu_cost,
        }
    }
}

impl Redact for SessionEvent {
    fn redact(self, key: &ApiKey) -> Self {
        match self {
            Self::AgentMessageChunk { text, message_id } => Self::AgentMessageChunk {
                text: text.redact(key),
                message_id: message_id.redact(key),
            },
            Self::AgentThoughtChunk { text, message_id } => Self::AgentThoughtChunk {
                text: text.redact(key),
                message_id: message_id.redact(key),
            },
            Self::UserMessageChunk { text, message_id } => Self::UserMessageChunk {
                text: text.redact(key),
                message_id: message_id.redact(key),
            },
            Self::ToolCall(info) => Self::ToolCall(info.redact(key)),
            Self::ToolCallUpdate(info) => Self::ToolCallUpdate(info.redact(key)),
            Self::Usage(usage) => Self::Usage(usage.redact(key)),
        }
    }
}

impl Redact for OfferedOption {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            id: self.id.redact(key),
            name: self.name.redact(key),
            kind: self.kind,
        }
    }
}

impl Redact for PermissionRequest {
    fn redact(self, key: &ApiKey) -> Self {
        Self {
            tool_call_id: self.tool_call_id.redact(key),
            tool_call: self.tool_call.redact(key),
            command: self.command.redact(key),
            rule: self.rule.redact(key),
            options: self.options.redact(key),
        }
    }
}

impl Redact for Error {
    fn redact(self, key: &ApiKey) -> Self {
        match self {
            Self::SignInRequired {
                agent,
                message,
                auth_methods,
            } => Self::SignInRequired {
                agent,
                message: message.redact(key),
                auth_methods: auth_methods.redact(key),
            },
            Self::NotInstalled { agent, program } => Self::NotInstalled {
                agent,
                program: program.redact(key),
            },
            Self::UnsupportedCredentials { agent } => Self::UnsupportedCredentials { agent },
            Self::BuiltInToolsUnsupported { agent } => Self::BuiltInToolsUnsupported { agent },
            Self::Spawn(message) => Self::Spawn(message.redact(key)),
            Self::StartupTimeout => Self::StartupTimeout,
            Self::Closed => Self::Closed,
            Self::CloseTimeout => Self::CloseTimeout,
            Self::Rpc { code, message } => Self::Rpc {
                code,
                message: message.redact(key),
            },
            Self::Io(error) => {
                let message = redact_text(&error.to_string(), key);
                Self::Io(std::io::Error::new(error.kind(), message))
            }
        }
    }
}
