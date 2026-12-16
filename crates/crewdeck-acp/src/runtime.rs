use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthMethod, CancelNotification, ClientCapabilities, CloseSessionRequest, ContentBlock,
    FileSystemCapabilities, Implementation, InitializeRequest, LoadSessionRequest,
    NewSessionRequest, PermissionOption, PermissionOptionKind as WirePermissionOptionKind,
    PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionNotification, SessionUpdate, SetSessionModeRequest,
    TextContent, ToolCall as WireToolCall, Usage,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::{
    AgentInfo, AgentProfile, AuthMethodInfo, CostSnapshot, Error, PermissionDecision,
    PermissionOptionKind, PermissionRequest, Result, SessionEvent, StartRequest, Started,
    StopReason, ToolCallInfo, ToolCallUpdateInfo, ToolKind, ToolStatus, TurnOutcome, TurnUsage,
    UsageSnapshot,
};

const DEVIN_CONFIG_FILE: &str = "devin-config.json";
const DEVIN_CONFIG: &str =
    r#"{"version":1,"permissions":{"ask":["exec","write","edit","Write(/**)","Write(**)"]}}"#;
const META_EDITABLE_COMMAND: &str = "cognition.ai/editableCommand";
const META_PERMISSION_RULE: &str = "cognition.ai/permissionRule";
const META_TOTAL_ACU_COST: &str = "cognition.ai/totalAcuCost";
const CLOSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECTION_STOP_TIMEOUT: Duration = Duration::from_secs(4);

pub trait AgentRuntime: Send + Sync {
    type Session: AgentSession;

    fn profile(&self) -> &AgentProfile;

    fn new_session(
        &self,
        req: StartRequest,
    ) -> impl Future<Output = Result<Started<Self::Session>>> + Send;

    fn load_session(
        &self,
        req: StartRequest,
        acp_session_id: String,
    ) -> impl Future<Output = Result<Started<Self::Session>>> + Send;
}

pub trait AgentSession: Send + Sync {
    fn acp_session_id(&self) -> &str;

    fn prompt(&self, text: String) -> impl Future<Output = Result<TurnOutcome>> + Send;

    fn steer(&self, text: String) -> impl Future<Output = Result<TurnOutcome>> + Send;

    fn cancel(&self) -> impl Future<Output = Result<()>> + Send;

    fn close(self) -> impl Future<Output = Result<()>> + Send;
}

#[derive(Debug)]
pub struct DevinRuntime {
    program: PathBuf,
    profile: AgentProfile,
    env: BTreeMap<String, String>,
}

impl DevinRuntime {
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            profile: AgentProfile::devin(),
            env: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    async fn start(
        &self,
        req: StartRequest,
        acp_session_id: Option<String>,
    ) -> Result<Started<AcpSession>> {
        tokio::fs::create_dir_all(&req.state_dir).await?;
        let config = req.state_dir.join(DEVIN_CONFIG_FILE);
        tokio::fs::write(&config, DEVIN_CONFIG).await?;
        let args = vec![
            "--config".to_owned(),
            config.to_string_lossy().into_owned(),
            "acp".to_owned(),
            "--model".to_owned(),
            req.model.clone(),
        ];
        connect(
            self.program.clone(),
            args,
            self.env.clone(),
            self.profile.clone(),
            req,
            acp_session_id,
        )
        .await
    }
}

impl Default for DevinRuntime {
    fn default() -> Self {
        Self::new("devin")
    }
}

impl AgentRuntime for DevinRuntime {
    type Session = AcpSession;

    fn profile(&self) -> &AgentProfile {
        &self.profile
    }

    async fn new_session(&self, req: StartRequest) -> Result<Started<Self::Session>> {
        self.start(req, None).await
    }

    async fn load_session(
        &self,
        req: StartRequest,
        acp_session_id: String,
    ) -> Result<Started<Self::Session>> {
        self.start(req, Some(acp_session_id)).await
    }
}

struct Shared {
    profile: AgentProfile,
    permissions: Arc<dyn crate::PermissionHandler>,
    events: mpsc::UnboundedSender<SessionEvent>,
    tool_calls: Mutex<HashMap<String, ToolCallInfo>>,
    closed: AtomicBool,
    closed_watch: watch::Sender<bool>,
    cancel_watch: watch::Sender<u64>,
    latest_acu_cost: Mutex<(u64, Option<f64>)>,
}

