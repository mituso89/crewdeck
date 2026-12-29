use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[cfg(not(windows))]
use agent_client_protocol::AcpAgent as AgentProcess;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthMethod, AuthState, AuthStatusRequest, CancelNotification, ClientCapabilities,
    CloseSessionRequest, ContentBlock, DeleteSessionRequest, FileSystemCapabilities, HttpHeader,
    ImageContent, Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerHttp,
    Meta, NewSessionRequest, PermissionOption, PermissionOptionKind as WirePermissionOptionKind,
    PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigSelect, SessionConfigSelectOption, SessionConfigSelectOptions,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    SetSessionTitleRequest, TextContent, ToolCall as WireToolCall,
    ToolCallUpdate as WireToolCallUpdate, Usage,
};
use agent_client_protocol::{Agent, Client};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::Value;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crewdeck_types::{AgentKind, program_env, same_model};

use crate::agent_config::agent_config;
use crate::claude_folder::record_claude_folder;
use crate::devin_auth::reports_signed_out;
#[cfg(windows)]
use crate::job_agent::JobAgent as AgentProcess;
use crate::lockdown::{
    ClaudeInit, ClaudeSdkMessage, START_CHECK_COMMAND, SessionUse, ToolGuard, answering_model,
    claude_meta, mode_must_ask,
};
use crate::programs::resolve_launch;
use crate::{
    AgentInfo, AgentProfile, AuthMethodInfo, BuiltInTools, CheckReport, CheckRequest, CostSnapshot,
    Error, GitHubTokens, McpServerSpec, ModelOption, ModelSelection, PermissionDecision,
    PermissionOptionKind, PermissionRequest, Placement, Prompt, PromptPart, Result, SessionEvent,
    ShellReportSpec, SignInState, StartRequest, Started, StopReason, ToolCallInfo,
    ToolCallUpdateInfo, ToolKind, ToolStatus, TurnOutcome, TurnUsage, UsageSnapshot,
};

const DEVIN_CONFIG_FILE: &str = "devin-config.json";
const DEVIN_CONFIG: &str = r#"{"version":1,"permissions":{"ask":["read","grep","glob","exec","write","edit","Read(/**)","Read(**)","Write(/**)","Write(**)"]}}"#;
const DEVIN_READ_REVIEW_CONFIG: &str = r#"{"version":1,"permissions":{"ask":["read","grep","glob","exec","write","edit","fetch","web_search","Read(/**)","Read(**)","Write(/**)","Write(**)"]},"read_config_from":{"agents_standard":false,"cursor":false,"windsurf":false,"claude":false,"copilot":false,"codex":false,"kiro":false,"opencode":false,"zed":false,"cloud":false}}"#;
const DEVIN_NO_TOOLS_CONFIG: &str = r#"{"version":1,"permissions":{"deny":["read","grep","glob","write","edit","exec","fetch","web_search","Read(/**)","Read(**)","Write(/**)","Write(**)"]}}"#;
const META_EDITABLE_COMMAND: &str = "cognition.ai/editableCommand";
const META_PERMISSION_RULE: &str = "cognition.ai/permissionRule";
const META_TOTAL_ACU_COST: &str = "cognition.ai/totalAcuCost";
const CLOSE_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECTION_STOP_TIMEOUT: Duration = Duration::from_secs(4);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2 * 60);

