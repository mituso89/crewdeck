mod awake;
mod checks;
mod code_hosts;
mod computers;
mod device;
mod hooks;
mod merge_change;
mod moving;
mod second_targets;
mod secrets;
mod service_keys;
mod sharing;
mod wsl;

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use awake::{AwakeKeeper, AwakeSystem, Power, SystemAwake, watch_work};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
pub use checks::{
    add_project_check, clean_check_folder, delete_project_check, remove_project, set_check_minutes,
};
pub use code_hosts::CodeHosts;
pub use computers::{
    Computers, LINK_LINE_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello, LinkRefusal, LinkRequest,
    LinkResult, SshSetup, answer_link, lets_computers_in,
};
use crewdeck_acp::{
    AcpRuntime, AgentProfile, AgentRuntime, DevinAuthStatus, DroppedAgents, Launch,
    devin_auth_status, resolve_launch,
};
pub use crewdeck_assistant::AssistantEvent;
use crewdeck_assistant::{Assistant, AssistantConfig};
use crewdeck_crew::{CrewConfig, CrewRecovery, CrewSupervisor};
pub use crewdeck_crew::{CrewRuntime, CrewRuntimes};
pub use crewdeck_forge::Forge;
pub use crewdeck_hooks::HookDriver;
use crewdeck_inbox::Inbox;
pub use crewdeck_inbox::TimerDriver;
use crewdeck_mcp::McpServer;
use crewdeck_store::{AttachmentFile, Error as StoreError, Reader, Store};
use crewdeck_types::{
    AgentKind, AgentModel, AnswerCard, AttachmentContent, AttachmentId, Card, CardShape,
    CommandError, Conversation, CreateSchedule, InboxMessage, Keys, NewAttachment, ProjectId,
    SavedStart, Schedule, ScheduleId, SessionRole, SessionState, SetSchedulePaused, Snapshot,
    SteerTask, SubmitText, TaskEventKind, TaskId, TaskRecord, TaskStartedAgain, TaskState,
    attachment_name,
};
pub use hooks::{HookServiceError, Hooks};
pub use merge_change::{merge_file_diff, merge_files, merge_review};
pub use moving::TaskMover;
pub use second_targets::{remove_second_target, set_second_target};
pub use secrets::{
    KEYS_IN_MEMORY_NOTICE, LEGACY_ANTHROPIC_KEY, MemorySecretStore, SecretError, SecretStore,
    WindowsSecretStore, system_secret_store,
};
pub use service_keys::{
    SERVICE_KEY_MAX_CHARS, SERVICE_KEY_NAME_MAX_CHARS, ServiceKeyError, ServiceKeys,
};
pub use sharing::{card_sharing, open_forge, remove_card_link, share_card};
use tokio::sync::{broadcast, watch};
pub use wsl::{
    LocateWindowsProgram, WindowsAnswer, WindowsError, WindowsProgram, ask_windows,
    find_powershell, inside_wsl,
};

pub const APP_IDENTIFIER: &str = "io.github.mituso89.crewdeck";
pub const DB_FILE: &str = "crewdeck.db";

const ASSISTANT_RESTART_DELAY: Duration = Duration::from_secs(1);
const PULL_REQUEST_POLL: Duration = Duration::from_secs(60);
const ASSISTANT_CHANGE_WAIT: Duration = Duration::from_secs(60);
const LOCK_FILE: &str = "core.lock";
const LOCK_RETRY: Duration = Duration::from_millis(25);
pub const LOCK_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("crewdeck is already running on this data folder ({0})")]
    Busy(String),
    #[error("crewdeck cannot read this computer's id from {path}: {reason}")]
    DeviceId { path: String, reason: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct DataDirLock {
    dir: PathBuf,
    _file: File,
}

impl DataDirLock {
    pub fn acquire(dir: &Path) -> Result<Self, Error> {
        let path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                dir: dir.to_path_buf(),
                _file: file,
            }),
            Err(TryLockError::WouldBlock) => Err(Error::Busy(dir.to_string_lossy().into_owned())),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub fn acquire_within(dir: &Path, wait: Duration) -> Result<Self, Error> {
        let deadline = Instant::now() + wait;
        loop {
            match Self::acquire(dir) {
                Err(Error::Busy(_)) if Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                result => return result,
            }
        }
    }
}