impl Shared {
    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.closed_watch.send(true);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    async fn notification(&self, notification: SessionNotification) {
        let event = match notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                text(chunk.content).map(|text| SessionEvent::AgentMessageChunk { text })
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                text(chunk.content).map(|text| SessionEvent::AgentThoughtChunk { text })
            }
            SessionUpdate::UserMessageChunk(chunk) => {
                text(chunk.content).map(|text| SessionEvent::UserMessageChunk { text })
            }
            SessionUpdate::ToolCall(call) => {
                let info = tool_call_info(&call);
                let mut tool_calls = self
                    .tool_calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if is_finished(info.status) {
                    tool_calls.remove(&info.tool_call_id);
                } else {
                    tool_calls.insert(info.tool_call_id.clone(), info.clone());
                }
                Some(SessionEvent::ToolCall(info))
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let info = tool_update_info(&update);
                let mut tool_calls = self
                    .tool_calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if info.status.is_some_and(is_finished) {
                    tool_calls.remove(&info.tool_call_id);
                } else if let Some(call) = tool_calls.get_mut(&info.tool_call_id) {
                    apply_tool_update(call, &info, update.fields.locations.as_deref());
                }
                Some(SessionEvent::ToolCallUpdate(info))
            }
            SessionUpdate::UsageUpdate(update) => {
                let total_acu_cost = acu_cost(update.meta.as_ref());
                if let Some(cost) = total_acu_cost {
                    let mut latest = self
                        .latest_acu_cost
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    latest.0 += 1;
                    latest.1 = Some(cost);
                }
                Some(SessionEvent::Usage(UsageSnapshot {
                    used: update.used,
                    size: update.size,
                    cost: update.cost.map(|cost| CostSnapshot {
                        amount: cost.amount,
                        currency: cost.currency,
                    }),
                    total_acu_cost,
                }))
            }
            _ => None,
        };
        if let Some(event) = event {
            let _ = self.events.send(event);
        }
    }

    async fn permission(&self, request: RequestPermissionRequest) -> RequestPermissionOutcome {
        if self.is_closed() {
            return RequestPermissionOutcome::Cancelled;
        }
        let tool_call_id = request.tool_call.tool_call_id.to_string();
        let meta = request.tool_call.meta.as_ref();
        let command = meta_string(meta, META_EDITABLE_COMMAND);
        let rule = meta_string(meta, META_PERMISSION_RULE);
        let tool_call = self
            .tool_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&tool_call_id)
            .cloned();
        let options = request
            .options
            .iter()
            .map(|option| crate::OfferedOption {
                id: option.option_id.to_string(),
                name: option.name.clone(),
                kind: permission_kind(option.kind),
            })
            .collect();
        let public = PermissionRequest {
            tool_call_id,
            tool_call,
            command,
            rule,
            options,
        };
        let decision = {
            let mut closed = self.closed_watch.subscribe();
            let mut cancelled = self.cancel_watch.subscribe();
            if *closed.borrow() {
                PermissionDecision::Cancel
            } else {
                let handler = self.permissions.decide(public);
                tokio::select! {
                    decision = handler => decision,
                    _ = closed.changed() => PermissionDecision::Cancel,
                    _ = cancelled.changed() => PermissionDecision::Cancel,
                }
            }
        };
        choose_outcome(&self.profile, &request.options, decision)
    }
}

fn tool_kind(kind: agent_client_protocol::v1::schema::ToolKind) -> ToolKind {
    use agent_client_protocol::v1::schema::ToolKind as Wire;
    match kind {
        Wire::Read => ToolKind::Read,
        Wire::Edit => ToolKind::Edit,
        Wire::Delete => ToolKind::Delete,
        Wire::Move => ToolKind::Move,
        Wire::Search => ToolKind::Search,
        Wire::Execute => ToolKind::Execute,
        Wire::Think => ToolKind::Think,
        Wire::Fetch => ToolKind::Fetch,
        Wire::SwitchMode => ToolKind::SwitchMode,
        _ => ToolKind::Other,
    }
}