fn session_meta(
    profile: &AgentProfile,
    guard: Option<&ToolGuard>,
    session_use: SessionUse,
    shell_report: Option<&ShellReportSpec>,
) -> Option<Meta> {
    if profile.agent != AgentKind::Claude {
        return None;
    }
    match claude_meta(guard, session_use, shell_report) {
        Value::Object(meta) => Some(meta),
        _ => None,
    }
}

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

    fn check(&self, req: CheckRequest) -> impl Future<Output = Result<CheckReport>> + Send;

    fn dropped_agents(&self) -> DroppedAgents {
        DroppedAgents::default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct DroppedAgents(Arc<Mutex<Vec<ConnectionTask>>>);

impl DroppedAgents {
    fn kill(&self, task: ConnectionTask) {
        task.abort();
        let mut tasks = mutex_lock(&self.0);
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    pub async fn ended(&self) {
        let tasks = std::mem::take(&mut *mutex_lock(&self.0));
        let ended = async {
            for task in tasks {
                let _ = task.await;
            }
        };
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, ended).await;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    Sent,
    NotSent,
}

pub trait AgentSession: Send + Sync {
    fn acp_session_id(&self) -> &str;

    fn accepts_pictures(&self) -> bool;

    fn prompt(
        &self,
        prompt: impl Into<Prompt> + Send,
    ) -> impl Future<Output = Result<TurnOutcome>> + Send;

    fn steer(
        &self,
        prompt: impl Into<Prompt> + Send,
    ) -> impl Future<Output = Result<TurnOutcome>> + Send;

    fn cancel(&self) -> impl Future<Output = Result<()>> + Send;

    fn wait_closed(&self) -> impl Future<Output = ()> + Send;

    fn is_closed(&self) -> bool;

    fn detach(self) -> impl Future<Output = Result<()>> + Send;

    fn close(self) -> impl Future<Output = Result<CloseOutcome>> + Send;
}

#[derive(Debug)]
pub struct AcpRuntime {
    profile: AgentProfile,
    env: BTreeMap<String, String>,
    startup_timeout: Duration,
    dropped: DroppedAgents,
}

impl AcpRuntime {
    #[must_use]
    pub fn new(profile: AgentProfile) -> Self {
        Self {
            profile,
            env: BTreeMap::new(),
            startup_timeout: STARTUP_TIMEOUT,
            dropped: DroppedAgents::default(),
        }
    }

    #[must_use]
    pub fn devin() -> Self {
        Self::new(AgentProfile::devin())
    }

    #[must_use]
    pub fn claude() -> Self {
        Self::new(AgentProfile::claude())
    }

    #[must_use]
    pub fn codex() -> Self {
        Self::new(AgentProfile::codex())
    }

    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    #[must_use]
    pub fn dropping_agents_into(mut self, dropped: DroppedAgents) -> Self {
        self.dropped = dropped;
        self
    }

    #[must_use]
    pub fn startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    async fn start(
        &self,
        req: StartRequest,
        acp_session_id: Option<String>,
    ) -> Result<Started<AcpSession>> {
        let launch =
            resolve_launch(&self.profile)
                .await
                .map_err(|program| Error::NotInstalled {
                    agent: self.profile.agent,
                    program,
                })?;
        let tools_off = req.built_in_tools == BuiltInTools::Disabled;
        if (tools_off || req.review_only) && !self.profile.can_disable_built_in_tools {
            return Err(Error::BuiltInToolsUnsupported {
                agent: self.profile.agent,
            });
        }
        if self.profile.agent == AgentKind::Codex
            && let Some(mode) = &req.mode
            && mode != crate::CODEX_CONFINED_MODE
        {
            return Err(Error::ModeNotAllowed {
                agent: self.profile.agent,
                mode: mode.clone(),
            });
        }
        let cloud = matches!(&req.placement, Placement::Cloud { .. });
        if cloud && self.profile.agent != AgentKind::Devin {
            return Err(Error::CloudUnsupported {
                agent: self.profile.agent,
            });
        }
        let mut req = req;
        if cloud {
            req.mcp_servers.clear();
        }
        let mut env = prepare_environment(&self.env, &self.profile);
        if req.github_tokens == GitHubTokens::Withheld {
            for name in CODE_HOST_TOKEN_ENV {
                env.insert(name.to_owned(), String::new());
            }
        }
        env.insert("PATH".to_owned(), launch.path_env.clone());
        if self.profile.agent == AgentKind::Codex {
            env.extend(
                crate::codex::prepare_codex_launch(&req.state_dir, &req.cwd, &req.sandbox).await?,
            );
        }
        if self.profile.agent == AgentKind::Claude && req.review_only && acp_session_id.is_none() {
            let _ = record_claude_folder(&env, &req.cwd, &req.state_dir).await;
        }
        let mut args = self.profile.launch.args.clone();
        let effective_model = req
            .model
            .clone()
            .or_else(|| self.profile.default_model.clone());
        if self.profile.agent == AgentKind::Devin {
            if cloud {
                args.extend(["acp".to_owned(), "--cloud".to_owned()]);
            } else {
                tokio::fs::create_dir_all(&req.state_dir).await?;
                let config = req.state_dir.join(DEVIN_CONFIG_FILE);
                let contents = if tools_off {
                    DEVIN_NO_TOOLS_CONFIG
                } else if req.review_only {
                    DEVIN_READ_REVIEW_CONFIG
                } else {
                    DEVIN_CONFIG
                };
                tokio::fs::write(&config, contents).await?;
                extend_devin_launch_args(&mut args, &config);
                if let Some(model) = effective_model {
                    args.extend(["--model".to_owned(), model]);
                }
            }
        }
        let connection = Arc::new(Connection {
            task: Mutex::new(None),
            dropped: self.dropped.clone(),
        });
        let started = connect(ConnectParams {
            program: launch.program,
            args,
            env,
            profile: self.profile.clone(),
            req,
            load: acp_session_id,
            startup_timeout: self.startup_timeout,
            connection: Arc::clone(&connection),
        })
        .await;
        if started.is_err() {
            drop(connection.take());
        }
        started
    }
}

impl Default for AcpRuntime {
    fn default() -> Self {
        Self::devin()
    }
}

impl AgentRuntime for AcpRuntime {
    type Session = AcpSession;

    fn profile(&self) -> &AgentProfile {
        &self.profile
    }

    async fn new_session(&self, req: StartRequest) -> Result<Started<Self::Session>> {
        Box::pin(self.start(req, None)).await
    }

    async fn load_session(
        &self,
        req: StartRequest,
        acp_session_id: String,
    ) -> Result<Started<Self::Session>> {
        Box::pin(self.start(req, Some(acp_session_id))).await
    }

    async fn check(&self, req: CheckRequest) -> Result<CheckReport> {
        let launch =
            resolve_launch(&self.profile)
                .await
                .map_err(|program| Error::NotInstalled {
                    agent: self.profile.agent,
                    program,
                })?;
        let mut env = prepare_environment(&self.env, &self.profile);
        env.insert("PATH".to_owned(), launch.path_env.clone());
        let mut args = self.profile.launch.args.clone();
        if self.profile.agent == AgentKind::Devin {
            tokio::fs::create_dir_all(&req.state_dir).await?;
            let config = req.state_dir.join(DEVIN_CONFIG_FILE);
            tokio::fs::write(&config, DEVIN_CONFIG).await?;
            extend_devin_launch_args(&mut args, &config);
        }
        check_connected(
            launch.program,
            args,
            env,
            self.profile.clone(),
            req,
            self.startup_timeout,
            self.dropped.clone(),
        )
        .await
    }

    fn dropped_agents(&self) -> DroppedAgents {
        self.dropped.clone()
    }
}

fn extend_devin_launch_args(args: &mut Vec<String>, config: &Path) {
    args.extend([
        "--config".to_owned(),
        config.to_string_lossy().into_owned(),
        "--permission-mode".to_owned(),
        "normal".to_owned(),
        "acp".to_owned(),
    ]);
}

pub const CODE_HOST_TOKEN_ENV: [&str; 9] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "OAUTH_TOKEN",
    "AZURE_DEVOPS_EXT_PAT",
    "SYSTEM_ACCESSTOKEN",
];

fn prepare_environment(
    base: &BTreeMap<String, String>,
    profile: &AgentProfile,
) -> BTreeMap<String, String> {
    let mut env = base.clone();
    env.insert(crewdeck_types::AGENT_SESSION_VAR.to_owned(), "1".to_owned());
    if profile.agent == AgentKind::Devin {
        env.insert("DEVIN_PERMISSION_MODE".to_owned(), "normal".to_owned());
    }
    if profile.agent == AgentKind::Claude {
        env.insert("ANTHROPIC_API_KEY".to_owned(), String::new());
        env.insert("ANTHROPIC_AUTH_TOKEN".to_owned(), String::new());
    }
    env
}

struct CheckConnection {
    cx: ConnectionTo<Agent>,
    close_tx: oneshot::Sender<()>,
    connection: Connection,
}

impl CheckConnection {
    async fn stop(self) {
        let Self {
            close_tx,
            connection,
            ..
        } = self;
        let _ = close_tx.send(());
        connection.ended().await;
    }

    async fn kill(self) {
        if let Some(task) = mutex_lock(&self.connection.task).as_ref() {
            task.abort();
        }
        self.stop().await;
    }
}

async fn connect_check(
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    dropped: DroppedAgents,
) -> Result<CheckConnection> {
    let builder = Client.v1().on_receive_notification(
        async |_notification: SessionNotification, _cx| Ok(()),
        agent_client_protocol::on_receive_notification!(),
    );
    let agent = AgentProcess::new(agent_config(program_env(), program, args, env));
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
    let mut connection = Connection {
        task: Mutex::new(Some(connection_task)),
        dropped,
    };
    match ready_rx.await {
        Ok(cx) => Ok(CheckConnection {
            cx,
            close_tx,
            connection,
        }),
        Err(_) => {
            let message = match connection.result().await {
                None | Some(Ok(Ok(()))) => "agent connection ended before startup".to_owned(),
                Some(Ok(Err(error))) => match error.data {
                    Some(Value::String(data)) => format!("{}: {data}", error.message),
                    Some(data) => format!("{}: {data}", error.message),
                    None => error.message,
                },
                Some(Err(error)) => error.to_string(),
            };
            Err(Error::Spawn(message))
        }
    }
}

fn client_capabilities() -> ClientCapabilities {
    ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(false)
            .write_text_file(false))
        .terminal(false)
}