#[must_use]
pub fn default_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(APP_IDENTIFIER))
}

pub const ASSISTANT_COMMAND_VAR: &str = "CREWDECK_ASSISTANT_COMMAND";
pub const CREW_COMMAND_VAR: &str = "CREWDECK_CREW_COMMAND";

#[must_use]
pub fn crew_model(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Devin => Some("swe-2"),
        AgentKind::Claude => Some("opus"),
        AgentKind::Codex => None,
    }
}

#[must_use]
pub fn assistant_model(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("sonnet"),
        AgentKind::Devin | AgentKind::Codex => None,
    }
}

#[must_use]
pub fn crew_models() -> Vec<AgentModel> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| AgentModel {
            agent,
            model: crew_model(agent).map(str::to_owned),
        })
        .collect()
}

pub fn crew_runtimes(profiles: Vec<AgentProfile>) -> CrewRuntimes<AcpRuntime> {
    CrewRuntimes::new(profiles.into_iter().map(|profile| {
        let builder_model = crew_model(profile.agent).map(str::to_owned);
        CrewRuntime {
            runtime: AcpRuntime::new(profile),
            builder_model,
        }
    }))
}

pub fn crew_profiles_from_env() -> Result<Vec<AgentProfile>, String> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| profile_from_env(AgentProfile::for_agent(agent), CREW_COMMAND_VAR))
        .collect()
}

pub fn profile_from_env(mut profile: AgentProfile, variable: &str) -> Result<AgentProfile, String> {
    if let Ok(command) = std::env::var(variable) {
        let parts: Vec<String> = serde_json::from_str(&command)
            .map_err(|error| format!("{variable} must be a JSON array of strings: {error}"))?;
        let mut parts = parts.into_iter();
        let program = parts
            .next()
            .ok_or_else(|| format!("{variable} must name a program"))?;
        profile.launch.program = PathBuf::from(program);
        profile.launch.args = parts.collect();
    }
    Ok(profile)
}

#[derive(Debug, Clone)]
pub struct AgentProfiles {
    pub devin_assistant: AgentProfile,
    pub claude_assistant: AgentProfile,
    pub claude_program: PathBuf,
    pub crew: Vec<AgentProfile>,
}

impl AgentProfiles {
    pub fn from_env() -> Result<Self, String> {
        Ok(Self {
            devin_assistant: profile_from_env(AgentProfile::devin(), ASSISTANT_COMMAND_VAR)?,
            claude_assistant: profile_from_env(AgentProfile::claude(), ASSISTANT_COMMAND_VAR)?,
            claude_program: PathBuf::from("claude"),
            crew: crew_profiles_from_env()?,
        })
    }

    #[must_use]
    pub fn assistant_runtime(&self, agent: AgentKind) -> AcpRuntime {
        AcpRuntime::new(match agent {
            AgentKind::Claude => self.claude_assistant.clone(),
            AgentKind::Devin | AgentKind::Codex => self.devin_assistant.clone(),
        })
    }

    #[must_use]
    pub fn crew_runtimes(&self) -> CrewRuntimes<AcpRuntime> {
        crew_runtimes(self.crew.clone())
    }

    async fn usable_assistant_agent(&self) -> Option<AgentKind> {
        if let Ok(devin) = resolve_launch(&self.devin_assistant).await
            && devin_auth_status(&devin.program, &devin.path_env).await
                != DevinAuthStatus::SignedOut
        {
            return Some(AgentKind::Devin);
        }
        let mut claude = self.claude_assistant.clone();
        resolve_launch(&claude).await.ok()?;
        claude.launch = Launch::new(self.claude_program.clone());
        resolve_launch(&claude).await.ok()?;
        Some(AgentKind::Claude)
    }
}