fn tool_status(status: agent_client_protocol::v1::schema::ToolCallStatus) -> ToolStatus {
    use agent_client_protocol::v1::schema::ToolCallStatus as Wire;
    match status {
        Wire::Pending => ToolStatus::Pending,
        Wire::InProgress => ToolStatus::InProgress,
        Wire::Completed => ToolStatus::Completed,
        Wire::Failed => ToolStatus::Failed,
        _ => ToolStatus::Pending,
    }
}

fn permission_kind(kind: WirePermissionOptionKind) -> PermissionOptionKind {
    match kind {
        WirePermissionOptionKind::AllowOnce => PermissionOptionKind::AllowOnce,
        WirePermissionOptionKind::AllowAlways => PermissionOptionKind::AllowAlways,
        WirePermissionOptionKind::RejectOnce => PermissionOptionKind::RejectOnce,
        WirePermissionOptionKind::RejectAlways => PermissionOptionKind::RejectAlways,
        _ => PermissionOptionKind::RejectOnce,
    }
}

fn tool_call_info(call: &WireToolCall) -> ToolCallInfo {
    ToolCallInfo {
        tool_call_id: call.tool_call_id.to_string(),
        title: call.title.clone(),
        kind: tool_kind(call.kind),
        status: tool_status(call.status),
        raw_input: call.raw_input.clone(),
        locations: call
            .locations
            .iter()
            .map(|location| location.path.clone())
            .collect(),
    }
}

fn is_finished(status: ToolStatus) -> bool {
    matches!(status, ToolStatus::Completed | ToolStatus::Failed)
}

fn apply_tool_update(
    call: &mut ToolCallInfo,
    update: &ToolCallUpdateInfo,
    locations: Option<&[agent_client_protocol::v1::schema::ToolCallLocation]>,
) {
    if let Some(title) = &update.title {
        call.title.clone_from(title);
    }
    if let Some(kind) = update.kind {
        call.kind = kind;
    }
    if let Some(status) = update.status {
        call.status = status;
    }
    if let Some(raw_input) = &update.raw_input {
        call.raw_input = Some(raw_input.clone());
    }
    if let Some(locations) = locations {
        call.locations = locations
            .iter()
            .map(|location| location.path.clone())
            .collect();
    }
}

fn tool_update_info(
    update: &agent_client_protocol::v1::schema::ToolCallUpdate,
) -> ToolCallUpdateInfo {
    ToolCallUpdateInfo {
        tool_call_id: update.tool_call_id.to_string(),
        title: update.fields.title.clone(),
        kind: update.fields.kind.map(tool_kind),
        status: update.fields.status.map(tool_status),
        raw_input: update.fields.raw_input.clone(),
    }
}

fn text(content: ContentBlock) -> Option<String> {
    match content {
        ContentBlock::Text(text) => Some(text.text),
        _ => None,
    }
}

fn meta_string(meta: Option<&serde_json::Map<String, Value>>, key: &str) -> Option<String> {
    meta?.get(key)?.as_str().map(str::to_owned)
}

fn acu_cost(meta: Option<&serde_json::Map<String, Value>>) -> Option<f64> {
    meta?.get(META_TOTAL_ACU_COST)?.as_f64()
}

fn choose_outcome(
    profile: &AgentProfile,
    options: &[PermissionOption],
    decision: PermissionDecision,
) -> RequestPermissionOutcome {
    let usable = |option: &&PermissionOption| {
        let id = option.option_id.to_string();
        !profile
            .permission_options
            .forbidden
            .iter()
            .any(|forbidden| forbidden == &id)
    };
    let selected = match decision {
        PermissionDecision::Cancel => None,
        PermissionDecision::AllowOnce => options
            .iter()
            .filter(usable)
            .find(|option| {
                option.option_id.to_string() == profile.permission_options.allow_once
                    && option.kind == WirePermissionOptionKind::AllowOnce
            })
            .map(|option| option.option_id.clone()),
        PermissionDecision::RejectOnce => {
            let exact = options
                .iter()
                .filter(usable)
                .find(|option| {
                    option.option_id.to_string() == profile.permission_options.reject_once
                        && option.kind == WirePermissionOptionKind::RejectOnce
                })
                .map(|option| option.option_id.clone());
            exact.or_else(|| {
                options
                    .iter()
                    .filter(usable)
                    .find(|option| option.kind == WirePermissionOptionKind::RejectOnce)
                    .map(|option| option.option_id.clone())
            })
        }
    };
    match selected {
        Some(option_id) => {
            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id))
        }
        None => RequestPermissionOutcome::Cancelled,
    }
}

