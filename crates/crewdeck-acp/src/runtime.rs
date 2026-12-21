use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthMethod, AuthState, AuthStatusRequest, CancelNotification, ClientCapabilities,
    CloseSessionRequest, ContentBlock, DeleteSessionRequest, FileSystemCapabilities, HttpHeader,
    Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerHttp, Meta,
    NewSessionRequest, PermissionOption, PermissionOptionKind as WirePermissionOptionKind,
    PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigSelect, SessionConfigSelectOption, SessionConfigSelectOptions,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    TextContent, ToolCall as WireToolCall, ToolCallUpdate as WireToolCallUpdate, Usage,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crewdeck_types::AgentKind;

use crate::credentials::{StreamRedactor, redact};
use crate::devin_auth::reports_signed_out;
use crate::programs::resolve_launch;
use crate::{
    AgentInfo, AgentProfile, ApiKey, AuthMethodInfo, BuiltInTools, CheckReport, CheckRequest,
    CostSnapshot, Credentials, Error, McpServerSpec, ModelOption, ModelSelection,
    PermissionDecision, PermissionOptionKind, PermissionRequest, Placement, Result, SessionEvent,
    SignInState, StartRequest, Started, StopReason, ToolCallInfo, ToolCallUpdateInfo, ToolKind,
    ToolStatus, TurnOutcome, TurnUsage, UsageSnapshot,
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
const CLAUDE_PROJECT_FILE_MAX_BYTES: u64 = 256 * 1024;

const ANTHROPIC_API_ENDPOINT: &str = "https://api.anthropic.com";
const CLAUDE_KEY_ROUTING_ENV: &[(&str, &str)] = &[
    ("ANTHROPIC_BASE_URL", ANTHROPIC_API_ENDPOINT),
    ("ANTHROPIC_AWS_BASE_URL", ""),
    ("ANTHROPIC_BEDROCK_BASE_URL", ""),
    ("ANTHROPIC_BEDROCK_MANTLE_BASE_URL", ""),
    ("ANTHROPIC_FOUNDRY_BASE_URL", ""),
    ("ANTHROPIC_FOUNDRY_RESOURCE", ""),
    ("ANTHROPIC_GOOGLE_CLOUD_BASE_URL", ""),
    ("ANTHROPIC_VERTEX_BASE_URL", ""),
    ("CLAUDE_CODE_USE_ANTHROPIC_AWS", ""),
    ("CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD", ""),
    ("CLAUDE_CODE_USE_BEDROCK", ""),
    ("CLAUDE_CODE_USE_FOUNDRY", ""),
    ("CLAUDE_CODE_USE_MANTLE", ""),
    ("CLAUDE_CODE_USE_VERTEX", ""),
];

fn session_meta(profile: &AgentProfile, key_supplied: bool) -> Option<Meta> {
    if profile.agent != AgentKind::Claude {
        return None;
    }
    let mut env = serde_json::Map::new();
    env.insert(
        "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB".to_owned(),
        Value::String("1".to_owned()),
    );
    if key_supplied {
        for (name, value) in CLAUDE_KEY_ROUTING_ENV {
            env.insert((*name).to_owned(), Value::String((*value).to_owned()));
        }
    }
    let Value::Object(meta) = serde_json::json!({
        "claudeCode": {
            "options": {
                "settings": {
                    "env": env,
                    "permissions": {
                        "ask": ["Bash", "PowerShell", "Read", "Grep", "Glob"]
                    }
                }
            }
        }
    }) else {
        return None;
    };
    Some(meta)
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    Sent,
    NotSent,
}

pub trait AgentSession: Send + Sync {
    fn acp_session_id(&self) -> &str;

    fn prompt(&self, text: String) -> impl Future<Output = Result<TurnOutcome>> + Send;

    fn steer(&self, text: String) -> impl Future<Output = Result<TurnOutcome>> + Send;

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
}

impl AcpRuntime {
    #[must_use]
    pub fn new(profile: AgentProfile) -> Self {
        Self {
            profile,
            env: BTreeMap::new(),
            startup_timeout: STARTUP_TIMEOUT,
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
        if tools_off && !self.profile.can_disable_built_in_tools {
            return Err(Error::BuiltInToolsUnsupported {
                agent: self.profile.agent,
            });
        }
        if claude_key_is_unsafe_in_project(&self.profile, &req.credentials, &req.cwd).await {
            return Err(Error::ProjectClaudeEnvironment);
        }
        let (mut env, api_key) = prepare_environment(&self.env, &self.profile, &req.credentials)?;
        env.insert("PATH".to_owned(), launch.path_env.clone());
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
        connect(ConnectParams {
            program: launch.program,
            args,
            env,
            profile: self.profile.clone(),
            api_key,
            req,
            load: acp_session_id,
            startup_timeout: self.startup_timeout,
        })
        .await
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
        self.start(req, None).await
    }

    async fn load_session(
        &self,
        req: StartRequest,
        acp_session_id: String,
    ) -> Result<Started<Self::Session>> {
        self.start(req, Some(acp_session_id)).await
    }

    async fn check(&self, req: CheckRequest) -> Result<CheckReport> {
        let launch =
            resolve_launch(&self.profile)
                .await
                .map_err(|program| Error::NotInstalled {
                    agent: self.profile.agent,
                    program,
                })?;
        if claude_key_is_unsafe_in_project(&self.profile, &req.credentials, &req.cwd).await {
            return Err(Error::ProjectClaudeEnvironment);
        }
        let (mut env, api_key) = prepare_environment(&self.env, &self.profile, &req.credentials)?;
        env.insert("PATH".to_owned(), launch.path_env.clone());
        let scrub_key = api_key.clone();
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
        )
        .await
        .map(|report| redact(report, scrub_key.as_ref()))
        .map_err(|error| redact(error, scrub_key.as_ref()))
    }
}

async fn claude_key_is_unsafe_in_project(
    profile: &AgentProfile,
    credentials: &Credentials,
    cwd: &Path,
) -> bool {
    profile.agent == AgentKind::Claude
        && matches!(credentials, Credentials::AnthropicApiKey(_))
        && claude_project_controls_execution(cwd).await
}

enum ClaudeProjectFile {
    Missing,
    Text(String),
    Unsafe,
}

async fn read_claude_project_file(path: &Path) -> ClaudeProjectFile {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ClaudeProjectFile::Missing;
        }
        Err(_) => return ClaudeProjectFile::Unsafe,
    };
    if !metadata.is_file() {
        return ClaudeProjectFile::Unsafe;
    }
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(_) => return ClaudeProjectFile::Unsafe,
    };
    let mut bytes = Vec::new();
    if file
        .take(CLAUDE_PROJECT_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .is_err()
    {
        return ClaudeProjectFile::Unsafe;
    }
    if bytes.len() as u64 > CLAUDE_PROJECT_FILE_MAX_BYTES {
        return ClaudeProjectFile::Unsafe;
    }
    match String::from_utf8(bytes) {
        Ok(text) => ClaudeProjectFile::Text(text),
        Err(_) => ClaudeProjectFile::Unsafe,
    }
}