pub async fn chosen_assistant_agent(store: &Arc<Store>) -> Result<Option<AgentKind>, CommandError> {
    Ok(read(store, Reader::settings).await?.assistant_agent)
}

pub async fn settle_assistant_agent(
    store: &Arc<Store>,
    profiles: &AgentProfiles,
) -> Result<AgentKind, CommandError> {
    if let Some(agent) = chosen_assistant_agent(store).await? {
        return Ok(agent);
    }
    let Some(agent) = profiles.usable_assistant_agent().await else {
        return Ok(AgentKind::Devin);
    };
    store
        .writer()
        .settle_assistant_agent(agent)
        .await
        .map_err(|error| command_error(&error))
}

pub struct AssistantSeat {
    agent: AgentKind,
    assistant: Option<Assistant>,
    crew: Option<CrewSupervisor<AcpRuntime>>,
    mcp: Option<Arc<McpServer>>,
    dir: Option<PathBuf>,
    keys: Keys,
    down_reason: Option<String>,
    recovered: Vec<CrewRecovery>,
}

impl AssistantSeat {
    #[must_use]
    pub fn is_down(&self) -> bool {
        self.assistant.as_ref().is_none_or(Assistant::is_down)
    }

    #[must_use]
    pub fn agent(&self) -> AgentKind {
        self.agent
    }

    #[must_use]
    pub fn crew(&self) -> Option<CrewSupervisor<AcpRuntime>> {
        self.crew.clone()
    }

    #[must_use]
    pub fn down_reason(&self) -> Option<&str> {
        self.down_reason.as_deref()
    }

    #[must_use]
    pub fn subscribe(&self) -> Option<broadcast::Receiver<AssistantEvent>> {
        self.assistant.as_ref().map(Assistant::subscribe)
    }

    #[must_use]
    pub fn recovered(&self) -> &[CrewRecovery] {
        &self.recovered
    }

    #[must_use]
    pub fn first_session_resumed(&self) -> Option<bool> {
        self.assistant
            .as_ref()
            .and_then(Assistant::initial_session_resumed)
    }

    pub async fn retry_if_down(
        mut self,
        store: Arc<Store>,
        assistant_runtime: AcpRuntime,
        crew_runtimes: CrewRuntimes<AcpRuntime>,
    ) -> AssistantSeat {
        if self.is_down() {
            self.restart(
                store,
                assistant_runtime,
                crew_runtimes,
                std::future::pending(),
            )
            .await;
        }
        self
    }

    pub async fn retry_if_down_unless_quit(
        mut self,
        store: Arc<Store>,
        assistant_runtime: AcpRuntime,
        crew_runtimes: CrewRuntimes<AcpRuntime>,
        quit: impl Future<Output = ()>,
    ) -> Option<AssistantSeat> {
        if self.is_down()
            && !self
                .restart(store, assistant_runtime, crew_runtimes, quit)
                .await
        {
            self.shutdown().await;
            return None;
        }
        Some(self)
    }

    pub async fn follow_setting(
        &mut self,
        store: &Arc<Store>,
        profiles: &AgentProfiles,
        quit: watch::Receiver<bool>,
    ) -> Result<bool, CommandError> {
        let mut changed = false;
        while !*quit.borrow()
            && let Some(wanted) = chosen_assistant_agent(store).await?
            && wanted != self.agent
        {
            let mut quit = quit.clone();
            self.restart(
                Arc::clone(store),
                profiles.assistant_runtime(wanted),
                profiles.crew_runtimes(),
                async move {
                    let _ = quit.wait_for(|quit| *quit).await.is_ok();
                },
            )
            .await;
            changed = self.agent == wanted;
        }
        Ok(changed)
    }