type ConnectionTask = JoinHandle<Result<(), agent_client_protocol::Error>>;
type SharedConnectionTask = Arc<Mutex<Option<ConnectionTask>>>;

#[derive(Clone)]
pub struct AcpSession {
    cx: ConnectionTo<Agent>,
    session_id: String,
    profile: AgentProfile,
    shared: Arc<Shared>,
    close_supported: bool,
    close_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    connection_task: SharedConnectionTask,
    prompt_calls: Arc<AtomicUsize>,
    auth_methods: Vec<AuthMethodInfo>,
}

impl std::fmt::Debug for AcpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpSession")
            .field("session_id", &self.session_id)
            .field("close_supported", &self.close_supported)
            .finish_non_exhaustive()
    }
}

impl AgentSession for AcpSession {
    fn acp_session_id(&self) -> &str {
        &self.session_id
    }

    async fn prompt(&self, text: String) -> Result<TurnOutcome> {
        self.prompt_text(text).await
    }

    async fn steer(&self, text: String) -> Result<TurnOutcome> {
        self.prompt_text(text).await
    }

    async fn cancel(&self) -> Result<()> {
        self.check_open()?;
        self.cx
            .send_notification(CancelNotification::new(self.session_id.clone()))
            .map_err(acp_error)?;
        self.shared
            .cancel_watch
            .send_modify(|generation| *generation += 1);
        Ok(())
    }

    async fn close(self) -> Result<()> {
        let send_close = self.close_supported && !self.shared.is_closed();
        self.shared.mark_closed();
        if send_close {
            let request = self
                .cx
                .send_request(CloseSessionRequest::new(self.session_id.clone()));
            let _ = tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await;
        }
        let close = self
            .close_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(close) = close {
            let _ = close.send(());
        }
        let task = self
            .connection_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, task).await;
        }
        Ok(())
    }
}

impl AcpSession {
    fn check_open(&self) -> Result<()> {
        if self.shared.is_closed()
            || self.cx.is_incoming_closed()
            || self.cx.termination().is_some()
        {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }

    async fn prompt_text(&self, text: String) -> Result<TurnOutcome> {
        self.check_open()?;
        let call_index = self.prompt_calls.fetch_add(1, Ordering::SeqCst);
        let acu_generation = self
            .shared
            .latest_acu_cost
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let request = self.cx.send_request(PromptRequest::new(
            self.session_id.clone(),
            vec![ContentBlock::Text(TextContent::new(text))],
        ));
        let response = request.block_task().await.map_err(|error| {
            map_rpc_error(error, &self.profile, call_index == 0, &self.auth_methods)
        })?;
        let acu = response
            .usage
            .as_ref()
            .and_then(|usage| acu_cost(usage.meta.as_ref()))
            .or_else(|| acu_cost(response.meta.as_ref()))
            .or_else(|| {
                let latest = self
                    .shared
                    .latest_acu_cost
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                (latest.0 != acu_generation).then_some(latest.1).flatten()
            });
        Ok(TurnOutcome {
            stop_reason: stop_reason(response.stop_reason),
            usage: response.usage.as_ref().map(|usage| turn_usage(usage, acu)),
        })
    }
}

fn stop_reason(reason: agent_client_protocol::v1::schema::StopReason) -> StopReason {
    use agent_client_protocol::v1::schema::StopReason as Wire;
    match reason {
        Wire::EndTurn => StopReason::EndTurn,
        Wire::MaxTokens => StopReason::MaxTokens,
        Wire::MaxTurnRequests => StopReason::MaxTurnRequests,
        Wire::Refusal => StopReason::Refusal,
        Wire::Cancelled => StopReason::Cancelled,
        _ => StopReason::EndTurn,
    }
}

fn turn_usage(usage: &Usage, acu: Option<f64>) -> TurnUsage {
    TurnUsage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        total_tokens: usage.total_tokens,
        cached_read_tokens: usage.cached_read_tokens,
        thought_tokens: usage.thought_tokens,
        total_acu_cost: acu,
    }
}

