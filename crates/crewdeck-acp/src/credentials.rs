use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::Value;

use crate::types::message_chunks_continue;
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
    fn event(self, text: String, message_id: Option<String>) -> SessionEvent {
        match self {
            Self::AgentMessage => SessionEvent::AgentMessageChunk { text, message_id },
            Self::AgentThought => SessionEvent::AgentThoughtChunk { text, message_id },
            Self::UserMessage => SessionEvent::UserMessageChunk { text, message_id },
        }
    }
}

#[derive(Debug)]
struct HeldPiece {
    pos: u64,
    message_id: Option<String>,
    text: String,
}

#[derive(Debug)]
struct ScanPiece {
    pos: Option<u64>,
    message_id: Option<String>,
    text: String,
}

#[derive(Debug)]
struct ScanOutcome {
    outputs: Vec<String>,
    held: Vec<(usize, String)>,
}

#[derive(Debug, Default)]
struct StreamState {
    last_explicit_id: Option<String>,
    interrupted: bool,
    held: Vec<HeldPiece>,
}

#[derive(Debug)]
struct OutputSlot {
    events: Vec<SessionEvent>,
    open: bool,
}

#[derive(Debug)]
pub(crate) struct StreamRedactor {
    key: Option<ApiKey>,
    next_pos: u64,
    output: BTreeMap<u64, OutputSlot>,
    streams: [StreamState; 3],
    message_ids: BTreeMap<String, String>,
    used_message_ids: BTreeSet<String>,
    next_message_surrogate: u64,
}

impl StreamRedactor {
    pub(crate) fn new(key: Option<ApiKey>) -> Self {
        Self {
            key: key.filter(|key| !key.expose().is_empty()),
            next_pos: 0,
            output: BTreeMap::new(),
            streams: [
                StreamState::default(),
                StreamState::default(),
                StreamState::default(),
            ],
            message_ids: BTreeMap::new(),
            used_message_ids: BTreeSet::new(),
            next_message_surrogate: 0,
        }
    }