    async fn restart(
        &mut self,
        store: Arc<Store>,
        assistant_runtime: AcpRuntime,
        crew_runtimes: CrewRuntimes<AcpRuntime>,
        quit: impl Future<Output = ()>,
    ) -> bool {
        tokio::pin!(quit);
        let mut quitting = false;
        if let Some(assistant) = self.assistant.take() {
            let crew = self.crew.clone();
            let hurry = async {
                tokio::select! {
                    biased;
                    () = &mut quit => {
                        quitting = true;
                        if let Some(crew) = &crew {
                            crew.stop_deliveries();
                        }
                    }
                    () = tokio::time::sleep(ASSISTANT_CHANGE_WAIT) => {}
                }
            };
            if let Err(error) = assistant.finish(hurry).await {
                let _ = writeln!(
                    std::io::stderr(),
                    "crewdeck: the assistant stopped with an error: {error}"
                );
            }
        }
        if quitting {
            return false;
        }
        let Some(dir) = self.dir.clone() else {
            return true;
        };
        let agent = assistant_runtime.profile().agent;
        let (Some(crew), Some(mcp)) = (self.crew.clone(), self.mcp.clone()) else {
            let started = start_assistant_unless_quit(
                store,
                &dir,
                assistant_runtime,
                crew_runtimes,
                self.keys.clone(),
                quit,
            )
            .await;
            let Some(seat) = started else {
                return false;
            };
            *self = seat;
            return true;
        };
        let agents = assistant_runtime.dropped_agents();
        let launched = tokio::select! {
            biased;
            () = &mut quit => None,
            launched = launch_assistant(store, mcp, assistant_runtime, crew.clone(), &dir, self.keys.clone()) => Some(launched),
        };
        let Some((assistant, down_reason)) = launched else {
            crew.stop_deliveries();
            agents.ended().await;
            return false;
        };
        self.agent = agent;
        self.assistant = Some(assistant);
        self.down_reason = down_reason;
        self.recovered = Vec::new();
        true
    }

    pub async fn shutdown(self) {
        if let Some(crew) = &self.crew {
            crew.stop_deliveries();
        }
        if let Some(assistant) = self.assistant {
            stop_assistant(assistant).await;
        }
        if let Some(crew) = self.crew {
            crew.shutdown().await;
        }
        if let Some(mcp) = self.mcp.and_then(|mcp| Arc::try_unwrap(mcp).ok())
            && let Err(error) = mcp.shutdown().await
        {
            let _ = writeln!(
                std::io::stderr(),
                "crewdeck: the tool server did not stop cleanly: {error}"
            );
        }
    }
}

pub async fn start_assistant<M>(
    store: Arc<Store>,
    dir: &Path,
    assistant_runtime: M,
    crew_runtimes: CrewRuntimes<AcpRuntime>,
) -> AssistantSeat
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
{
    start_seat(
        store,
        dir,
        assistant_runtime,
        crew_runtimes,
        Keys::default(),
        &mut None,
    )
    .await
}

pub async fn start_assistant_unless_quit<M>(
    store: Arc<Store>,
    dir: &Path,
    assistant_runtime: M,
    crew_runtimes: CrewRuntimes<AcpRuntime>,
    keys: Keys,
    quit: impl Future<Output = ()>,
) -> Option<AssistantSeat>
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
{
    let agents = assistant_runtime.dropped_agents();
    let mut running_crew = None;
    tokio::select! {
        biased;
        () = quit => {}
        seat = start_seat(store, dir, assistant_runtime, crew_runtimes, keys, &mut running_crew) => {
            return Some(seat);
        }
    }
    stop_cancelled_launch(running_crew, &agents).await;
    None
}

async fn stop_cancelled_launch(
    crew: Option<CrewSupervisor<AcpRuntime>>,
    assistant_agents: &DroppedAgents,
) {
    if let Some(crew) = &crew {
        crew.stop_deliveries();
    }
    assistant_agents.ended().await;
    if let Some(crew) = crew {
        crew.shutdown().await;
    }
}