async fn connect(
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    profile: AgentProfile,
    req: StartRequest,
    load: Option<String>,
) -> Result<Started<AcpSession>> {
    let (events, event_rx) = mpsc::unbounded_channel();
    let (closed_watch, _) = watch::channel(false);
    let (cancel_watch, _) = watch::channel(0);
    let shared = Arc::new(Shared {
        profile: profile.clone(),
        permissions: req.permissions,
        events,
        tool_calls: Mutex::new(HashMap::new()),
        closed: AtomicBool::new(false),
        closed_watch,
        cancel_watch,
        latest_acu_cost: Mutex::new((0, None)),
    });
    let notification_shared = Arc::clone(&shared);
    let permission_shared = Arc::clone(&shared);
    let builder = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                notification_shared.notification(notification).await;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, cx| {
                let shared = Arc::clone(&permission_shared);
                cx.spawn(async move {
                    let outcome = shared.permission(request).await;
                    responder.respond(RequestPermissionResponse::new(outcome))
                })?;
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        );
    let agent = AcpAgent::new(AcpAgentConfig::new(program).args(args).envs(env));
    let (ready_tx, ready_rx) = oneshot::channel();
    let (close_tx, close_rx) = oneshot::channel();
    let connection_task = tokio::spawn(async move {
        builder
            .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                let _ = ready_tx.send(cx);
                let _ = close_rx.await;
                Ok(())
            })
            .await
    });
    let cx = match ready_rx.await {
        Ok(cx) => cx,
        Err(_) => {
            let message = match connection_task.await {
                Ok(Ok(())) => "agent connection ended before startup".to_owned(),
                Ok(Err(error)) => match error.data {
                    Some(Value::String(data)) => format!("{}: {data}", error.message),
                    Some(data) => format!("{}: {data}", error.message),
                    None => error.message,
                },
                Err(error) => error.to_string(),
            };
            return Err(Error::Spawn(message));
        }
    };
    let monitor_shared = Arc::clone(&shared);
    let monitor_cx = cx.clone();
    tokio::spawn(async move {
        tokio::select! {
            () = monitor_cx.incoming_closed() => {}
            _ = monitor_cx.terminated() => {}
        }
        monitor_shared.mark_closed();
    });

    let capabilities = ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(false)
            .write_text_file(false))
        .terminal(false);
    let initialize = cx
        .send_request(
            InitializeRequest::new(ProtocolVersion::V1)
                .client_capabilities(capabilities)
                .client_info(Implementation::new("crewdeck", env!("CARGO_PKG_VERSION"))),
        )
        .block_task()
        .await
        .map_err(|error| startup_error("initialize", error, &profile, false, &[]))?;
    let auth_methods = initialize
        .auth_methods
        .iter()
        .map(auth_method)
        .collect::<Vec<_>>();
    let close_supported = initialize
        .agent_capabilities
        .session_capabilities
        .close
        .is_some();
    let agent_info = initialize
        .agent_info
        .clone()
        .unwrap_or_else(|| Implementation::new("unknown", "unknown"));
    let agent_info = AgentInfo {
        name: agent_info.name,
        title: agent_info.title,
        version: agent_info.version,
        auth_methods: auth_methods.clone(),
    };

    let session_id = match load {
        None => cx
            .send_request(NewSessionRequest::new(req.cwd.clone()))
            .block_task()
            .await
            .map_err(|error| startup_error("session/new", error, &profile, true, &auth_methods))?
            .session_id
            .to_string(),
        Some(acp_session_id) => {
            cx.send_request(LoadSessionRequest::new(
                acp_session_id.clone(),
                req.cwd.clone(),
            ))
            .block_task()
            .await
            .map_err(|error| {
                startup_error("session/load", error, &profile, false, &auth_methods)
            })?;
            acp_session_id
        }
    };

    if let Some(mode) = req.mode {
        cx.send_request(SetSessionModeRequest::new(session_id.clone(), mode))
            .block_task()
            .await
            .map_err(|error| {
                startup_error("session/set_mode", error, &profile, false, &auth_methods)
            })?;
    }

    let session = AcpSession {
        cx,
        session_id,
        profile,
        shared,
        close_supported,
        close_tx: Arc::new(Mutex::new(Some(close_tx))),
        connection_task: Arc::new(Mutex::new(Some(connection_task))),
        prompt_calls: Arc::new(AtomicUsize::new(0)),
        auth_methods,
    };
    Ok(Started {
        session,
        events: event_rx,
        agent: agent_info,
    })
}