    pub(crate) fn push(&mut self, event: SessionEvent) -> Vec<SessionEvent> {
        let Some(key) = self.key.clone() else {
            return vec![event];
        };
        match event {
            SessionEvent::AgentMessageChunk { text, message_id } => {
                self.push_text(TextStream::AgentMessage, &text, message_id.as_deref(), &key);
            }
            SessionEvent::AgentThoughtChunk { text, message_id } => {
                self.push_text(TextStream::AgentThought, &text, message_id.as_deref(), &key);
            }
            SessionEvent::UserMessageChunk { text, message_id } => {
                self.push_text(TextStream::UserMessage, &text, message_id.as_deref(), &key);
            }
            SessionEvent::ToolCall(info) => {
                self.insert_output(vec![SessionEvent::ToolCall(info.redact(&key))], false);
                self.tool_boundary(&key);
            }
            SessionEvent::ToolCallUpdate(info) => {
                self.insert_output(vec![SessionEvent::ToolCallUpdate(info.redact(&key))], false);
                self.tool_boundary(&key);
            }
            SessionEvent::Usage(usage) => {
                self.insert_output(vec![SessionEvent::Usage(usage.redact(&key))], false);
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
            self.settle_stream(stream, &key);
        }
        self.drain_ready()
    }

    fn push_text(
        &mut self,
        stream: TextStream,
        text: &str,
        message_id: Option<&str>,
        key: &ApiKey,
    ) {
        let index = stream.index();
        let continues = {
            let state = &self.streams[index];
            message_chunks_continue(
                state.last_explicit_id.as_deref(),
                message_id,
                state.interrupted,
            )
        };
        if !continues {
            self.settle_stream(stream, key);
        }
        let mut pieces = {
            let state = &mut self.streams[index];
            if let Some(message_id) = message_id {
                state.last_explicit_id = Some(message_id.to_owned());
            } else if !continues {
                state.last_explicit_id = None;
            }
            state.interrupted = false;
            std::mem::take(&mut state.held)
                .into_iter()
                .map(|piece| ScanPiece {
                    pos: Some(piece.pos),
                    message_id: piece.message_id,
                    text: piece.text,
                })
                .collect::<Vec<_>>()
        };
        pieces.push(ScanPiece {
            pos: None,
            message_id: message_id.map(str::to_owned),
            text: text.to_owned(),
        });
        let scan = scan_pieces(&pieces, key.expose(), false);
        self.apply_scan(stream, pieces, scan, key);
    }

    fn tool_boundary(&mut self, key: &ApiKey) {
        for stream in [
            TextStream::AgentMessage,
            TextStream::AgentThought,
            TextStream::UserMessage,
        ] {
            let index = stream.index();
            if self.streams[index].last_explicit_id.is_none() {
                self.settle_stream(stream, key);
            }
            self.streams[index].interrupted = true;
        }
    }

    fn settle_stream(&mut self, stream: TextStream, key: &ApiKey) {
        let pieces = {
            let state = &mut self.streams[stream.index()];
            if state.held.is_empty() {
                return;
            }
            std::mem::take(&mut state.held)
                .into_iter()
                .map(|piece| ScanPiece {
                    pos: Some(piece.pos),
                    message_id: piece.message_id,
                    text: piece.text,
                })
                .collect::<Vec<_>>()
        };
        let scan = scan_pieces(&pieces, key.expose(), true);
        for (piece, output) in pieces.into_iter().zip(scan.outputs) {
            let Some(pos) = piece.pos else {
                continue;
            };
            if !output.is_empty() {
                let message_id = self.output_message_id(piece.message_id.as_deref(), key);
                self.append_output(pos, stream.event(output, message_id));
            }
            let message_id = self.output_message_id(piece.message_id.as_deref(), key);
            self.close_output(pos, stream.event(String::new(), message_id));
        }
    }

    fn apply_scan(
        &mut self,
        stream: TextStream,
        pieces: Vec<ScanPiece>,
        scan: ScanOutcome,
        key: &ApiKey,
    ) {
        let mut held_parts = scan.held.into_iter().collect::<BTreeMap<_, _>>();
        let mut next_held = Vec::new();
        for (piece_index, (piece, output)) in pieces.into_iter().zip(scan.outputs).enumerate() {
            let held_text = held_parts.remove(&piece_index);
            match piece.pos {
                Some(pos) => {
                    if !output.is_empty() {
                        let message_id = self.output_message_id(piece.message_id.as_deref(), key);
                        self.append_output(pos, stream.event(output, message_id));
                    }
                    if let Some(text) = held_text {
                        next_held.push(HeldPiece {
                            pos,
                            message_id: piece.message_id,
                            text,
                        });
                    } else {
                        let message_id = self.output_message_id(piece.message_id.as_deref(), key);
                        self.close_output(pos, stream.event(String::new(), message_id));
                    }
                }
                None => {
                    if !output.is_empty() || held_text.is_none() {
                        let message_id = self.output_message_id(piece.message_id.as_deref(), key);
                        self.insert_output(vec![stream.event(output, message_id)], false);
                    }
                    if let Some(text) = held_text {
                        let pos = self.insert_output(Vec::new(), true);
                        next_held.push(HeldPiece {
                            pos,
                            message_id: piece.message_id,
                            text,
                        });
                    }
                }
            }
        }
        self.streams[stream.index()].held = next_held;
    }

    fn output_message_id(&mut self, message_id: Option<&str>, key: &ApiKey) -> Option<String> {
        let original = message_id?;
        if let Some(mapped) = self.message_ids.get(original) {
            return Some(mapped.clone());
        }
        let redacted = redact_text(original, key);
        let mapped = if redacted == original && !self.used_message_ids.contains(original) {
            original.to_owned()
        } else {
            loop {
                self.next_message_surrogate += 1;
                let candidate = format!("redacted-message-{}", self.next_message_surrogate);
                if !self.used_message_ids.contains(&candidate) {
                    break candidate;
                }
            }
        };
        self.used_message_ids.insert(mapped.clone());
        self.message_ids.insert(original.to_owned(), mapped.clone());
        Some(mapped)
    }

    fn insert_output(&mut self, events: Vec<SessionEvent>, open: bool) -> u64 {
        let pos = self.next_pos;
        self.next_pos += 1;
        self.output.insert(pos, OutputSlot { events, open });
        pos
    }

    fn append_output(&mut self, pos: u64, event: SessionEvent) {
        if let Some(slot) = self.output.get_mut(&pos) {
            slot.events.push(event);
        }
    }

    fn close_output(&mut self, pos: u64, empty: SessionEvent) {
        if let Some(slot) = self.output.get_mut(&pos) {
            if slot.events.is_empty() {
                slot.events.push(empty);
            }
            slot.open = false;
        }
    }

    fn drain_ready(&mut self) -> Vec<SessionEvent> {
        let mut output = Vec::new();
        while matches!(self.output.first_key_value(), Some((_, slot)) if !slot.open) {
            let Some((_, mut slot)) = self.output.pop_first() else {
                break;
            };
            output.append(&mut slot.events);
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

fn scan_pieces(pieces: &[ScanPiece], key: &str, force: bool) -> ScanOutcome {
    let text = pieces
        .iter()
        .map(|piece| piece.text.as_str())
        .collect::<String>();
    let held_len = if force {
        0
    } else {
        redact_settled(&text, key).1.len()
    };
    let settled_len = text.len() - held_len;
    let mut starts = Vec::with_capacity(pieces.len());
    let mut start = 0;
    for piece in pieces {
        starts.push(start);
        start += piece.text.len();
    }
    let mut outputs = vec![String::new(); pieces.len()];
    let mut position = 0;
    let mut piece_index = 0;
    while position < settled_len {
        while piece_index + 1 < pieces.len() && position >= starts[piece_index + 1] {
            piece_index += 1;
        }
        let rest = &text[position..];
        if rest.starts_with(key) {
            outputs[piece_index].push_str("[redacted]");
            position += key.len();
        } else {
            let Some(next) = rest.chars().next() else {
                break;
            };
            outputs[piece_index].push(next);
            position += next.len_utf8();
        }
    }
    let mut held = Vec::new();
    if held_len > 0 {
        for (index, piece) in pieces.iter().enumerate() {
            let piece_start = starts[index];
            let piece_end = piece_start + piece.text.len();
            let held_start = piece_start.max(settled_len);
            if held_start < piece_end {
                held.push((index, text[held_start..piece_end].to_owned()));
            }
        }
    }
    ScanOutcome { outputs, held }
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
            resolved_model: self.resolved_model.redact(key),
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
            Self::CloudUnsupported { agent } => Self::CloudUnsupported { agent },
            Self::CloudRepoNotConnected { repo } => Self::CloudRepoNotConnected {
                repo: repo.redact(key),
            },
            Self::CloudRepoRefused { repo, message } => Self::CloudRepoRefused {
                repo: repo.redact(key),
                message: message.redact(key),
            },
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MessageText, ToolKind, ToolStatus};

    const KEY: &str = "sk-ant-test-fake-0000";

    fn redactor() -> StreamRedactor {
        StreamRedactor::new(Some(ApiKey::new(KEY)))
    }

    fn agent_chunk(text: &str, message_id: Option<&str>) -> SessionEvent {
        SessionEvent::AgentMessageChunk {
            text: text.to_owned(),
            message_id: message_id.map(str::to_owned),
        }
    }

    fn tool_call() -> SessionEvent {
        SessionEvent::ToolCall(ToolCallInfo {
            tool_call_id: "call-1".to_owned(),
            title: "tool".to_owned(),
            name: None,
            kind: ToolKind::Execute,
            status: ToolStatus::InProgress,
            raw_input: None,
            locations: Vec::new(),
        })
    }

    fn usage() -> SessionEvent {
        SessionEvent::Usage(UsageSnapshot {
            used: 1,
            size: 100,
            cost: None,
            total_acu_cost: None,
        })
    }

    fn chunk_ids(events: &[SessionEvent]) -> Vec<Option<&str>> {
        events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::AgentMessageChunk { message_id, .. } => Some(message_id.as_deref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn settled_safe_text_streams_before_a_possible_key_suffix() {
        let mut redactor = redactor();
        let first = redactor.push(agent_chunk("I will check the files", None));
        assert_eq!(first, vec![agent_chunk("I will check the file", None)]);
        let second = redactor.push(tool_call());
        assert_eq!(second, vec![agent_chunk("s", None), tool_call()]);
        assert!(redactor.flush().is_empty());
    }

    #[test]
    fn same_message_key_split_across_a_tool_is_redacted_in_input_order() {
        for stream in [
            TextStream::AgentMessage,
            TextStream::AgentThought,
            TextStream::UserMessage,
        ] {
            let mut redactor = redactor();
            let first = stream.event("token sk-ant-te".to_owned(), Some("m1".to_owned()));
            let second = stream.event("st-fake-0000 done".to_owned(), Some("m1".to_owned()));
            let mut events = redactor.push(first);
            assert!(redactor.push(tool_call()).is_empty());
            events.extend(redactor.push(second));
            assert_eq!(
                events,
                vec![
                    stream.event("token ".to_owned(), Some("m1".to_owned())),
                    stream.event("[redacted]".to_owned(), Some("m1".to_owned())),
                    tool_call(),
                    stream.event(" done".to_owned(), Some("m1".to_owned())),
                ]
            );
            assert!(
                events
                    .iter()
                    .all(|event| { !serde_json::to_string(event).unwrap().contains(KEY) })
            );
        }
    }

    #[test]
    fn different_message_ids_do_not_share_a_redaction_window() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("token sk-ant-te", Some("m1")));
        assert!(redactor.push(tool_call()).is_empty());
        events.extend(redactor.push(agent_chunk("st-fake-0000 done", Some("m2"))));
        assert_eq!(
            events,
            vec![
                agent_chunk("token ", Some("m1")),
                agent_chunk("sk-ant-te", Some("m1")),
                tool_call(),
                agent_chunk("st-fake-0000 done", Some("m2")),
            ]
        );
        let mut reply = MessageText::default();
        for event in &events {
            reply.push_event(event);
        }
        assert_eq!(reply.as_str(), "token sk-ant-te\n\nst-fake-0000 done");
    }

    #[test]
    fn a_tool_separates_identified_text_from_unidentified_text() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("token sk-ant-te", Some("m1")));
        assert!(redactor.push(tool_call()).is_empty());
        events.extend(redactor.push(agent_chunk("st-fake-0000 done", None)));
        assert_eq!(
            events,
            vec![
                agent_chunk("token ", Some("m1")),
                agent_chunk("sk-ant-te", Some("m1")),
                tool_call(),
                agent_chunk("st-fake-0000 done", None),
            ]
        );
        let mut reply = MessageText::default();
        for event in &events {
            reply.push_event(event);
        }
        assert_eq!(reply.as_str(), "token sk-ant-te\n\nst-fake-0000 done");
    }

    #[test]
    fn usage_does_not_settle_a_redaction_window_or_pass_held_text() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("token sk-ant-te", None));
        assert!(redactor.push(usage()).is_empty());
        events.extend(redactor.push(agent_chunk("st-fake-0000 done", None)));
        assert_eq!(
            events,
            vec![
                agent_chunk("token ", None),
                agent_chunk("[redacted]", None),
                usage(),
                agent_chunk(" done", None),
            ]
        );
    }

    #[test]
    fn an_entirely_redacted_message_keeps_its_boundary_metadata() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("before", Some("m0")));
        events.extend(redactor.push(agent_chunk(KEY, Some("m1"))));
        events.extend(redactor.push(agent_chunk("after", Some("m2"))));
        assert_eq!(
            events,
            vec![
                agent_chunk("before", Some("m0")),
                agent_chunk("[redacted]", Some("m1")),
                agent_chunk("after", Some("m2")),
            ]
        );
        let mut reply = MessageText::default();
        for event in &events {
            reply.push_event(event);
        }
        assert_eq!(reply.as_str(), "before\n\n[redacted]\n\nafter");
    }

    #[test]
    fn an_unidentified_message_after_a_tool_uses_the_tool_fallback() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("sk-ant-te", Some("m1")));
        assert!(redactor.push(tool_call()).is_empty());
        events.extend(redactor.push(agent_chunk("sk-ant-te", None)));
        assert_eq!(
            events,
            vec![agent_chunk("sk-ant-te", Some("m1")), tool_call()]
        );
        assert_eq!(
            redactor.push(tool_call()),
            vec![agent_chunk("sk-ant-te", None), tool_call()]
        );
    }

    #[test]
    fn an_explicit_message_boundary_settles_an_unidentified_continuation_window() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("sk-ant-te", Some("m1")));
        events.extend(redactor.push(agent_chunk("st-fake-0000 sk-ant-te", None)));
        events.extend(redactor.push(agent_chunk("st-fake-0000", Some("m2"))));
        assert_eq!(
            events,
            vec![
                agent_chunk("[redacted]", Some("m1")),
                agent_chunk(" ", None),
                agent_chunk("sk-ant-te", None),
                agent_chunk("st-fake-0000", Some("m2")),
            ]
        );
    }

    #[test]
    fn sensitive_message_ids_use_stable_collision_free_surrogates() {
        let mut redactor = redactor();
        let first = redactor.push(agent_chunk("hello", Some(KEY)));
        let repeat = redactor.push(agent_chunk("again", Some(KEY)));
        let literal = redactor.push(agent_chunk("literal", Some("[redacted]")));
        assert_eq!(chunk_ids(&first), vec![Some("redacted-message-1")]);
        assert_eq!(chunk_ids(&repeat), vec![Some("redacted-message-1")]);
        assert_eq!(chunk_ids(&literal), vec![Some("[redacted]")]);
    }

    #[test]
    fn literal_surrogate_names_are_remapped_when_they_would_collide() {
        let mut redactor = redactor();
        let first = redactor.push(agent_chunk("hello", Some(KEY)));
        let literal = redactor.push(agent_chunk("literal", Some("redacted-message-1")));
        assert_eq!(chunk_ids(&first), vec![Some("redacted-message-1")]);
        assert_eq!(chunk_ids(&literal), vec![Some("redacted-message-2")]);
    }

    #[test]
    fn an_idless_continuation_keeps_the_identified_window_open_across_a_tool() {
        for stream in [
            TextStream::AgentMessage,
            TextStream::AgentThought,
            TextStream::UserMessage,
        ] {
            let mut redactor = redactor();
            let mut events =
                redactor.push(stream.event("token sk-ant-te".to_owned(), Some("m1".to_owned())));
            events.extend(redactor.push(stream.event("st-fake".to_owned(), None)));
            assert!(redactor.push(tool_call()).is_empty());
            events.extend(
                redactor.push(stream.event("-0000 done".to_owned(), Some("m1".to_owned()))),
            );
            assert_eq!(
                events,
                vec![
                    stream.event("token ".to_owned(), Some("m1".to_owned())),
                    stream.event("[redacted]".to_owned(), Some("m1".to_owned())),
                    stream.event(String::new(), None),
                    tool_call(),
                    stream.event(" done".to_owned(), Some("m1".to_owned())),
                ]
            );
            assert!(
                events
                    .iter()
                    .all(|event| !serde_json::to_string(event).unwrap().contains(KEY))
            );
            if stream == TextStream::AgentMessage {
                let mut reply = MessageText::default();
                for event in &events {
                    reply.push_event(event);
                }
                assert_eq!(reply.as_str(), "token [redacted] done");
            }
        }
    }

    #[test]
    fn a_chunk_consumed_by_redaction_preserves_the_explicit_message_identity() {
        let mut redactor = redactor();
        let mut events = redactor.push(agent_chunk("sk-ant-te", Some("m1")));
        events.extend(redactor.push(agent_chunk("st-fake-0000", None)));
        events.extend(redactor.push(agent_chunk("after", Some("m2"))));
        assert_eq!(
            events,
            vec![
                agent_chunk("[redacted]", Some("m1")),
                agent_chunk("", None),
                agent_chunk("after", Some("m2")),
            ]
        );
        let mut reply = MessageText::default();
        for event in &events {
            reply.push_event(event);
        }
        assert_eq!(reply.as_str(), "[redacted]\n\nafter");
    }
}