async fn start_seat<M>(
    store: Arc<Store>,
    dir: &Path,
    assistant_runtime: M,
    crew_runtimes: CrewRuntimes<AcpRuntime>,
    keys: Keys,
    running_crew: &mut Option<CrewSupervisor<AcpRuntime>>,
) -> AssistantSeat
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
{
    let agent = assistant_runtime.profile().agent;
    if let Err(error) = crewdeck_git::remove_unused_settings(&worktrees_dir(dir)) {
        eprintln!("crewdeck: old copies of Git settings could not be removed: {error}");
    }
    let mcp = match McpServer::start(Arc::clone(&store)).await {
        Ok(mcp) => Arc::new(mcp),
        Err(error) => {
            let reason = cannot_start(&error);
            return AssistantSeat {
                agent,
                assistant: Some(Assistant::unavailable(store, reason.clone())),
                crew: None,
                mcp: None,
                dir: Some(dir.to_path_buf()),
                keys,
                down_reason: Some(reason),
                recovered: Vec::new(),
            };
        }
    };
    let crew = CrewSupervisor::new(
        Arc::clone(&store),
        Arc::clone(&mcp),
        crew_runtimes,
        CrewConfig {
            worktrees_dir: worktrees_dir(dir),
            state_dir: dir.join("crew-state"),
            data_dir: dir.to_path_buf(),
        },
    );
    if let Err(error) = crew.reconcile_reviewers_at_startup().await {
        let reason = cannot_start(&error);
        drop(crew);
        if let Ok(mcp) = Arc::try_unwrap(mcp) {
            let _ = mcp.shutdown().await;
        }
        return AssistantSeat {
            agent,
            assistant: Some(Assistant::unavailable(store, reason.clone())),
            crew: None,
            mcp: None,
            dir: Some(dir.to_path_buf()),
            keys,
            down_reason: Some(reason),
            recovered: Vec::new(),
        };
    }
    *running_crew = Some(crew.clone());
    let recovered = match crew.recover_after_restart().await {
        Ok(recovered) => recovered,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "crewdeck: crew recovery after restart failed: {error}"
            );
            Vec::new()
        }
    };
    let (assistant, down_reason) = launch_assistant(
        store,
        Arc::clone(&mcp),
        assistant_runtime,
        crew.clone(),
        dir,
        keys.clone(),
    )
    .await;
    AssistantSeat {
        agent,
        assistant: Some(assistant),
        crew: Some(crew),
        mcp: Some(mcp),
        dir: Some(dir.to_path_buf()),
        keys,
        down_reason,
        recovered,
    }
}

async fn launch_assistant<M>(
    store: Arc<Store>,
    mcp: Arc<McpServer>,
    assistant_runtime: M,
    crew: CrewSupervisor<AcpRuntime>,
    dir: &Path,
    keys: Keys,
) -> (Assistant, Option<String>)
where
    M: AgentRuntime + 'static,
    M::Session: Clone + 'static,
{
    let config = AssistantConfig {
        cwd: dir.join("assistant"),
        state_dir: dir.join("assistant-state"),
        model: assistant_model(assistant_runtime.profile().agent).map(str::to_owned),
        mode: None,
        crew_mode: None,
        restart_delay: ASSISTANT_RESTART_DELAY,
        pull_request_poll: PULL_REQUEST_POLL,
        gh_search_path: None,
        keys,
    };
    match Assistant::start(Arc::clone(&store), mcp, assistant_runtime, crew, config).await {
        Ok(assistant) => (assistant, None),
        Err(error) => {
            let reason = crewdeck_assistant::could_not_start(&error);
            (Assistant::unavailable(store, reason.clone()), Some(reason))
        }
    }
}

async fn stop_assistant(assistant: Assistant) {
    if let Err(error) = assistant.shutdown().await {
        let _ = writeln!(
            std::io::stderr(),
            "crewdeck: the assistant stopped with an error: {error}"
        );
    }
}

fn cannot_start(error: &dyn std::error::Error) -> String {
    format!("The assistant could not start: {error}")
}