fn auth_method(method: &AuthMethod) -> AuthMethodInfo {
    AuthMethodInfo {
        id: method.id().to_string(),
        name: method.name().to_owned(),
        description: method.description().map(str::to_owned),
    }
}

fn is_disconnect(error: &agent_client_protocol::Error) -> bool {
    agent_client_protocol::is_connection_terminated(error)
        || agent_client_protocol::is_incoming_transport_closed(error)
}

fn startup_error(
    step: &str,
    error: agent_client_protocol::Error,
    profile: &AgentProfile,
    sign_in_position: bool,
    auth_methods: &[AuthMethodInfo],
) -> Error {
    if is_disconnect(&error) {
        Error::Spawn(format!(
            "the agent stopped during {step}: {}",
            error.message
        ))
    } else {
        map_rpc_error(error, profile, sign_in_position, auth_methods)
    }
}

fn acp_error(error: agent_client_protocol::Error) -> Error {
    if is_disconnect(&error) {
        Error::Closed
    } else {
        Error::Rpc {
            code: i32::from(error.code),
            message: error.message,
        }
    }
}

fn map_rpc_error(
    error: agent_client_protocol::Error,
    profile: &AgentProfile,
    sign_in_position: bool,
    auth_methods: &[AuthMethodInfo],
) -> Error {
    if sign_in_position && i32::from(error.code) == profile.sign_in_error_code {
        return Error::SignInRequired {
            message: error.message,
            auth_methods: auth_methods.to_vec(),
        };
    }
    acp_error(error)
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::v1::schema::{PermissionOption, PermissionOptionKind};

    use super::choose_outcome;
    use crate::{AgentProfile, PermissionDecision};

    fn option(id: &str, kind: PermissionOptionKind) -> PermissionOption {
        PermissionOption::new(id.to_owned(), id, kind)
    }

    #[test]
    fn permission_mapping_never_selects_switch_bypass() {
        let profile = AgentProfile::devin();
        let options = [
            option("switch_bypass", PermissionOptionKind::AllowAlways),
            option("reject_once", PermissionOptionKind::RejectOnce),
        ];
        assert!(matches!(
            choose_outcome(&profile, &options, PermissionDecision::AllowOnce),
            agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled
        ));

        let options = [
            option("switch_bypass", PermissionOptionKind::AllowOnce),
            option("switch_bypass", PermissionOptionKind::RejectOnce),
        ];
        for decision in [
            PermissionDecision::AllowOnce,
            PermissionDecision::RejectOnce,
        ] {
            assert!(matches!(
                choose_outcome(&profile, &options, decision),
                agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled
            ));
        }

        let options = [
            option("allow_once", PermissionOptionKind::AllowOnce),
            option("switch_bypass", PermissionOptionKind::AllowAlways),
            option("reject_once", PermissionOptionKind::RejectOnce),
        ];
        let outcome = choose_outcome(&profile, &options, PermissionDecision::AllowOnce);
        match outcome {
            agent_client_protocol::v1::schema::RequestPermissionOutcome::Selected(selected) => {
                assert_eq!(selected.option_id.to_string(), "allow_once");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        let outcome = choose_outcome(&profile, &options, PermissionDecision::RejectOnce);
        match outcome {
            agent_client_protocol::v1::schema::RequestPermissionOutcome::Selected(selected) => {
                assert_eq!(selected.option_id.to_string(), "reject_once");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert!(matches!(
            choose_outcome(&profile, &options, PermissionDecision::Cancel),
            agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled
        ));
    }
}