fn initialize_request() -> InitializeRequest {
    InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(client_capabilities())
        .client_info(Implementation::new("crewdeck", env!("CARGO_PKG_VERSION")))
}

async fn startup_response<T>(
    deadline: tokio::time::Instant,
    request: impl Future<Output = std::result::Result<T, agent_client_protocol::Error>>,
    map_error: impl FnOnce(agent_client_protocol::Error) -> Error,
) -> Result<T> {
    match tokio::time::timeout_at(deadline, request).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(error)) => Err(map_error(error)),
        Err(_) => Err(Error::StartupTimeout),
    }
}

async fn abort_startup_connection(connection: &Connection) {
    if let Some(task) = connection.take() {
        task.abort();
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, task).await;
    }
}

async fn session_startup_response<T>(
    connection: &Connection,
    deadline: tokio::time::Instant,
    request: impl Future<Output = std::result::Result<T, agent_client_protocol::Error>>,
    map_error: impl FnOnce(agent_client_protocol::Error) -> Error,
) -> Result<T> {
    match startup_response(deadline, request, map_error).await {
        Ok(response) => Ok(response),
        Err(error) => {
            if matches!(&error, Error::StartupTimeout) {
                abort_startup_connection(connection).await;
            }
            Err(error)
        }
    }
}

async fn check_connected(
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    profile: AgentProfile,
    req: CheckRequest,
    startup_timeout: Duration,
    dropped: DroppedAgents,
) -> Result<CheckReport> {
    let connection = connect_check(program, args, env, dropped).await?;
    let startup_deadline = tokio::time::Instant::now() + startup_timeout;
    let initialize = match startup_response(
        startup_deadline,
        connection
            .cx
            .send_request(initialize_request())
            .block_task(),
        |error| startup_error("initialize", error, &profile, false, &[]),
    )
    .await
    {
        Ok(initialize) => initialize,
        Err(error) => {
            if matches!(&error, Error::StartupTimeout) {
                connection.kill().await;
            } else {
                connection.stop().await;
            }
            return Err(error);
        }
    };
    let auth_methods = initialize
        .auth_methods
        .iter()
        .map(auth_method)
        .collect::<Vec<_>>();
    let auth_status_applies = initialize.agent_capabilities.auth.status.is_some();
    let mut sign_in_confirmed = false;
    if auth_status_applies {
        match startup_response(
            startup_deadline,
            connection
                .cx
                .send_request(AuthStatusRequest::new())
                .block_task(),
            acp_error,
        )
        .await
        {
            Ok(status) => match status.state {
                AuthState::Authenticated | AuthState::NotRequired => sign_in_confirmed = true,
                AuthState::Unauthenticated => {
                    connection.stop().await;
                    return Err(Error::SignInRequired {
                        agent: profile.agent,
                        message: "the agent reports that sign-in is required".to_owned(),
                        auth_methods,
                    });
                }
                _ => {}
            },
            Err(Error::StartupTimeout) => {
                connection.kill().await;
                return Err(Error::StartupTimeout);
            }
            Err(_) => {}
        }
    }
    let response = match startup_response(
        startup_deadline,
        connection
            .cx
            .send_request(NewSessionRequest::new(req.cwd).meta(session_meta(
                &profile,
                None,
                SessionUse::ModelCheck,
                None,
            )))
            .block_task(),
        |error| startup_error("session/new", error, &profile, true, &auth_methods),
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            if matches!(&error, Error::StartupTimeout) {
                connection.kill().await;
            } else {
                connection.stop().await;
            }
            return Err(error);
        }
    };
    let session_id = response.session_id.to_string();
    let config_options = response.config_options.unwrap_or_default();
    let models = model_options(&config_options);
    let current_model = current_model(&config_options).filter(|model| !model.is_empty());
    if initialize
        .agent_capabilities
        .session_capabilities
        .delete
        .is_some()
    {
        let request = connection
            .cx
            .send_request(DeleteSessionRequest::new(session_id.clone()));
        let _ = tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await;
    }
    if initialize
        .agent_capabilities
        .session_capabilities
        .close
        .is_some()
    {
        let request = connection
            .cx
            .send_request(CloseSessionRequest::new(session_id));
        let _ = tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await;
    }
    connection.stop().await;
    let agent_info = initialize
        .agent_info
        .unwrap_or_else(|| Implementation::new("unknown", "unknown"));
    let accepts_pictures = initialize.agent_capabilities.prompt_capabilities.image;
    Ok(CheckReport {
        accepts_pictures,
        agent: AgentInfo {
            name: agent_info.name,
            title: agent_info.title,
            version: agent_info.version,
            auth_methods,
        },
        models,
        current_model,
        signed_in: if sign_in_confirmed {
            SignInState::Confirmed
        } else {
            SignInState::Unconfirmed
        },
    })
}

fn model_options(options: &[SessionConfigOption]) -> Vec<ModelOption> {
    let Some(select) = model_select(options) else {
        return Vec::new();
    };
    let collect = |values: &Vec<SessionConfigSelectOption>| {
        values
            .iter()
            .map(|value| ModelOption {
                id: value.value.0.to_string(),
                name: value.name.clone(),
                description: value.description.clone(),
                resolved_model: reported_resolved_model(value),
            })
            .collect()
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => collect(values),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| collect(&group.options))
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Default)]
struct ReportedModel {
    at_start: Option<String>,
    current: Option<String>,
}

impl ReportedModel {
    fn start(&mut self, model: &str) -> bool {
        if self.at_start.as_deref() == Some(model) {
            return false;
        }
        self.at_start = Some(model.to_owned());
        self.current = Some(model.to_owned());
        true
    }

    fn answer(&mut self, model: &str) -> bool {
        if self
            .current
            .as_deref()
            .is_some_and(|current| same_model(current, model))
        {
            return false;
        }
        self.current = Some(model.to_owned());
        true
    }
}

struct Shared {
    profile: AgentProfile,
    permissions: Arc<dyn crate::PermissionHandler>,
    events: mpsc::UnboundedSender<SessionEvent>,
    tool_calls: Mutex<HashMap<String, ToolCallInfo>>,
    closed: AtomicBool,
    detaching: AtomicBool,
    turn_cut_off: AtomicBool,
    close_claimed: AtomicBool,
    closed_watch: watch::Sender<bool>,
    cancel_watch: watch::Sender<u64>,
    latest_acu_cost: Mutex<(u64, Option<f64>)>,
    guard: Option<ToolGuard>,
    start_check: Mutex<Option<String>>,
    init: Mutex<Option<ClaudeInit>>,
    asked_model: Mutex<Option<String>>,
    reported: Mutex<ReportedModel>,
    violation: Mutex<Option<String>>,
    kill: Notify,
}