pub async fn ensure_project(
    store: &Arc<Store>,
    path: &Path,
) -> Result<crewdeck_types::Project, CommandError> {
    let root = crewdeck_git::repo_root(path)
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    let repo_path = root.to_string_lossy().into_owned();
    if let Some(project) = registered_project(store, &repo_path).await? {
        return Ok(project);
    }
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| CommandError {
            message: "the repository folder must have a name".to_owned(),
        })?;
    match store.writer().create_project(name, repo_path.clone()).await {
        Ok(project) => Ok(project),
        Err(error @ StoreError::ProjectAlreadyAdded(_)) => registered_project(store, &repo_path)
            .await?
            .ok_or_else(|| command_error(&error)),
        Err(error) => Err(command_error(&error)),
    }
}

pub async fn set_project_care(
    store: &Arc<Store>,
    path: &Path,
    care: crewdeck_types::CareLevel,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = ensure_project(store, path).await?;
    set_care(store, project.id, care).await
}

pub async fn set_care(
    store: &Arc<Store>,
    project_id: ProjectId,
    care: crewdeck_types::CareLevel,
) -> Result<crewdeck_types::Project, CommandError> {
    store
        .writer()
        .set_project_care(project_id, care)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_assistant_agent(store: &Arc<Store>, agent: AgentKind) -> Result<(), CommandError> {
    store
        .writer()
        .set_assistant_agent(agent)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_reviewer_agent(
    store: &Arc<Store>,
    agent: Option<AgentKind>,
) -> Result<(), CommandError> {
    store
        .writer()
        .set_reviewer_agent(agent)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_project_crew_agent(
    store: &Arc<Store>,
    path: &Path,
    agent: AgentKind,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = registered_project_at_path(store, path).await?;
    store
        .writer()
        .set_project_crew_agent(project.id, agent)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn registered_project_at_path(
    store: &Arc<Store>,
    path: &Path,
) -> Result<crewdeck_types::Project, CommandError> {
    let root = crewdeck_git::repo_root(path)
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    let repo_path = root.to_string_lossy().into_owned();
    registered_project(store, &repo_path)
        .await?
        .ok_or_else(|| CommandError {
            message: format!("no project is registered for {repo_path}"),
        })
}

pub async fn set_project_worker_location(
    store: &Arc<Store>,
    path: &Path,
    worker_location: crewdeck_types::WorkerLocation,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = ensure_project(store, path).await?;
    store
        .writer()
        .set_project_worker_location(project.id, worker_location)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_project_finish_mode(
    store: &Arc<Store>,
    path: &Path,
    finish_mode: crewdeck_types::FinishMode,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = ensure_project(store, path).await?;
    store
        .writer()
        .set_project_finish_mode(project.id, finish_mode)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_project_reviewer_model(
    store: &Arc<Store>,
    path: &Path,
    model: Option<String>,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = ensure_project(store, path).await?;
    set_reviewer_model(store, project.id, model).await
}

pub async fn set_reviewer_model(
    store: &Arc<Store>,
    project_id: ProjectId,
    model: Option<String>,
) -> Result<crewdeck_types::Project, CommandError> {
    store
        .writer()
        .set_project_reviewer_model(project_id, model)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_project_builder_model(
    store: &Arc<Store>,
    path: &Path,
    model: Option<String>,
) -> Result<crewdeck_types::Project, CommandError> {
    let project = ensure_project(store, path).await?;
    set_builder_model(store, project.id, model).await
}

pub async fn set_builder_model(
    store: &Arc<Store>,
    project_id: ProjectId,
    model: Option<String>,
) -> Result<crewdeck_types::Project, CommandError> {
    store
        .writer()
        .set_project_builder_model(project_id, model)
        .await
        .map_err(|error| command_error(&error))
}

async fn registered_project(
    store: &Arc<Store>,
    repo_path: &str,
) -> Result<Option<crewdeck_types::Project>, CommandError> {
    let lookup = repo_path.to_owned();
    read(store, move |reader| {
        Ok(reader
            .projects()?
            .into_iter()
            .find(|project| project.repo_path == lookup))
    })
    .await
}

#[must_use]
pub fn command_error(error: &StoreError) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

pub async fn read<T, F>(store: &Arc<Store>, query: F) -> Result<T, CommandError>
where
    T: Send + 'static,
    F: FnOnce(&Reader) -> Result<T, StoreError> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || store.reader().and_then(|reader| query(&reader)))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?
        .map_err(|error| command_error(&error))
}

pub async fn snapshot(store: &Arc<Store>) -> Result<Snapshot, CommandError> {
    read(store, Reader::snapshot).await
}

pub const CONVERSATION_LIMIT: i64 = 100;

pub async fn conversation(store: &Arc<Store>) -> Result<Conversation, CommandError> {
    read(store, |reader| reader.conversation(CONVERSATION_LIMIT)).await
}

pub async fn submit_text(
    store: &Arc<Store>,
    input: SubmitText,
) -> Result<(InboxMessage, i64), CommandError> {
    let text = input.text.trim();
    if text.is_empty() && input.attachments.is_empty() {
        return Err(CommandError {
            message: "text must not be empty".to_owned(),
        });
    }
    let files = input
        .attachments
        .into_iter()
        .map(attachment_file)
        .collect::<Result<Vec<_>, _>>()?;
    let message = store
        .writer()
        .post_user_message_with_files(input.project_id, text.to_owned(), files)
        .await
        .map_err(|error| command_error(&error))?;
    let last_seq = read(store, Reader::last_seq).await?;
    Ok((message, last_seq))
}

fn attachment_file(attachment: NewAttachment) -> Result<AttachmentFile, CommandError> {
    let content = BASE64
        .decode(&attachment.base64)
        .map_err(|error| CommandError {
            message: format!(
                "\"{}\" could not be read: {error}",
                attachment_name(&attachment.name)
            ),
        })?;
    Ok(AttachmentFile {
        name: attachment.name,
        content,
    })
}

pub async fn attachment_content(
    store: &Arc<Store>,
    id: AttachmentId,
) -> Result<AttachmentContent, CommandError> {
    let (attachment, content) = read(store, move |reader| {
        let attachment = reader.attachments(&[id])?.pop();
        Ok((attachment, reader.attachment_content(id)?))
    })
    .await?;
    let attachment = attachment.ok_or_else(|| CommandError {
        message: format!("attachment {id} not found"),
    })?;
    Ok(AttachmentContent {
        attachment,
        base64: content.map(|content| BASE64.encode(content)),
    })
}

pub async fn answer_card(
    store: &Arc<Store>,
    input: AnswerCard,
) -> Result<(Card, i64), CommandError> {
    let writer = store.writer();
    let card_id = input.card_id;
    let card = read(store, move |reader| reader.card(card_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("card {card_id} not found"),
        })?;
    let answered = match card.shape {
        CardShape::Decision { .. } => {
            let option_id = input.option_id.ok_or_else(|| CommandError {
                message: "a decision card needs an option".to_owned(),
            })?;
            writer
                .answer_decision(card_id, option_id, input.note)
                .await
                .map_err(|error| command_error(&error))?
        }
        CardShape::Note => {
            if input.option_id.is_some() {
                return Err(CommandError {
                    message: "a note card takes no option".to_owned(),
                });
            }
            writer
                .acknowledge_note(card_id)
                .await
                .map_err(|error| command_error(&error))?
        }
    };
    let last_seq = read(store, Reader::last_seq).await?;
    Ok((answered, last_seq))
}

pub async fn task_record(store: &Arc<Store>, task_id: TaskId) -> Result<TaskRecord, CommandError> {
    read(store, move |reader| reader.task_record(task_id))
        .await?
        .ok_or_else(|| CommandError {
            message: format!("task {task_id} not found"),
        })
}

fn worktrees_dir(dir: &Path) -> PathBuf {
    dir.join("worktrees")
}

pub async fn start_task_again(
    store: &Arc<Store>,
    dir: &Path,
    task_id: TaskId,
) -> Result<(TaskStartedAgain, i64), CommandError> {
    let (task, project, events) = read(store, move |reader| {
        let task = reader.task(task_id)?;
        let project = match &task {
            Some(task) => reader.project(task.project_id)?,
            None => None,
        };
        Ok((task, project, reader.events(task_id)?))
    })
    .await?;
    let refuse = |message: String| CommandError { message };
    let task = task.ok_or_else(|| refuse(format!("task {task_id} not found")))?;
    let project = project.ok_or_else(|| {
        refuse("The project of this task was removed from crewdeck, so it cannot start again. Add the project again and ask the assistant for the work there.".to_owned())
    })?;
    let key = project.task_key(task.number);
    let discarded = events.iter().rev().find_map(|event| match &event.kind {
        TaskEventKind::LocalDiscarded {
            base,
            head,
            saved_head,
            ..
        } if task.state == TaskState::Done => {
            Some((base.clone(), head.clone(), saved_head.clone()))
        }
        _ => None,
    });
    let Some((base, head, saved_head)) = discarded else {
        return Err(refuse(format!(
            "{key} was not discarded, so there is no saved work to start from."
        )));
    };
    let cannot = |error: &crewdeck_git::Error| refuse(format!("{key} cannot start again: {error}"));
    let repo = crewdeck_git::repo_root(Path::new(&project.repo_path))
        .await
        .map_err(|error| cannot(&error))?;
    let git = crewdeck_git::Git::new(repo, worktrees_dir(dir));
    git.require_base_head(&base)
        .await
        .map_err(|error| cannot(&error))?;
    let start = git
        .saved_work(task_id, &head, saved_head.as_deref())
        .await
        .map_err(|error| cannot(&error))?;
    let (task, created) = store
        .writer()
        .start_task_again(SavedStart {
            from_task_id: task_id,
            base,
            head,
            start,
        })
        .await
        .map_err(|error| command_error(&error))?;
    let last_seq = read(store, Reader::last_seq).await?;
    Ok((TaskStartedAgain { task, created }, last_seq))
}

pub async fn steer_task(
    store: &Arc<Store>,
    input: SteerTask,
) -> Result<(InboxMessage, i64), CommandError> {
    let text = input.text.trim().to_owned();
    if text.is_empty() {
        return Err(CommandError {
            message: "text must not be empty".to_owned(),
        });
    }
    let task_id = input.task_id;
    let sessions = read(store, move |reader| reader.sessions(task_id)).await?;
    let session = sessions
        .iter()
        .rev()
        .find(|session| {
            session.role == SessionRole::Builder && session.state != SessionState::Closed
        })
        .ok_or_else(|| CommandError {
            message: format!("task {task_id} has no worker to steer"),
        })?;
    let message = store
        .writer()
        .steer_session(session.id, text)
        .await
        .map_err(|error| command_error(&error))?;
    let last_seq = read(store, Reader::last_seq).await?;
    Ok((message, last_seq))
}

#[must_use]
pub fn start_timers(store: Arc<Store>) -> TimerDriver {
    Inbox::new(store).start_timer_driver()
}

pub async fn schedules(store: &Arc<Store>) -> Result<Vec<Schedule>, CommandError> {
    read(store, Reader::schedules).await
}

pub async fn create_schedule(
    store: &Arc<Store>,
    input: CreateSchedule,
) -> Result<Schedule, CommandError> {
    store
        .writer()
        .create_schedule(input.project_id, input.name, input.text, input.rule)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn set_schedule_paused(
    store: &Arc<Store>,
    input: SetSchedulePaused,
) -> Result<Schedule, CommandError> {
    store
        .writer()
        .set_schedule_paused(input.schedule_id, input.paused)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn delete_schedule(
    store: &Arc<Store>,
    schedule_id: ScheduleId,
) -> Result<(), CommandError> {
    store
        .writer()
        .delete_schedule(schedule_id)
        .await
        .map_err(|error| command_error(&error))
}