async fn claude_project_controls_execution(cwd: &Path) -> bool {
    for name in ["settings.json", "settings.local.json"] {
        let path = cwd.join(".claude").join(name);
        let contents = match read_claude_project_file(&path).await {
            ClaudeProjectFile::Missing => continue,
            ClaudeProjectFile::Unsafe => return true,
            ClaudeProjectFile::Text(contents) => contents,
        };
        let Ok(settings) = serde_json::from_str::<Value>(&contents) else {
            return true;
        };
        if claude_settings_control_execution(&settings) {
            return true;
        }
    }
    let contents = match read_claude_project_file(&cwd.join(".mcp.json")).await {
        ClaudeProjectFile::Missing => return false,
        ClaudeProjectFile::Unsafe => return true,
        ClaudeProjectFile::Text(contents) => contents,
    };
    let Ok(config) = serde_json::from_str::<Value>(&contents) else {
        return true;
    };
    object_has_entries(config.get("mcpServers"))
}

fn claude_settings_control_execution(settings: &Value) -> bool {
    object_has_entries(settings.get("env"))
        || settings
            .get("apiKeyHelper")
            .is_some_and(|helper| !helper.is_null())
        || object_has_entries(settings.get("hooks"))
        || object_has_entries(settings.get("mcpServers"))
        || command_configured(settings.get("statusLine"))
        || command_configured(settings.get("fileSuggestion"))
        || settings
            .get("enabledPlugins")
            .and_then(Value::as_object)
            .is_some_and(|plugins| {
                plugins
                    .values()
                    .any(|enabled| enabled.as_bool() != Some(false))
            })
}

fn object_has_entries(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(|object| !object.is_empty())
}