fn mutex_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.closed_watch.send_replace(true);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn end_permission(&self) -> PermissionDecision {
        if self.detaching.load(Ordering::SeqCst) {
            self.turn_cut_off.store(true, Ordering::SeqCst);
        }
        PermissionDecision::Cancel
    }

    fn turn_response<T>(&self, response: T) -> Result<T> {
        if self.turn_cut_off.load(Ordering::SeqCst) {
            Err(Error::Closed)
        } else {
            Ok(response)
        }
    }

    fn claim_close(&self) -> bool {
        self.close_claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn emit(&self, event: SessionEvent) {
        let _ = self.events.send(event);
    }

    fn in_start_check(&self, session_id: &str) -> bool {
        mutex_lock(&self.start_check).as_deref() == Some(session_id)
    }

    fn stop_unlimited(&self, reason: String) -> Error {
        let reason = mutex_lock(&self.violation).get_or_insert(reason).clone();
        self.mark_closed();
        self.kill.notify_one();
        Error::ToolsNotLimited {
            agent: self.profile.agent,
            reason,
        }
    }

    fn violation(&self) -> Option<Error> {
        mutex_lock(&self.violation)
            .clone()
            .map(|reason| Error::ToolsNotLimited {
                agent: self.profile.agent,
                reason,
            })
    }

    fn asked_model(&self) -> String {
        mutex_lock(&self.asked_model)
            .clone()
            .unwrap_or_else(|| "default".to_owned())
    }

    fn model_refusal(&self, error: &agent_client_protocol::Error) -> Option<Error> {
        let kind = error.data.as_ref()?.get("errorKind")?.as_str()?;
        let refused = match kind {
            "model_not_found" => true,
            "authentication_failed" => error.message.contains("API Error: 403"),
            _ => false,
        };
        refused.then(|| Error::ModelRefused {
            agent: self.profile.agent,
            model: self.asked_model(),
            reason: without_full_stop(&error.message),
        })
    }

    fn sdk_message(&self, notification: &ClaudeSdkMessage) {
        if let Some(model) = answering_model(&notification.message) {
            if !self.in_start_check(&notification.session_id)
                && mutex_lock(&self.reported).answer(model)
            {
                self.emit(SessionEvent::Model {
                    model: model.to_owned(),
                });
            }
            return;
        }
        let Some(init) = ClaudeInit::parse(&notification.message) else {
            return;
        };
        if let Some(guard) = &self.guard
            && let Err(reason) = guard.check(&init)
        {
            self.stop_unlimited(reason);
            return;
        }
        if !self.in_start_check(&notification.session_id)
            && let Some(model) = init.model.clone()
            && mutex_lock(&self.reported).start(&model)
        {
            self.emit(SessionEvent::Model { model });
        }
        *mutex_lock(&self.init) = Some(init);
    }

    fn check_tool_use(&self, name: Option<&str>, status: Option<ToolStatus>) {
        if let Some(guard) = &self.guard
            && let Some(name) = name
            && status == Some(ToolStatus::Completed)
            && !guard.allows(name)
        {
            self.stop_unlimited(format!("it ran the tool {name}"));
        }
    }

    async fn notification(&self, notification: SessionNotification) {
        if self.in_start_check(&notification.session_id.0) {
            return;
        }
        let event = match notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                let message_id = chunk.message_id.map(|id| id.0.to_string());
                text(chunk.content).map(|text| SessionEvent::AgentMessageChunk { text, message_id })
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                let message_id = chunk.message_id.map(|id| id.0.to_string());
                text(chunk.content).map(|text| SessionEvent::AgentThoughtChunk { text, message_id })
            }
            SessionUpdate::UserMessageChunk(chunk) => {
                let message_id = chunk.message_id.map(|id| id.0.to_string());
                text(chunk.content).map(|text| SessionEvent::UserMessageChunk { text, message_id })
            }
            SessionUpdate::ToolCall(call) => {
                let info = tool_call_info(&call);
                self.check_tool_use(info.name.as_deref(), Some(info.status));
                let mut tool_calls = mutex_lock(&self.tool_calls);
                if is_finished(info.status) {
                    tool_calls.remove(&info.tool_call_id);
                } else {
                    tool_calls.insert(info.tool_call_id.clone(), info.clone());
                }
                Some(SessionEvent::ToolCall(info))
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let info = tool_update_info(&update);
                let name = info.name.clone().or_else(|| {
                    mutex_lock(&self.tool_calls)
                        .get(&info.tool_call_id)
                        .and_then(|call| call.name.clone())
                });
                self.check_tool_use(name.as_deref(), info.status);
                let mut tool_calls = mutex_lock(&self.tool_calls);
                if info.status.is_some_and(is_finished) {
                    tool_calls.remove(&info.tool_call_id);
                } else if let Some(call) = tool_calls.get_mut(&info.tool_call_id) {
                    let locations = update.fields.locations.as_deref().map(|locations| {
                        locations
                            .iter()
                            .map(|location| location.path.clone())
                            .collect()
                    });
                    apply_tool_update(call, &info, locations);
                }
                Some(SessionEvent::ToolCallUpdate(info))
            }
            SessionUpdate::UsageUpdate(update) => {
                let total_acu_cost = acu_cost(update.meta.as_ref());
                if let Some(cost) = total_acu_cost {
                    let mut latest = mutex_lock(&self.latest_acu_cost);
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
            self.emit(event);
        }
    }

    async fn permission(&self, request: RequestPermissionRequest) -> RequestPermissionOutcome {
        if self.is_closed() {
            self.end_permission();
            return RequestPermissionOutcome::Cancelled;
        }
        let tool_call_id = request.tool_call.tool_call_id.to_string();
        let meta = request.tool_call.meta.as_ref();
        let command = meta_string(meta, META_EDITABLE_COMMAND);
        let cached = mutex_lock(&self.tool_calls).get(&tool_call_id).cloned();
        let tool_call = permission_tool_call(&request.tool_call, cached);
        if let Some(guard) = &self.guard
            && !tool_call
                .as_ref()
                .and_then(|call| call.name.as_deref())
                .is_some_and(|name| guard.allows(name))
        {
            return choose_outcome(
                &self.profile,
                &request.options,
                PermissionDecision::RejectOnce,
            );
        }
        let rule = meta_string(meta, META_PERMISSION_RULE)
            .or_else(|| tool_call.as_ref().and_then(|call| call.name.clone()))
            .or_else(|| {
                tool_call
                    .as_ref()
                    .and_then(|call| mcp_rule(call.raw_input.as_ref()))
            });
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
                self.end_permission()
            } else {
                let handler = self.permissions.decide(public);
                tokio::select! {
                    decision = handler => decision,
                    _ = closed.changed() => self.end_permission(),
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
        name: call.name.clone(),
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
    locations: Option<Vec<PathBuf>>,
) {
    if let Some(title) = &update.title {
        call.title.clone_from(title);
    }
    if let Some(name) = &update.name {
        call.name = Some(name.clone());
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
        call.locations = locations;
    }
}

fn permission_tool_call(
    update: &WireToolCallUpdate,
    cached: Option<ToolCallInfo>,
) -> Option<ToolCallInfo> {
    let has_details = update.fields.title.is_some()
        || update.fields.name.is_some()
        || update.fields.kind.is_some()
        || update.fields.status.is_some()
        || update.fields.raw_input.is_some()
        || update.fields.locations.is_some();
    let mut call = match cached {
        Some(call) => call,
        None if has_details => ToolCallInfo {
            tool_call_id: update.tool_call_id.to_string(),
            title: String::new(),
            name: None,
            kind: ToolKind::Other,
            status: ToolStatus::Pending,
            raw_input: None,
            locations: Vec::new(),
        },
        None => return None,
    };
    if let Some(title) = &update.fields.title {
        call.title.clone_from(title);
    }
    if let Some(name) = &update.fields.name {
        call.name = Some(name.clone());
    }
    if let Some(kind) = update.fields.kind {
        call.kind = tool_kind(kind);
    }
    if let Some(status) = update.fields.status {
        call.status = tool_status(status);
    }
    if let Some(raw_input) = &update.fields.raw_input {
        call.raw_input = Some(raw_input.clone());
    }
    if let Some(locations) = &update.fields.locations {
        call.locations = locations
            .iter()
            .map(|location| location.path.clone())
            .collect();
    }
    Some(call)
}

fn tool_update_info(
    update: &agent_client_protocol::v1::schema::ToolCallUpdate,
) -> ToolCallUpdateInfo {
    ToolCallUpdateInfo {
        tool_call_id: update.tool_call_id.to_string(),
        title: update.fields.title.clone(),
        name: update.fields.name.clone(),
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

fn mcp_rule(raw_input: Option<&Value>) -> Option<String> {
    let input = raw_input?;
    let server = input.get("server")?.as_str()?;
    let tool = input.get("tool")?.as_str()?;
    Some(format!("mcp__{server}__{tool}"))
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
                let id = option.option_id.to_string();
                profile
                    .permission_options
                    .allow_once
                    .iter()
                    .any(|allowed| allowed == &id)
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
type ConnectionResult =
    std::result::Result<Result<(), agent_client_protocol::Error>, tokio::task::JoinError>;

struct Connection {
    task: Mutex<Option<ConnectionTask>>,
    dropped: DroppedAgents,
}

impl Connection {
    fn take(&self) -> Option<ConnectionTask> {
        mutex_lock(&self.task).take()
    }

    async fn result(&mut self) -> Option<ConnectionResult> {
        let task = self.task.get_mut().unwrap_or_else(PoisonError::into_inner);
        let result = task.as_mut()?.await;
        *task = None;
        Some(result)
    }

    async fn ended(mut self) {
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, self.result()).await;
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(task) = self.take() {
            self.dropped.kill(task);
        }
    }
}

#[derive(Clone)]
pub struct AcpSession {
    cx: ConnectionTo<Agent>,
    session_id: String,
    profile: AgentProfile,
    shared: Arc<Shared>,
    close_supported: bool,
    accepts_pictures: bool,
    close_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    connection: Arc<Connection>,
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

    fn accepts_pictures(&self) -> bool {
        self.accepts_pictures
    }

    async fn prompt(&self, prompt: impl Into<Prompt> + Send) -> Result<TurnOutcome> {
        self.send_prompt(prompt.into()).await
    }

    async fn steer(&self, prompt: impl Into<Prompt> + Send) -> Result<TurnOutcome> {
        self.send_prompt(prompt.into()).await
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

    async fn wait_closed(&self) {
        let mut closed = self.shared.closed_watch.subscribe();
        while !*closed.borrow() {
            if closed.changed().await.is_err() {
                break;
            }
        }
    }

    fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }

    async fn detach(self) -> Result<()> {
        self.shared.detaching.store(true, Ordering::SeqCst);
        self.finish(false).await.map(|_| ())
    }

    async fn close(self) -> Result<CloseOutcome> {
        self.finish(true).await
    }
}

impl AcpSession {
    async fn set_config_option(
        &self,
        deadline: tokio::time::Instant,
        id: &'static str,
        value: &str,
    ) -> Result<Vec<SessionConfigOption>> {
        let request = SetSessionConfigOptionRequest::new(
            self.session_id.clone(),
            id,
            SessionConfigOptionValue::value_id(value.to_owned()),
        );
        startup_response(
            deadline,
            self.cx.send_request(request).block_task(),
            |error| self.setup_error("session/set_config_option", error),
        )
        .await
        .map(|response| response.config_options)
    }

    fn setup_error(&self, step: &str, error: agent_client_protocol::Error) -> Error {
        startup_error(step, error, &self.profile, false, &self.auth_methods)
    }

    async fn finish(self, allow_close_request: bool) -> Result<CloseOutcome> {
        let send_close = allow_close_request
            && self.close_supported
            && !self.shared.is_closed()
            && self.shared.claim_close();
        let outcome = if send_close {
            CloseOutcome::Sent
        } else {
            CloseOutcome::NotSent
        };
        self.shared.mark_closed();
        let mut close_result = Ok(());
        if send_close {
            let request = self
                .cx
                .send_request(CloseSessionRequest::new(self.session_id.clone()));
            close_result =
                match tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(error)) => Err(acp_error(error)),
                    Err(_) => Err(Error::CloseTimeout),
                };
        }
        if let Some(close) = mutex_lock(&self.close_tx).take() {
            let _ = close.send(());
        }
        if let Some(task) = self.connection.take() {
            let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, task).await;
        }
        close_result.map(|()| outcome)
    }

    fn check_open(&self) -> Result<()> {
        if let Some(error) = self.shared.violation() {
            return Err(error);
        }
        if self.shared.is_closed()
            || self.cx.is_incoming_closed()
            || self.cx.termination().is_some()
        {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }

    async fn send_prompt(&self, prompt: Prompt) -> Result<TurnOutcome> {
        self.check_open()?;
        if prompt.has_picture() && !self.accepts_pictures {
            return Err(Error::PicturesNotAccepted {
                agent: self.profile.agent,
            });
        }
        let call_index = self.prompt_calls.fetch_add(1, Ordering::SeqCst);
        let acu_generation = mutex_lock(&self.shared.latest_acu_cost).0;
        let request = self.cx.send_request(PromptRequest::new(
            self.session_id.clone(),
            prompt.0.into_iter().map(content_block).collect(),
        ));
        let response = request.block_task().await;
        if let Some(error) = self.shared.violation() {
            return Err(error);
        }
        let response = self.shared.turn_response(response)?;
        let response = response.map_err(|error| {
            if let Some(refusal) = self.shared.model_refusal(&error) {
                return refusal;
            }
            map_rpc_error(error, &self.profile, call_index == 0, &self.auth_methods)
        })?;
        if self.shared.guard.is_some() && mutex_lock(&self.shared.init).is_none() {
            return Err(self
                .shared
                .stop_unlimited("it answered without reporting which tools it has".to_owned()));
        }
        let acu = response
            .usage
            .as_ref()
            .and_then(|usage| acu_cost(usage.meta.as_ref()))
            .or_else(|| acu_cost(response.meta.as_ref()))
            .or_else(|| {
                let latest = mutex_lock(&self.shared.latest_acu_cost);
                (latest.0 != acu_generation).then_some(latest.1).flatten()
            });
        Ok(TurnOutcome {
            stop_reason: stop_reason(response.stop_reason),
            usage: response.usage.as_ref().map(|usage| turn_usage(usage, acu)),
        })
    }
}

fn content_block(part: PromptPart) -> ContentBlock {
    match part {
        PromptPart::Text(text) => ContentBlock::Text(TextContent::new(text)),
        PromptPart::Picture {
            media_type,
            content,
        } => ContentBlock::Image(ImageContent::new(
            BASE64.encode(content),
            media_type.as_str(),
        )),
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

fn wire_mcp_servers(specs: &[McpServerSpec]) -> Vec<McpServer> {
    specs
        .iter()
        .map(|spec| {
            McpServer::Http(
                McpServerHttp::new(spec.name.clone(), spec.url.clone()).headers(
                    spec.headers
                        .iter()
                        .map(|(name, value)| HttpHeader::new(name.clone(), value.clone()))
                        .collect(),
                ),
            )
        })
        .collect()
}

struct ConnectParams {
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    profile: AgentProfile,
    req: StartRequest,
    load: Option<String>,
    startup_timeout: Duration,
    connection: Arc<Connection>,
}

async fn connect(params: ConnectParams) -> Result<Started<AcpSession>> {
    let ConnectParams {
        program,
        args,
        env,
        profile,
        req,
        load,
        startup_timeout,
        connection,
    } = params;
    let guard = ToolGuard::for_request(profile.agent, &req);
    let (events, event_rx) = mpsc::unbounded_channel();
    let (closed_watch, _) = watch::channel(false);
    let (cancel_watch, _) = watch::channel(0);
    let shared = Arc::new(Shared {
        profile: profile.clone(),
        permissions: Arc::clone(&req.permissions),
        events,
        tool_calls: Mutex::new(HashMap::new()),
        closed: AtomicBool::new(false),
        detaching: AtomicBool::new(false),
        turn_cut_off: AtomicBool::new(false),
        close_claimed: AtomicBool::new(false),
        closed_watch,
        cancel_watch,
        latest_acu_cost: Mutex::new((0, None)),
        guard,
        start_check: Mutex::new(None),
        init: Mutex::new(None),
        asked_model: Mutex::new(None),
        reported: Mutex::new(ReportedModel::default()),
        violation: Mutex::new(None),
        kill: Notify::new(),
    });
    let sdk_shared = Arc::clone(&shared);
    let kill_shared = Arc::clone(&shared);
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
        .on_receive_notification(
            async move |notification: ClaudeSdkMessage, _cx| {
                sdk_shared.sdk_message(&notification);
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
    let agent = AgentProcess::new(agent_config(program_env(), program, args, env));
    let (ready_tx, ready_rx) = oneshot::channel();
    let (close_tx, close_rx) = oneshot::channel();
    *mutex_lock(&connection.task) = Some(tokio::spawn(async move {
        builder
            .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                let _ = ready_tx.send(cx);
                tokio::select! {
                    _ = close_rx => {}
                    () = kill_shared.kill.notified() => {}
                }
                Ok(())
            })
            .await
    }));
    let cx = match ready_rx.await {
        Ok(cx) => cx,
        Err(_) => {
            let ended = match connection.take() {
                Some(task) => task.await,
                None => Ok(Ok(())),
            };
            let message = match ended {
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

    let close_tx = Arc::new(Mutex::new(Some(close_tx)));
    let startup_deadline = tokio::time::Instant::now() + startup_timeout;
    let initialize = match session_startup_response(
        &connection,
        startup_deadline,
        cx.send_request(initialize_request()).block_task(),
        |error| startup_error("initialize", error, &profile, false, &[]),
    )
    .await
    {
        Ok(initialize) => initialize,
        Err(Error::Spawn(_))
            if profile.agent == AgentKind::Devin && exited_signed_out(&cx).await =>
        {
            return Err(Error::SignInRequired {
                agent: profile.agent,
                message: "run `devin auth login` in a terminal, then try again".to_owned(),
                auth_methods: Vec::new(),
            });
        }
        Err(error) => return Err(error),
    };
    let auth_methods = initialize
        .auth_methods
        .iter()
        .map(auth_method)
        .collect::<Vec<_>>();
    let accepts_pictures = initialize.agent_capabilities.prompt_capabilities.image;
    let close_supported = initialize
        .agent_capabilities
        .session_capabilities
        .close
        .is_some();
    let agent_info = initialize
        .agent_info
        .unwrap_or_else(|| Implementation::new("unknown", "unknown"));
    let agent_info = AgentInfo {
        name: agent_info.name,
        title: agent_info.title,
        version: agent_info.version,
        auth_methods: auth_methods.clone(),
    };

    let limited_model = match &shared.guard {
        Some(guard) => {
            check_limits(LimitCheck {
                cx: &cx,
                shared: &shared,
                guard,
                req: &req,
                deadline: startup_deadline,
                connection: &connection,
                auth_methods: &auth_methods,
                delete_supported: initialize
                    .agent_capabilities
                    .session_capabilities
                    .delete
                    .is_some(),
                close_supported,
            })
            .await?
        }
        None => None,
    };

    let loading = load.is_some();
    let session_use = if req.review_only {
        SessionUse::Review
    } else {
        SessionUse::Resumable
    };
    let (session_id, config_options) = match load {
        None => {
            let response = session_startup_response(
                &connection,
                startup_deadline,
                cx.send_request(
                    NewSessionRequest::new(req.cwd.clone())
                        .mcp_servers(wire_mcp_servers(&req.mcp_servers))
                        .meta(session_meta(
                            &profile,
                            shared.guard.as_ref(),
                            session_use,
                            req.shell_report.as_ref(),
                        )),
                )
                .block_task(),
                |error| startup_error("session/new", error, &profile, true, &auth_methods),
            )
            .await?;
            (
                response.session_id.to_string(),
                response.config_options.unwrap_or_default(),
            )
        }
        Some(acp_session_id) => {
            let response = session_startup_response(
                &connection,
                startup_deadline,
                cx.send_request(
                    LoadSessionRequest::new(acp_session_id.clone(), req.cwd.clone())
                        .mcp_servers(wire_mcp_servers(&req.mcp_servers))
                        .meta(session_meta(
                            &profile,
                            shared.guard.as_ref(),
                            session_use,
                            req.shell_report.as_ref(),
                        )),
                )
                .block_task(),
                |error| startup_error("session/load", error, &profile, false, &auth_methods),
            )
            .await?;
            (acp_session_id, response.config_options.unwrap_or_default())
        }
    };

    let session = AcpSession {
        cx,
        session_id,
        profile,
        shared,
        close_supported,
        accepts_pictures,
        close_tx,
        connection,
        prompt_calls: Arc::new(AtomicUsize::new(0)),
        auth_methods,
    };
    let cloud_repo = match &req.placement {
        Placement::Cloud { repo } if !loading => Some(repo.as_str()),
        Placement::Cloud { .. } | Placement::Local => None,
    };
    let configured = configure_session(
        &session,
        startup_deadline,
        req.mode,
        req.model,
        cloud_repo,
        config_options,
    )
    .await;
    let model = match configured {
        Ok(model) => model,
        Err(error) => {
            if cloud_repo.is_some() {
                let _ = session.close().await;
            } else if matches!(&error, Error::StartupTimeout) {
                abort_startup_connection(&session.connection).await;
            }
            return Err(error);
        }
    };
    Ok(Started {
        session,
        events: event_rx,
        agent: agent_info,
        model: limited_model.or(model),
    })
}

struct LimitCheck<'a> {
    cx: &'a ConnectionTo<Agent>,
    shared: &'a Shared,
    guard: &'a ToolGuard,
    req: &'a StartRequest,
    deadline: tokio::time::Instant,
    connection: &'a Connection,
    auth_methods: &'a [AuthMethodInfo],
    delete_supported: bool,
    close_supported: bool,
}

async fn check_limits(check: LimitCheck<'_>) -> Result<Option<String>> {
    let LimitCheck {
        cx,
        shared,
        guard,
        req,
        deadline,
        connection,
        auth_methods,
        delete_supported,
        close_supported,
    } = check;
    let profile = &shared.profile;
    let response = session_startup_response(
        connection,
        deadline,
        cx.send_request(
            NewSessionRequest::new(req.cwd.clone())
                .mcp_servers(wire_mcp_servers(&req.mcp_servers))
                .meta(session_meta(
                    profile,
                    Some(guard),
                    SessionUse::StartCheck,
                    None,
                )),
        )
        .block_task(),
        |error| startup_error("session/new", error, profile, true, auth_methods),
    )
    .await?;
    let session_id = response.session_id.to_string();
    *mutex_lock(&shared.start_check) = Some(session_id.clone());
    if let Some(mode) = profile.ask_mode.clone() {
        session_startup_response(
            connection,
            deadline,
            cx.send_request(SetSessionModeRequest::new(session_id.clone(), mode))
                .block_task(),
            |error| startup_error("session/set_mode", error, profile, false, auth_methods),
        )
        .await?;
    }
    if let Some(model) = req.model.clone() {
        session_startup_response(
            connection,
            deadline,
            cx.send_request(SetSessionConfigOptionRequest::new(
                session_id.clone(),
                MODEL_CONFIG_ID,
                SessionConfigOptionValue::value_id(model.clone()),
            ))
            .block_task(),
            |error| {
                startup_error(
                    "session/set_config_option",
                    error,
                    profile,
                    false,
                    auth_methods,
                )
            },
        )
        .await
        .map_err(|error| model_refused(error, profile, &model))?;
    }
    let answered = session_startup_response(
        connection,
        deadline,
        cx.send_request(PromptRequest::new(
            session_id.clone(),
            vec![ContentBlock::Text(TextContent::new(START_CHECK_COMMAND))],
        ))
        .block_task(),
        |error| startup_error("session/prompt", error, profile, true, auth_methods),
    )
    .await;
    if let Some(error) = shared.violation() {
        return Err(error);
    }
    answered?;
    let Some(init) = mutex_lock(&shared.init).take() else {
        return Err(shared.stop_unlimited("it did not report which tools it has".to_owned()));
    };
    if delete_supported {
        let request = cx.send_request(DeleteSessionRequest::new(session_id.clone()));
        let _ = tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await;
    }
    if close_supported {
        let request = cx.send_request(CloseSessionRequest::new(session_id));
        let _ = tokio::time::timeout(CLOSE_REQUEST_TIMEOUT, request.block_task()).await;
    }
    *mutex_lock(&shared.start_check) = None;
    Ok(init.model)
}

async fn configure_session(
    session: &AcpSession,
    deadline: tokio::time::Instant,
    mode: Option<String>,
    model: Option<String>,
    cloud_repo: Option<&str>,
    mut config_options: Vec<SessionConfigOption>,
) -> Result<Option<String>> {
    let profile = &session.profile;
    let mode = mode.filter(|_| session.shared.guard.is_none());
    if let Some(mode) = mode.or_else(|| profile.ask_mode.clone()) {
        let request = SetSessionModeRequest::new(session.session_id.clone(), mode);
        startup_response(
            deadline,
            session.cx.send_request(request).block_task(),
            |error| session.setup_error("session/set_mode", error),
        )
        .await?;
    }
    if profile.agent == AgentKind::Codex {
        let request =
            SetSessionTitleRequest::new(session.session_id.clone(), crate::codex::SESSION_TITLE);
        startup_response(
            deadline,
            session.cx.send_request(request).block_task(),
            |error| session.setup_error("session/set_title", error),
        )
        .await?;
    }
    let mut current = current_model(&config_options).filter(|model| !model.is_empty());
    if let ModelSelection::ConfigOption = profile.model_selection {
        let chosen = model.or_else(|| {
            profile
                .default_model
                .clone()
                .filter(|preferred| offers_model(&config_options, preferred))
        });
        if let Some(chosen) = chosen {
            config_options = session
                .set_config_option(deadline, MODEL_CONFIG_ID, &chosen)
                .await
                .map_err(|error| model_refused(error, profile, &chosen))?;
            *mutex_lock(&session.shared.asked_model) = Some(chosen.clone());
            current = current_model(&config_options).or(Some(chosen));
            if profile.ask_mode.is_some()
                && let Some(mode) = config_select_value(&config_options, MODE_CONFIG_ID)
            {
                mode_must_ask(&mode).map_err(|reason| session.shared.stop_unlimited(reason))?;
            }
        }
    }
    if let Some(repo) = cloud_repo {
        config_options = session
            .set_config_option(deadline, REPOS_CONFIG_ID, repo)
            .await
            .map_err(|error| match error {
                Error::Rpc { message, .. } => Error::CloudRepoRefused {
                    repo: repo.to_owned(),
                    message,
                },
                other => other,
            })?;
        if config_select_value(&config_options, REPOS_CONFIG_ID).as_deref() != Some(repo) {
            return Err(Error::CloudRepoNotConnected {
                repo: repo.to_owned(),
            });
        }
        current = current_model(&config_options).filter(|model| !model.is_empty());
    }
    Ok(current.map(|model| resolved_model(&config_options, &model).unwrap_or(model)))
}

fn model_refused(error: Error, profile: &AgentProfile, model: &str) -> Error {
    match error {
        Error::Rpc {
            message, details, ..
        } => Error::ModelRefused {
            agent: profile.agent,
            model: model.to_owned(),
            reason: without_full_stop(
                &details
                    .filter(|details| !message.contains(details.as_str()))
                    .map_or_else(
                        || message.clone(),
                        |details| format!("{message}: {details}"),
                    ),
            ),
        },
        other => other,
    }
}

fn without_full_stop(text: &str) -> String {
    text.trim_end().trim_end_matches('.').to_owned()
}

const MODEL_CONFIG_ID: &str = "model";
const MODE_CONFIG_ID: &str = "mode";
const REPOS_CONFIG_ID: &str = "repos";

fn config_select_value(options: &[SessionConfigOption], id: &str) -> Option<String> {
    options
        .iter()
        .filter(|option| &*option.id.0 == id)
        .find_map(|option| match &option.kind {
            SessionConfigKind::Select(select) => Some(select.current_value.0.to_string()),
            _ => None,
        })
}

fn model_select(options: &[SessionConfigOption]) -> Option<&SessionConfigSelect> {
    options
        .iter()
        .filter(|option| &*option.id.0 == MODEL_CONFIG_ID)
        .find_map(|option| match &option.kind {
            SessionConfigKind::Select(select) => Some(select),
            _ => None,
        })
}

fn current_model(options: &[SessionConfigOption]) -> Option<String> {
    model_select(options).map(|select| select.current_value.0.to_string())
}

fn resolved_model(options: &[SessionConfigOption], current: &str) -> Option<String> {
    let select = model_select(options)?;
    let find = |values: &[SessionConfigSelectOption]| {
        values
            .iter()
            .find(|value| &*value.value.0 == current)
            .and_then(reported_resolved_model)
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => find(values),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().find_map(|group| find(&group.options))
        }
        _ => None,
    }
}

fn reported_resolved_model(value: &SessionConfigSelectOption) -> Option<String> {
    value.meta.as_ref().and_then(|meta| {
        ["resolvedModel", "behavesAs"]
            .iter()
            .filter_map(|key| meta.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .find(|model| !model.is_empty())
            .map(str::to_owned)
    })
}

fn offers_model(options: &[SessionConfigOption], model: &str) -> bool {
    model_select(options).is_some_and(|select| match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => {
            values.iter().any(|value| &*value.value.0 == model)
        }
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .any(|value| &*value.value.0 == model),
        _ => false,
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

async fn exited_signed_out(cx: &ConnectionTo<Agent>) -> bool {
    let Ok(termination) = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, cx.terminated()).await
    else {
        return false;
    };
    termination
        .error()
        .and_then(|error| error.data.as_ref())
        .and_then(Value::as_str)
        .is_some_and(reports_signed_out)
}

fn acp_error(error: agent_client_protocol::Error) -> Error {
    if is_disconnect(&error) {
        Error::Closed
    } else {
        Error::Rpc {
            code: i32::from(error.code),
            message: error.message,
            details: error.data.as_ref().and_then(error_details),
        }
    }
}

fn error_details(data: &Value) -> Option<String> {
    data.as_str()
        .or_else(|| data.get("details").and_then(Value::as_str))
        .map(str::to_owned)
}

fn map_rpc_error(
    error: agent_client_protocol::Error,
    profile: &AgentProfile,
    sign_in_position: bool,
    auth_methods: &[AuthMethodInfo],
) -> Error {
    if sign_in_position && i32::from(error.code) == profile.sign_in_error_code {
        return Error::SignInRequired {
            agent: profile.agent,
            message: error.message,
            auth_methods: auth_methods.to_vec(),
        };
    }
    acp_error(error)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use agent_client_protocol::v1::schema::{
        PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate,
        ToolCallUpdateFields,
    };
    use tokio::sync::{Notify, mpsc, watch};

    use super::{ReportedModel, Shared, choose_outcome};
    use crate::{AgentProfile, Error, PermissionDecision, PermissionRequest};

    fn permission_request() -> RequestPermissionRequest {
        RequestPermissionRequest::new(
            "session",
            ToolCallUpdate::new("call", ToolCallUpdateFields::new()),
            Vec::new(),
        )
    }

    fn waiting_agent(asked: &Arc<Notify>) -> Arc<Shared> {
        let asked = Arc::clone(asked);
        let (events, _) = mpsc::unbounded_channel();
        Arc::new(Shared {
            profile: AgentProfile::devin(),
            permissions: Arc::new(move |_request: PermissionRequest| {
                asked.notify_one();
                std::future::pending::<PermissionDecision>()
            }),
            events,
            tool_calls: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            detaching: AtomicBool::new(false),
            turn_cut_off: AtomicBool::new(false),
            close_claimed: AtomicBool::new(false),
            closed_watch: watch::Sender::new(false),
            cancel_watch: watch::Sender::new(0),
            latest_acu_cost: Mutex::new((0, None)),
            guard: None,
            start_check: Mutex::new(None),
            init: Mutex::new(None),
            asked_model: Mutex::new(None),
            reported: Mutex::new(ReportedModel::default()),
            violation: Mutex::new(None),
            kill: Notify::new(),
        })
    }

    #[tokio::test]
    async fn a_turn_whose_permission_ended_with_the_detach_is_not_finished() {
        for (detaching, asked_first) in [(true, true), (true, false), (false, true), (false, false)]
        {
            let asked = Arc::new(Notify::new());
            let shared = waiting_agent(&asked);
            let agent = Arc::clone(&shared);
            let ask = async move { agent.permission(permission_request()).await };
            shared.detaching.store(detaching, Ordering::SeqCst);
            let outcome = if asked_first {
                let asking = tokio::spawn(ask);
                asked.notified().await;
                shared.mark_closed();
                asking.await.unwrap()
            } else {
                shared.mark_closed();
                ask.await
            };
            assert!(matches!(
                outcome,
                agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled
            ));
            assert_eq!(
                matches!(shared.turn_response("end turn"), Err(Error::Closed)),
                detaching,
                "detaching {detaching}, asked first {asked_first}"
            );
        }
    }

    #[tokio::test]
    async fn a_turn_that_ends_by_itself_around_the_detach_is_finished() {
        let shared = waiting_agent(&Arc::new(Notify::new()));
        shared.detaching.store(true, Ordering::SeqCst);
        shared.mark_closed();
        assert!(matches!(shared.turn_response("end turn"), Ok("end turn")));
    }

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