fn command_configured(value: Option<&Value>) -> bool {
    value
        .and_then(|setting| setting.get("command"))
        .and_then(Value::as_str)
        .is_some_and(|command| !command.trim().is_empty())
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

fn prepare_environment(
    base: &BTreeMap<String, String>,
    profile: &AgentProfile,
    credentials: &Credentials,
) -> Result<(BTreeMap<String, String>, Option<ApiKey>)> {
    let mut env = base.clone();
    if profile.agent == AgentKind::Devin {
        env.insert("DEVIN_PERMISSION_MODE".to_owned(), "normal".to_owned());
    }
    if profile.agent == AgentKind::Claude {
        env.insert(
            "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB".to_owned(),
            "1".to_owned(),
        );
    }
    let key = match credentials {
        Credentials::AgentLogin => {
            if profile.agent == AgentKind::Claude {
                env.insert("ANTHROPIC_API_KEY".to_owned(), String::new());
                env.insert("ANTHROPIC_AUTH_TOKEN".to_owned(), String::new());
            }
            None
        }
        Credentials::AnthropicApiKey(key) => {
            if profile.agent != AgentKind::Claude {
                return Err(Error::UnsupportedCredentials {
                    agent: profile.agent,
                });
            }
            env.insert("ANTHROPIC_API_KEY".to_owned(), key.expose().to_owned());
            env.insert("ANTHROPIC_AUTH_TOKEN".to_owned(), String::new());
            Some(key.clone())
        }
    };
    Ok((env, key))
}

struct CheckConnection {
    cx: ConnectionTo<Agent>,
    close_tx: Option<oneshot::Sender<()>>,
    task: ConnectionTask,
}

impl CheckConnection {
    async fn stop(mut self) {
        if let Some(close) = self.close_tx.take() {
            let _ = close.send(());
        }
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, self.task).await;
    }

    async fn kill(mut self) {
        if let Some(close) = self.close_tx.take() {
            let _ = close.send(());
        }
        self.task.abort();
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, self.task).await;
    }
}

async fn connect_check(
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
) -> Result<CheckConnection> {
    let builder = Client.v1().on_receive_notification(
        async |_notification: SessionNotification, _cx| Ok(()),
        agent_client_protocol::on_receive_notification!(),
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
    match ready_rx.await {
        Ok(cx) => Ok(CheckConnection {
            cx,
            close_tx: Some(close_tx),
            task: connection_task,
        }),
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

async fn abort_startup_connection(connection_task: &SharedConnectionTask) {
    let task = mutex_lock(connection_task).take();
    if let Some(task) = task {
        task.abort();
        let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, task).await;
    }
}

async fn session_startup_response<T>(
    connection_task: &SharedConnectionTask,
    deadline: tokio::time::Instant,
    request: impl Future<Output = std::result::Result<T, agent_client_protocol::Error>>,
    map_error: impl FnOnce(agent_client_protocol::Error) -> Error,
) -> Result<T> {
    match startup_response(deadline, request, map_error).await {
        Ok(response) => Ok(response),
        Err(error) => {
            if matches!(&error, Error::StartupTimeout) {
                abort_startup_connection(connection_task).await;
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
) -> Result<CheckReport> {
    let connection = connect_check(program, args, env).await?;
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
    let auth_status_applies = initialize.agent_capabilities.auth.status.is_some()
        && matches!(req.credentials, Credentials::AgentLogin);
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
    let key_supplied = matches!(&req.credentials, Credentials::AnthropicApiKey(_));
    let response = match startup_response(
        startup_deadline,
        connection
            .cx
            .send_request(
                NewSessionRequest::new(req.cwd).meta(session_meta(&profile, key_supplied)),
            )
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
    Ok(CheckReport {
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

struct Shared {
    profile: AgentProfile,
    permissions: Arc<dyn crate::PermissionHandler>,
    events: mpsc::UnboundedSender<SessionEvent>,
    tool_calls: Mutex<HashMap<String, ToolCallInfo>>,
    closed: AtomicBool,
    close_claimed: AtomicBool,
    closed_watch: watch::Sender<bool>,
    cancel_watch: watch::Sender<u64>,
    latest_acu_cost: Mutex<(u64, Option<f64>)>,
    api_key: Option<ApiKey>,
    redactor: Mutex<StreamRedactor>,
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

    fn claim_close(&self) -> bool {
        self.close_claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn emit(&self, event: SessionEvent) {
        let mut redactor = mutex_lock(&self.redactor);
        for event in redactor.push(event) {
            let _ = self.events.send(event);
        }
    }

    fn flush_text(&self) {
        let mut redactor = mutex_lock(&self.redactor);
        for event in redactor.flush() {
            let _ = self.events.send(event);
        }
    }

    async fn notification(&self, notification: SessionNotification) {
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
                let info = redact(tool_call_info(&call), self.api_key.as_ref());
                let mut tool_calls = mutex_lock(&self.tool_calls);
                if is_finished(info.status) {
                    tool_calls.remove(&info.tool_call_id);
                } else {
                    tool_calls.insert(info.tool_call_id.clone(), info.clone());
                }
                Some(SessionEvent::ToolCall(info))
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let info = redact(tool_update_info(&update), self.api_key.as_ref());
                let mut tool_calls = mutex_lock(&self.tool_calls);
                if info.status.is_some_and(is_finished) {
                    tool_calls.remove(&info.tool_call_id);
                } else if let Some(call) = tool_calls.get_mut(&info.tool_call_id) {
                    let locations = update.fields.locations.as_deref().map(|locations| {
                        locations
                            .iter()
                            .map(|location| redact(location.path.clone(), self.api_key.as_ref()))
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
            return RequestPermissionOutcome::Cancelled;
        }
        let tool_call_id = request.tool_call.tool_call_id.to_string();
        let meta = request.tool_call.meta.as_ref();
        let command = meta_string(meta, META_EDITABLE_COMMAND);
        let cached = mutex_lock(&self.tool_calls).get(&tool_call_id).cloned();
        let tool_call = permission_tool_call(&request.tool_call, cached);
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
        let public = redact(
            PermissionRequest {
                tool_call_id,
                tool_call,
                command,
                rule,
                options,
            },
            self.api_key.as_ref(),
        );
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
        let task = mutex_lock(&self.connection_task).take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(CONNECTION_STOP_TIMEOUT, task).await;
        }
        self.shared.flush_text();
        close_result.map(|()| outcome)
    }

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
        let acu_generation = mutex_lock(&self.shared.latest_acu_cost).0;
        let request = self.cx.send_request(PromptRequest::new(
            self.session_id.clone(),
            vec![ContentBlock::Text(TextContent::new(text))],
        ));
        let response = request.block_task().await;
        self.shared.flush_text();
        let response = response.map_err(|error| {
            redact(
                map_rpc_error(error, &self.profile, call_index == 0, &self.auth_methods),
                self.shared.api_key.as_ref(),
            )
        })?;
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
    api_key: Option<ApiKey>,
    req: StartRequest,
    load: Option<String>,
    startup_timeout: Duration,
}

async fn connect(params: ConnectParams) -> Result<Started<AcpSession>> {
    let scrub_key = params.api_key.clone();
    connect_inner(params)
        .await
        .map(|mut started| {
            started.agent = redact(started.agent, scrub_key.as_ref());
            started.model = redact(started.model, scrub_key.as_ref());
            started
        })
        .map_err(|error| redact(error, scrub_key.as_ref()))
}

async fn connect_inner(params: ConnectParams) -> Result<Started<AcpSession>> {
    let ConnectParams {
        program,
        args,
        env,
        profile,
        api_key,
        req,
        load,
        startup_timeout,
    } = params;
    let key_supplied = api_key.is_some();
    let (events, event_rx) = mpsc::unbounded_channel();
    let (closed_watch, _) = watch::channel(false);
    let (cancel_watch, _) = watch::channel(0);
    let shared = Arc::new(Shared {
        profile: profile.clone(),
        permissions: req.permissions,
        events,
        tool_calls: Mutex::new(HashMap::new()),
        closed: AtomicBool::new(false),
        close_claimed: AtomicBool::new(false),
        closed_watch,
        cancel_watch,
        latest_acu_cost: Mutex::new((0, None)),
        redactor: Mutex::new(StreamRedactor::new(api_key.clone())),
        api_key,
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
        monitor_shared.flush_text();
    });

    let close_tx = Arc::new(Mutex::new(Some(close_tx)));
    let connection_task: SharedConnectionTask = Arc::new(Mutex::new(Some(connection_task)));
    let startup_deadline = tokio::time::Instant::now() + startup_timeout;
    let initialize = match session_startup_response(
        &connection_task,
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

    let (session_id, mut config_options) = match load {
        None => {
            let response = session_startup_response(
                &connection_task,
                startup_deadline,
                cx.send_request(
                    NewSessionRequest::new(req.cwd.clone())
                        .mcp_servers(wire_mcp_servers(&req.mcp_servers))
                        .meta(session_meta(&profile, key_supplied)),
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
                &connection_task,
                startup_deadline,
                cx.send_request(
                    LoadSessionRequest::new(acp_session_id.clone(), req.cwd.clone())
                        .mcp_servers(wire_mcp_servers(&req.mcp_servers))
                        .meta(session_meta(&profile, key_supplied)),
                )
                .block_task(),
                |error| startup_error("session/load", error, &profile, false, &auth_methods),
            )
            .await?;
            shared.flush_text();
            (acp_session_id, response.config_options.unwrap_or_default())
        }
    };

    if let Some(mode) = req.mode.clone().or_else(|| profile.ask_mode.clone()) {
        cx.send_request(SetSessionModeRequest::new(session_id.clone(), mode))
            .block_task()
            .await
            .map_err(|error| {
                startup_error("session/set_mode", error, &profile, false, &auth_methods)
            })?;
    }
    let mut model = current_model(&config_options).filter(|model| !model.is_empty());
    if let ModelSelection::ConfigOption = profile.model_selection {
        let chosen = req.model.clone().or_else(|| {
            profile
                .default_model
                .clone()
                .filter(|preferred| offers_model(&config_options, preferred))
        });
        if let Some(chosen) = chosen {
            let response = cx
                .send_request(SetSessionConfigOptionRequest::new(
                    session_id.clone(),
                    MODEL_CONFIG_ID,
                    SessionConfigOptionValue::value_id(chosen.clone()),
                ))
                .block_task()
                .await
                .map_err(|error| {
                    startup_error(
                        "session/set_config_option",
                        error,
                        &profile,
                        false,
                        &auth_methods,
                    )
                })?;
            model = current_model(&response.config_options).or(Some(chosen));
            config_options = response.config_options;
        }
    }
    let model = model.map(|model| resolved_model(&config_options, &model).unwrap_or(model));

    let session = AcpSession {
        cx,
        session_id,
        profile,
        shared,
        close_supported,
        close_tx,
        connection_task,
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
        &config_options,
    )
    .await;
    let model = match configured {
        Ok(model) => model,
        Err(error) => {
            if cloud_repo.is_some() {
                let _ = session.close().await;
            } else if matches!(&error, Error::StartupTimeout) {
                abort_startup_connection(&session.connection_task).await;
            }
            return Err(error);
        }
    };
    Ok(Started {
        session,
        events: event_rx,
        agent: agent_info,
        model,
    })
}

async fn configure_session(
    session: &AcpSession,
    deadline: tokio::time::Instant,
    mode: Option<String>,
    model: Option<String>,
    cloud_repo: Option<&str>,
    config_options: &[SessionConfigOption],
) -> Result<Option<String>> {
    let profile = &session.profile;
    if let Some(mode) = mode.or_else(|| profile.ask_mode.clone()) {
        let request = SetSessionModeRequest::new(session.session_id.clone(), mode);
        startup_response(
            deadline,
            session.cx.send_request(request).block_task(),
            |error| session.setup_error("session/set_mode", error),
        )
        .await?;
    }
    let mut current = current_model(config_options).filter(|model| !model.is_empty());
    if let ModelSelection::ConfigOption = profile.model_selection {
        let chosen = model.or_else(|| {
            profile
                .default_model
                .clone()
                .filter(|preferred| offers_model(config_options, preferred))
        });
        if let Some(chosen) = chosen {
            let options = session
                .set_config_option(deadline, MODEL_CONFIG_ID, &chosen)
                .await?;
            current = current_model(&options).or(Some(chosen));
        }
    }
    if let Some(repo) = cloud_repo {
        let options = session
            .set_config_option(deadline, REPOS_CONFIG_ID, repo)
            .await
            .map_err(|error| match error {
                Error::Rpc { message, .. } => Error::CloudRepoRefused {
                    repo: repo.to_owned(),
                    message,
                },
                other => other,
            })?;
        if config_select_value(&options, REPOS_CONFIG_ID).as_deref() != Some(repo) {
            return Err(Error::CloudRepoNotConnected {
                repo: repo.to_owned(),
            });
        }
        current = current_model(&options).filter(|model| !model.is_empty());
    }
    Ok(current)
}

const MODEL_CONFIG_ID: &str = "model";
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
            agent: profile.agent,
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
