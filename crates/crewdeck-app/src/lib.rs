mod agent_checks;
mod attachments;
mod code_hosts;
mod computers;
mod directions;
mod hooks;
mod merge_change;
mod moving;
mod notices;
mod project_checks;
mod second_targets;
mod service_keys;
mod sharing;
mod updates;
mod window;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{
    AgentProfile, AgentRuntime, CheckRequest, DevinAuthStatus, Error as AcpError, LaunchResolution,
    OldNode, SignInState, devin_auth_status, find_old_node, resolve_launch,
};
use crewdeck_core::{
    AgentProfiles, AwakeKeeper, CodeHosts, Computers, DataDirLock, Forge, HookDriver, Hooks,
    KEYS_IN_MEMORY_NOTICE, LEGACY_ANTHROPIC_KEY, SecretStore, ServiceKeys, SshSetup, SystemAwake,
    TaskMover, command_error, inside_wsl, open_forge, read, system_secret_store, watch_work,
};
use crewdeck_store::{Error as StoreError, Reader, Store};
use crewdeck_types::{
    AddProject, AgentKind, AgentModelOption, AgentStatus, AgentStatusView, AllowAndRemember,
    AnswerCard, AppSwitch, AttachmentContent, AttachmentId, Card, ClipboardPicture, CommandError,
    Conversation, CreateSchedule, DroppedFiles, InboxMessage, KeyState, KeyboardView, Keys,
    NotificationProblem, NotificationsChanged, PictureSupport, ProjectCommand, ProjectId,
    RemoveProject, Schedule, ScheduleId, SetAppSwitch, SetAssistantAgent, SetFinishMode,
    SetKeyBindings, SetProjectAgent, SetProjectBuilderModel, SetProjectCare,
    SetProjectReviewerModel, SetReviewerAgent, SetSchedulePaused, SetWorkerLocation, SettingsView,
    Snapshot, StartupView, SteerTask, StoreChanged, SubmitText, TaskId, TaskRecord,
    TaskStartedAgain, keys_stay_in_memory,
};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::watch;

pub use agent_checks::AgentChecks;
pub use attachments::{attachment_content, checked_picture, picture_support, read_dropped};
pub use code_hosts::{code_hosts, remove_code_host, save_code_host};
pub use computers::{
    add_computer, check_computer, computer_suggestions, computers, remove_computer,
};
pub use directions::{add_direction, delete_direction, directions, update_direction};
pub use hooks::{add_hook, delete_hook, hooks, set_hook_enabled};
pub use merge_change::{merge_file_diff, merge_files, merge_review};
pub use notices::{
    CardWatch, Notice, NoticeError, NoticeService, Notices, SystemNotices, WslNotices, notices_for,
    system_notices,
};
pub use project_checks::{
    add_project_check, clean_check_folder, delete_project_check, set_check_minutes,
};
pub use second_targets::{remove_second_target, set_second_target};
pub use service_keys::{add_service_key, delete_service_key, replace_service_key, service_keys};
pub use sharing::{card_sharing, remove_card_link, set_share_cards, share_card};
pub use updates::{ReadyUpdate, Updates, check_for_update, download_update, update_view};

const AGENT_CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const UNKNOWN_SIGN_IN_DETAIL: &str = "Unknown - open a session to check";
const DEVIN_NOT_SIGNED_IN_DETAIL: &str = "Devin is not signed in.";

pub struct AppState {
    pub store: Arc<Store>,
    pub forge: Forge,
    pub secrets: Arc<dyn SecretStore>,
    pub service_keys: Arc<ServiceKeys>,
    pub code_hosts: Arc<CodeHosts>,
    pub computers: Arc<Computers>,
    pub hooks: Arc<Hooks>,
    pub agent_profiles: HashMap<AgentKind, AgentProfile>,
    pub data_dir: PathBuf,
    pub check_root: PathBuf,
    pub notices: Arc<Notices>,
    pub inside_wsl: bool,
    pub checks: AgentChecks,
    pub mover: TaskMover,
}

impl AppState {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let check_root = path.parent().unwrap_or_else(|| Path::new("."));
        Self::open_with_system_secrets(path, check_root.to_path_buf())
    }

    fn open_with_system_secrets(path: &Path, check_root: PathBuf) -> Result<Self, StoreError> {
        let inside_wsl = inside_wsl();
        Self::build(
            path,
            system_secret_store(false),
            system_secret_store(inside_wsl),
            default_agent_profiles(),
            check_root,
            inside_wsl,
        )
    }

    pub fn open_with_parts(
        path: &Path,
        secrets: Arc<dyn SecretStore>,
        agent_profiles: HashMap<AgentKind, AgentProfile>,
        check_root: PathBuf,
    ) -> Result<Self, StoreError> {
        let service_secrets = Arc::clone(&secrets);
        Self::build(
            path,
            secrets,
            service_secrets,
            agent_profiles,
            check_root,
            inside_wsl(),
        )
    }

    fn build(
        path: &Path,
        secrets: Arc<dyn SecretStore>,
        service_secrets: Arc<dyn SecretStore>,
        agent_profiles: HashMap<AgentKind, AgentProfile>,
        check_root: PathBuf,
        inside_wsl: bool,
    ) -> Result<Self, StoreError> {
        let store = Arc::new(Store::open(path)?);
        let data_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let service_keys = Arc::new(ServiceKeys::new(Arc::clone(&store), service_secrets));
        let hooks = Hooks::new(Arc::clone(&store), Arc::clone(&service_keys), data_dir);
        Ok(Self {
            mover: TaskMover::new(Arc::clone(&store), data_dir),
            data_dir: data_dir.to_path_buf(),
            computers: Arc::new(Computers::new(
                Arc::clone(&store),
                SshSetup::of_this_computer(data_dir),
            )),
            code_hosts: Arc::new(CodeHosts::new(
                Arc::clone(&store),
                Arc::clone(&service_keys),
            )),
            service_keys,
            hooks: Arc::new(hooks),
            forge: open_forge(Arc::clone(&store), data_dir),
            store,
            secrets,
            agent_profiles,
            check_root,
            notices: Arc::new(Notices::new(system_notices(inside_wsl))),
            inside_wsl,
            checks: AgentChecks::default(),
        })
    }
}

fn default_agent_profiles() -> HashMap<AgentKind, AgentProfile> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| (agent, AgentProfile::for_agent(agent)))
        .collect()
}

use crewdeck_core::start_assistant_unless_quit;
pub use crewdeck_core::{AssistantSeat, TimerDriver, start_assistant, start_timers};

pub async fn snapshot(state: &AppState) -> Result<Snapshot, CommandError> {
    crewdeck_core::snapshot(&state.store).await
}

pub async fn first_start(state: &AppState) -> Result<bool, CommandError> {
    read(&state.store, Reader::no_project_yet).await
}

pub async fn conversation(state: &AppState) -> Result<Conversation, CommandError> {
    crewdeck_core::conversation(&state.store).await
}

pub async fn submit_text(
    state: &AppState,
    input: SubmitText,
) -> Result<(InboxMessage, i64), CommandError> {
    crewdeck_core::submit_text(&state.store, input).await
}

pub async fn answer_card(state: &AppState, input: AnswerCard) -> Result<(Card, i64), CommandError> {
    crewdeck_core::answer_card(&state.store, input).await
}

pub async fn allow_and_remember(
    state: &AppState,
    input: AllowAndRemember,
) -> Result<Card, CommandError> {
    state
        .store
        .writer()
        .allow_and_remember(input.card_id)
        .await
        .map_err(|error| command_error(&error))
}

pub async fn task_record(state: &AppState, task_id: TaskId) -> Result<TaskRecord, CommandError> {
    crewdeck_core::task_record(&state.store, task_id).await
}

pub async fn start_task_again(
    state: &AppState,
    task_id: TaskId,
) -> Result<(TaskStartedAgain, i64), CommandError> {
    crewdeck_core::start_task_again(&state.store, &state.data_dir, task_id).await
}

pub async fn steer_task(
    state: &AppState,
    input: SteerTask,
) -> Result<(InboxMessage, i64), CommandError> {
    crewdeck_core::steer_task(&state.store, input).await
}

pub async fn schedules(state: &AppState) -> Result<Vec<Schedule>, CommandError> {
    crewdeck_core::schedules(&state.store).await
}

pub async fn create_schedule(
    state: &AppState,
    input: CreateSchedule,
) -> Result<Schedule, CommandError> {
    crewdeck_core::create_schedule(&state.store, input).await
}

pub async fn set_schedule_paused(
    state: &AppState,
    input: SetSchedulePaused,
) -> Result<Schedule, CommandError> {
    crewdeck_core::set_schedule_paused(&state.store, input).await
}

pub async fn delete_schedule(
    state: &AppState,
    schedule_id: ScheduleId,
) -> Result<(), CommandError> {
    crewdeck_core::delete_schedule(&state.store, schedule_id).await
}

pub async fn settings(state: &AppState) -> Result<SettingsView, CommandError> {
    let creating_link = state.forge.creating_link();
    let (stored, projects, remembered_commands, project_checks, second_targets, shared_cards) =
        read(&state.store, |reader| {
            Ok((
                reader.settings()?,
                reader.projects()?,
                reader.remembered_commands()?,
                reader.project_checks()?,
                reader.second_targets()?,
                reader.shared_cards()?,
            ))
        })
        .await?;
    let secrets = Arc::clone(&state.secrets);
    let key_state = tokio::task::spawn_blocking(move || secrets.read(LEGACY_ANTHROPIC_KEY))
        .await
        .ok()
        .and_then(|result| result.ok())
        .map(|key| key.is_some());
    let anthropic_key = match key_state {
        Some(true) => Some(KeyState::Saved),
        Some(false) => None,
        None => stored
            .claude_api_key_was_chosen
            .then_some(KeyState::Unavailable),
    };
    Ok(SettingsView {
        anthropic_key,
        projects,
        remembered_commands,
        project_checks,
        second_targets,
        shared_cards,
        creating_link,
        crew_models: crewdeck_core::crew_models(),
        assistant_agent: stored.assistant_agent,
        reviewer_agent: stored.reviewer_agent,
        notify_cards: stored.notify_cards,
        stay_awake: stored.stay_awake,
        notification_problem: state.notices.problem(),
        inside_wsl: state.inside_wsl,
    })
}

pub async fn open_settings(state: &AppState) -> Result<SettingsView, CommandError> {
    let notices = Arc::clone(&state.notices);
    tokio::spawn(async move { notices.check().await });
    settings(state).await
}

pub async fn set_app_switch(
    state: &AppState,
    input: SetAppSwitch,
) -> Result<SettingsView, CommandError> {
    let writer = state.store.writer();
    match input.switch {
        AppSwitch::NotifyCards => writer.set_notify_cards(input.on).await,
        AppSwitch::StayAwake => writer.set_stay_awake(input.on).await,
    }
    .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn set_assistant_agent(
    state: &AppState,
    input: SetAssistantAgent,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_assistant_agent(&state.store, input.agent).await?;
    settings(state).await
}

pub async fn set_reviewer_agent(
    state: &AppState,
    input: SetReviewerAgent,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_reviewer_agent(&state.store, input.agent).await?;
    settings(state).await
}

pub async fn keyboard(state: &AppState) -> Result<KeyboardView, CommandError> {
    read(&state.store, Reader::keyboard).await
}

pub async fn set_key_bindings(
    state: &AppState,
    input: SetKeyBindings,
) -> Result<KeyboardView, CommandError> {
    state
        .store
        .writer()
        .set_key_bindings(input.bindings, input.reset)
        .await
        .map_err(|error| command_error(&error))?;
    keyboard(state).await
}

pub async fn mark_key_learned(
    state: &AppState,
    command: String,
) -> Result<KeyboardView, CommandError> {
    state
        .store
        .writer()
        .mark_key_learned(command)
        .await
        .map_err(|error| command_error(&error))?;
    keyboard(state).await
}

pub async fn mark_key_shown(
    state: &AppState,
    command: String,
) -> Result<KeyboardView, CommandError> {
    state
        .store
        .writer()
        .mark_key_shown(command)
        .await
        .map_err(|error| command_error(&error))?;
    keyboard(state).await
}

pub async fn remove_anthropic_key(state: &AppState) -> Result<SettingsView, CommandError> {
    let secrets = Arc::clone(&state.secrets);
    tokio::task::spawn_blocking(move || secrets.delete(LEGACY_ANTHROPIC_KEY))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    settings(state).await
}

pub async fn add_project(
    state: &AppState,
    input: AddProject,
) -> Result<SettingsView, CommandError> {
    let root = crewdeck_git::repo_root(Path::new(&input.path))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| CommandError {
            message: "the repository folder must have a name".to_owned(),
        })?;
    state
        .store
        .writer()
        .create_project(name, root.to_string_lossy().into_owned())
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn remove_project(
    state: &AppState,
    input: RemoveProject,
) -> Result<SettingsView, CommandError> {
    state.hooks.remove_project(input.project_id).await?;
    settings(state).await
}

pub async fn set_project_care(
    state: &AppState,
    input: SetProjectCare,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_care(&state.store, input.project_id, input.care).await?;
    settings(state).await
}

pub async fn set_project_reviewer_model(
    state: &AppState,
    input: SetProjectReviewerModel,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_reviewer_model(&state.store, input.project_id, input.model).await?;
    settings(state).await
}

pub async fn set_project_builder_model(
    state: &AppState,
    input: SetProjectBuilderModel,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_builder_model(&state.store, input.project_id, input.model).await?;
    settings(state).await
}

pub async fn set_project_agent(
    state: &AppState,
    input: SetProjectAgent,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_project_crew_agent(input.project_id, input.agent)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn set_project_worker_location(
    state: &AppState,
    input: SetWorkerLocation,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_project_worker_location(input.project_id, input.worker_location)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn set_project_finish_mode(
    state: &AppState,
    input: SetFinishMode,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_project_finish_mode(input.project_id, input.finish_mode)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn remember_command(
    state: &AppState,
    input: ProjectCommand,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .remember_command(input.project_id, input.command)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn forget_command(
    state: &AppState,
    input: ProjectCommand,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .forget_command(input.project_id, input.command)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn choose_project_folder(app: AppHandle) -> Result<Option<String>, CommandError> {
    let folder = tokio::task::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    folder
        .map(|path| {
            path.into_path()
                .map(|path| path.to_string_lossy().into_owned())
                .map_err(|error| CommandError {
                    message: error.to_string(),
                })
        })
        .transpose()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sign_in_command(agent: AgentKind) -> String {
    match agent {
        AgentKind::Devin => "devin auth login".to_owned(),
        AgentKind::Claude => "claude auth login".to_owned(),
        AgentKind::Codex => "codex login".to_owned(),
    }
}

fn status_view(
    agent: AgentKind,
    status: AgentStatus,
    detail: Option<String>,
    models: Vec<AgentModelOption>,
    sign_in_command: Option<String>,
) -> AgentStatusView {
    AgentStatusView {
        agent,
        status,
        detail,
        models,
        sign_in_command,
        program_path: None,
        install_command: None,
    }
}

fn not_installed_detail(agent: AgentKind, program: &Path) -> String {
    if agent == AgentKind::Devin {
        return "devin was not found".to_owned();
    }
    let program = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| agent.as_str().to_owned());
    let lowercase = program.to_ascii_lowercase();
    let normalized = lowercase
        .strip_suffix(".cmd")
        .or_else(|| lowercase.strip_suffix(".exe"))
        .unwrap_or(&lowercase);
    if normalized == "npx" || normalized == "node" {
        "Node.js not found - install it from https://nodejs.org".to_owned()
    } else {
        format!("{program} was not found")
    }
}

fn old_node_detail(agent: AgentKind, node: &OldNode) -> String {
    format!(
        "Node.js {} is too old: the {agent} adapter needs Node.js {} or newer. crewdeck found the old one at {}. Install a newer Node.js from https://nodejs.org, put it first on your PATH, then restart crewdeck.",
        node.version,
        node.minimum_major,
        node.program.display()
    )
}

fn install_command(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Devin if cfg!(windows) => {
            Some("irm https://static.devin.ai/cli/setup.ps1 | iex")
        }
        AgentKind::Devin => Some("curl -fsSL https://cli.devin.ai/install.sh | bash"),
        _ => None,
    }
}

fn not_installed_view(agent: AgentKind, program: &Path) -> AgentStatusView {
    let mut view = status_view(
        agent,
        AgentStatus::NotInstalled,
        Some(not_installed_detail(agent, program)),
        Vec::new(),
        None,
    );
    view.install_command = install_command(agent).map(|command| command.to_owned());
    view
}

fn devin_needs_sign_in_view(agent: AgentKind) -> AgentStatusView {
    status_view(
        agent,
        AgentStatus::NeedsSignIn,
        Some(DEVIN_NOT_SIGNED_IN_DETAIL.to_owned()),
        Vec::new(),
        Some(sign_in_command(agent)),
    )
}

pub async fn check_agent(state: &AppState, agent: AgentKind) -> AgentStatusView {
    let Some(profile) = state.agent_profiles.get(&agent).cloned() else {
        return status_view(
            agent,
            AgentStatus::CheckFailed,
            Some(format!("no launch profile is configured for {agent}")),
            Vec::new(),
            None,
        );
    };
    let resolution = match resolve_launch(&profile).await {
        Ok(resolution) => resolution,
        Err(program) => return not_installed_view(agent, &program),
    };
    let program_path = resolution.program.to_string_lossy().into_owned();
    let mut view = check_resolved_agent(state, agent, profile, &resolution).await;
    if view.status != AgentStatus::NotInstalled {
        view.program_path = Some(program_path);
    }
    view
}

async fn check_resolved_agent(
    state: &AppState,
    agent: AgentKind,
    profile: AgentProfile,
    resolution: &LaunchResolution,
) -> AgentStatusView {
    let scratch = state.check_root.join("agent-check").join(agent.as_str());
    let cwd = scratch.join("cwd");
    let state_dir = scratch.join("state");
    for dir in [&cwd, &state_dir] {
        if let Err(error) = tokio::fs::create_dir_all(dir).await {
            return status_view(
                agent,
                AgentStatus::CheckFailed,
                Some(one_line(&error.to_string())),
                Vec::new(),
                None,
            );
        }
    }
    let runtime = state.checks.runtime(profile.clone());
    let request = CheckRequest { cwd, state_dir };
    let (checked, devin_cli_signed_in) = if agent == AgentKind::Devin {
        let (auth, checked) = tokio::join!(
            devin_auth_status(&resolution.program, &resolution.path_env),
            tokio::time::timeout(AGENT_CHECK_TIMEOUT, runtime.check(request))
        );
        match auth {
            DevinAuthStatus::SignedOut => return devin_needs_sign_in_view(agent),
            DevinAuthStatus::CheckFailed => (checked, false),
            DevinAuthStatus::SignedIn => (checked, true),
        }
    } else {
        (
            tokio::time::timeout(AGENT_CHECK_TIMEOUT, runtime.check(request)).await,
            false,
        )
    };
    match checked {
        Err(_) => status_view(
            agent,
            AgentStatus::CheckFailed,
            Some("the check timed out".to_owned()),
            Vec::new(),
            None,
        ),
        Ok(Ok(report)) => {
            attachments::remember_picture_support(state, agent, report.accepts_pictures).await;
            let models = report
                .models
                .into_iter()
                .map(|model| AgentModelOption {
                    id: model.id,
                    name: model.name,
                    description: model.description,
                    resolved_model: model.resolved_model,
                })
                .collect();
            if agent == AgentKind::Devin
                && (devin_cli_signed_in || report.signed_in == SignInState::Confirmed)
            {
                status_view(agent, AgentStatus::SignedIn, None, models, None)
            } else if report.signed_in == SignInState::Unconfirmed {
                status_view(
                    agent,
                    AgentStatus::Unknown,
                    Some(UNKNOWN_SIGN_IN_DETAIL.to_owned()),
                    models,
                    None,
                )
            } else {
                status_view(agent, AgentStatus::SignedIn, None, models, None)
            }
        }
        Ok(Err(AcpError::SignInRequired { message, .. })) => {
            if agent == AgentKind::Devin && devin_cli_signed_in {
                status_view(
                    agent,
                    AgentStatus::CheckFailed,
                    Some(one_line(&message)),
                    Vec::new(),
                    None,
                )
            } else {
                status_view(
                    agent,
                    AgentStatus::NeedsSignIn,
                    Some(one_line(&message)),
                    Vec::new(),
                    Some(sign_in_command(agent)),
                )
            }
        }
        Ok(Err(AcpError::NotInstalled { program, .. })) => not_installed_view(agent, &program),
        Ok(Err(error)) => {
            let old_node = if matches!(error, AcpError::Spawn(_)) {
                find_old_node(&profile, resolution).await
            } else {
                None
            };
            let detail = old_node.map_or_else(
                || one_line(&error.to_string()),
                |node| old_node_detail(agent, &node),
            );
            status_view(
                agent,
                AgentStatus::CheckFailed,
                Some(detail),
                Vec::new(),
                None,
            )
        }
    }
}

pub async fn check_agents(state: &AppState) -> Vec<AgentStatusView> {
    let (devin, claude, codex) = tokio::join!(
        check_agent(state, AgentKind::Devin),
        check_agent(state, AgentKind::Claude),
        check_agent(state, AgentKind::Codex),
    );
    vec![devin, claude, codex]
}

fn emit_changed(app: &AppHandle, last_seq: i64) {
    if let Err(error) = app.emit("store-changed", StoreChanged { last_seq }) {
        eprintln!("failed to emit store-changed: {error}");
    }
}

fn forward_notification_changes(
    app: AppHandle,
    mut changes: watch::Receiver<Option<NotificationProblem>>,
) {
    tauri::async_runtime::spawn(async move {
        while changes.changed().await.is_ok() {
            let problem = *changes.borrow_and_update();
            if let Err(error) = app.emit("notifications-changed", NotificationsChanged { problem })
            {
                eprintln!("failed to emit notifications-changed: {error}");
            }
        }
    });
}

fn forward_store_changes(app: AppHandle, store: Arc<Store>) {
    tauri::async_runtime::spawn(async move {
        let mut changes = store.subscribe_changes();
        loop {
            if changes.changed().await.is_err() || store.is_closed() {
                return;
            }
            match read(&store, Reader::last_seq).await {
                Ok(last_seq) => emit_changed(&app, last_seq),
                Err(error) => {
                    eprintln!("failed to read the store after a change: {}", error.message)
                }
            }
        }
    });
}

#[derive(Default)]
struct SeatSlot(tokio::sync::Mutex<Option<AssistantSeat>>);

struct StartupTask {
    quit: tokio::sync::oneshot::Sender<()>,
    task: tauri::async_runtime::JoinHandle<()>,
}

struct StartupTaskSlot(tokio::sync::Mutex<Option<StartupTask>>);

#[derive(Default)]
struct TimerSlot(tokio::sync::Mutex<Option<TimerDriver>>);

#[derive(Default)]
struct HookSlot(tokio::sync::Mutex<Option<HookDriver>>);

struct AssistantQuit(watch::Sender<bool>);

fn follow_assistant_setting<R: Runtime>(app: AppHandle<R>, store: Arc<Store>, retry: bool) {
    let quit = app.state::<AssistantQuit>().0.subscribe();
    tauri::async_runtime::spawn(async move {
        let profiles = app.state::<AgentProfiles>();
        let seats = app.state::<SeatSlot>();
        let mut slot = seats.0.lock().await;
        if *quit.borrow() {
            return;
        }
        if let Err(error) = follow_in_slot(&mut slot, &store, &profiles, quit, retry).await {
            eprintln!(
                "crewdeck: the assistant setting could not be read: {}",
                error.message
            );
        }
    });
}

async fn follow_in_slot(
    slot: &mut Option<AssistantSeat>,
    store: &Arc<Store>,
    profiles: &AgentProfiles,
    quit: watch::Receiver<bool>,
    retry: bool,
) -> Result<(), CommandError> {
    let Some(seat) = slot.as_mut() else {
        return Ok(());
    };
    let changed = seat.follow_setting(store, profiles, quit.clone()).await?;
    if retry
        && !changed
        && !*quit.borrow()
        && let Some(seat) = slot.take()
    {
        let runtime = profiles.assistant_runtime(seat.agent());
        let mut quit = quit;
        *slot = seat
            .retry_if_down_unless_quit(
                Arc::clone(store),
                runtime,
                profiles.crew_runtimes(),
                async move {
                    let _ = quit.wait_for(|quit| *quit).await.is_ok();
                },
            )
            .await;
    }
    Ok(())
}

#[tauri::command(rename = "snapshot")]
async fn snapshot_command(state: tauri::State<'_, AppState>) -> Result<Snapshot, CommandError> {
    snapshot(&state).await
}

#[tauri::command(rename = "first_start")]
async fn first_start_command(state: tauri::State<'_, AppState>) -> Result<bool, CommandError> {
    first_start(&state).await
}

#[tauri::command(rename = "conversation")]
async fn conversation_command(
    state: tauri::State<'_, AppState>,
) -> Result<Conversation, CommandError> {
    conversation(&state).await
}

#[tauri::command(rename = "submit_text")]
async fn submit_text_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: SubmitText,
) -> Result<InboxMessage, CommandError> {
    let (message, last_seq) = submit_text(&state, input).await?;
    emit_changed(&app, last_seq);
    Ok(message)
}

#[tauri::command(rename = "attachment_content")]
async fn attachment_content_command(
    state: tauri::State<'_, AppState>,
    attachment_id: AttachmentId,
) -> Result<AttachmentContent, CommandError> {
    attachment_content(&state, attachment_id).await
}

#[tauri::command(rename = "picture_support")]
async fn picture_support_command<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    project_id: ProjectId,
) -> Result<PictureSupport, CommandError> {
    let crew = app.state::<AgentProfiles>().crew.clone();
    state
        .checks
        .unless_quit(picture_support(&state, &crew, project_id))
        .await?
}

#[tauri::command(rename = "clipboard_picture")]
async fn clipboard_picture_command(app: AppHandle) -> Result<ClipboardPicture, CommandError> {
    attachments::clipboard_picture(&app).await
}

#[tauri::command(rename = "dropped_files")]
async fn dropped_files_command(
    dropped: tauri::State<'_, attachments::DroppedPaths>,
) -> Result<DroppedFiles, CommandError> {
    Ok(dropped.read().await)
}

#[tauri::command(rename = "answer_card")]
async fn answer_card_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: AnswerCard,
) -> Result<Card, CommandError> {
    let (card, last_seq) = answer_card(&state, input).await?;
    emit_changed(&app, last_seq);
    Ok(card)
}

#[tauri::command(rename = "task_record")]
async fn task_record_command(
    state: tauri::State<'_, AppState>,
    task_id: TaskId,
) -> Result<TaskRecord, CommandError> {
    task_record(&state, task_id).await
}

#[tauri::command(rename = "start_task_again")]
async fn start_task_again_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    task_id: TaskId,
) -> Result<TaskStartedAgain, CommandError> {
    let (started, last_seq) = start_task_again(&state, task_id).await?;
    emit_changed(&app, last_seq);
    Ok(started)
}

#[tauri::command(rename = "steer_task")]
async fn steer_task_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: SteerTask,
) -> Result<InboxMessage, CommandError> {
    let (message, last_seq) = steer_task(&state, input).await?;
    emit_changed(&app, last_seq);
    Ok(message)
}

#[tauri::command(rename = "schedules")]
async fn schedules_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<Schedule>, CommandError> {
    schedules(&state).await
}

#[tauri::command(rename = "create_schedule")]
async fn create_schedule_command(
    state: tauri::State<'_, AppState>,
    input: CreateSchedule,
) -> Result<Schedule, CommandError> {
    create_schedule(&state, input).await
}

#[tauri::command(rename = "set_schedule_paused")]
async fn set_schedule_paused_command(
    state: tauri::State<'_, AppState>,
    input: SetSchedulePaused,
) -> Result<Schedule, CommandError> {
    set_schedule_paused(&state, input).await
}

#[tauri::command(rename = "delete_schedule")]
async fn delete_schedule_command(
    state: tauri::State<'_, AppState>,
    schedule_id: ScheduleId,
) -> Result<(), CommandError> {
    delete_schedule(&state, schedule_id).await
}

#[tauri::command(rename = "settings")]
async fn settings_command(state: tauri::State<'_, AppState>) -> Result<SettingsView, CommandError> {
    open_settings(&state).await
}

#[tauri::command(rename = "set_app_switch")]
async fn set_app_switch_command(
    state: tauri::State<'_, AppState>,
    input: SetAppSwitch,
) -> Result<SettingsView, CommandError> {
    set_app_switch(&state, input).await
}

#[tauri::command(rename = "set_assistant_agent")]
async fn set_assistant_agent_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: SetAssistantAgent,
) -> Result<SettingsView, CommandError> {
    let view = set_assistant_agent(&state, input).await?;
    follow_assistant_setting(app.clone(), Arc::clone(&state.store), false);
    Ok(view)
}

#[tauri::command(rename = "set_reviewer_agent")]
async fn set_reviewer_agent_command(
    state: tauri::State<'_, AppState>,
    input: SetReviewerAgent,
) -> Result<SettingsView, CommandError> {
    set_reviewer_agent(&state, input).await
}

#[tauri::command(rename = "keyboard")]
async fn keyboard_command(state: tauri::State<'_, AppState>) -> Result<KeyboardView, CommandError> {
    keyboard(&state).await
}

#[tauri::command(rename = "set_key_bindings")]
async fn set_key_bindings_command(
    state: tauri::State<'_, AppState>,
    input: SetKeyBindings,
) -> Result<KeyboardView, CommandError> {
    set_key_bindings(&state, input).await
}

#[tauri::command(rename = "mark_key_learned")]
async fn mark_key_learned_command(
    state: tauri::State<'_, AppState>,
    command: String,
) -> Result<KeyboardView, CommandError> {
    mark_key_learned(&state, command).await
}

#[tauri::command(rename = "mark_key_shown")]
async fn mark_key_shown_command(
    state: tauri::State<'_, AppState>,
    command: String,
) -> Result<KeyboardView, CommandError> {
    mark_key_shown(&state, command).await
}

#[tauri::command(rename = "remove_anthropic_key")]
async fn remove_anthropic_key_command(
    state: tauri::State<'_, AppState>,
) -> Result<SettingsView, CommandError> {
    remove_anthropic_key(&state).await
}

#[tauri::command(rename = "add_project")]
async fn add_project_command<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    profiles: tauri::State<'_, AgentProfiles>,
    input: AddProject,
) -> Result<SettingsView, CommandError> {
    settle_assistant_unless_quit(&state, &profiles).await?;
    follow_assistant_setting(app, Arc::clone(&state.store), false);
    add_project(&state, input).await
}

#[tauri::command(rename = "remove_project")]
async fn remove_project_command(
    state: tauri::State<'_, AppState>,
    input: RemoveProject,
) -> Result<SettingsView, CommandError> {
    remove_project(&state, input).await
}

#[tauri::command(rename = "set_project_care")]
async fn set_project_care_command(
    state: tauri::State<'_, AppState>,
    input: SetProjectCare,
) -> Result<SettingsView, CommandError> {
    set_project_care(&state, input).await
}

#[tauri::command(rename = "set_project_builder_model")]
async fn set_project_builder_model_command(
    state: tauri::State<'_, AppState>,
    input: SetProjectBuilderModel,
) -> Result<SettingsView, CommandError> {
    set_project_builder_model(&state, input).await
}

#[tauri::command(rename = "set_project_reviewer_model")]
async fn set_project_reviewer_model_command(
    state: tauri::State<'_, AppState>,
    input: SetProjectReviewerModel,
) -> Result<SettingsView, CommandError> {
    set_project_reviewer_model(&state, input).await
}

#[tauri::command(rename = "set_project_agent")]
async fn set_project_agent_command(
    state: tauri::State<'_, AppState>,
    input: SetProjectAgent,
) -> Result<SettingsView, CommandError> {
    set_project_agent(&state, input).await
}

#[tauri::command(rename = "set_project_worker_location")]
async fn set_project_worker_location_command(
    state: tauri::State<'_, AppState>,
    input: SetWorkerLocation,
) -> Result<SettingsView, CommandError> {
    set_project_worker_location(&state, input).await
}

#[tauri::command(rename = "set_project_finish_mode")]
async fn set_project_finish_mode_command(
    state: tauri::State<'_, AppState>,
    input: SetFinishMode,
) -> Result<SettingsView, CommandError> {
    set_project_finish_mode(&state, input).await
}

#[tauri::command(rename = "allow_and_remember")]
async fn allow_and_remember_command(
    state: tauri::State<'_, AppState>,
    input: AllowAndRemember,
) -> Result<Card, CommandError> {
    allow_and_remember(&state, input).await
}

#[tauri::command(rename = "remember_command")]
async fn remember_command_command(
    state: tauri::State<'_, AppState>,
    input: ProjectCommand,
) -> Result<SettingsView, CommandError> {
    remember_command(&state, input).await
}

#[tauri::command(rename = "forget_command")]
async fn forget_command_command(
    state: tauri::State<'_, AppState>,
    input: ProjectCommand,
) -> Result<SettingsView, CommandError> {
    forget_command(&state, input).await
}

#[tauri::command(rename = "choose_project_folder")]
async fn choose_project_folder_command(app: AppHandle) -> Result<Option<String>, CommandError> {
    choose_project_folder(app).await
}

#[tauri::command(rename = "check_agents")]
async fn check_agents_command<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    profiles: tauri::State<'_, AgentProfiles>,
) -> Result<Vec<AgentStatusView>, CommandError> {
    let views = state.checks.unless_quit(check_agents(&state)).await?;
    settle_assistant_unless_quit(&state, &profiles).await?;
    follow_assistant_setting(app, Arc::clone(&state.store), true);
    Ok(views)
}

#[tauri::command(rename = "check_agent")]
async fn check_agent_command<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    profiles: tauri::State<'_, AgentProfiles>,
    agent: AgentKind,
) -> Result<AgentStatusView, CommandError> {
    let view = state.checks.unless_quit(check_agent(&state, agent)).await?;
    settle_assistant_unless_quit(&state, &profiles).await?;
    follow_assistant_setting(app, Arc::clone(&state.store), true);
    Ok(view)
}

async fn settle_assistant_unless_quit(
    state: &AppState,
    profiles: &AgentProfiles,
) -> Result<AgentKind, CommandError> {
    state
        .checks
        .unless_quit(crewdeck_core::settle_assistant_agent(
            &state.store,
            profiles,
        ))
        .await?
}

pub enum StartupAttempt {
    Ready(DataDirLock),
    Busy { folder: String },
}

pub fn attempt_startup(dir: &Path) -> Result<StartupAttempt, crewdeck_core::Error> {
    std::fs::create_dir_all(dir)?;
    match DataDirLock::acquire_within(dir, crewdeck_core::LOCK_WAIT) {
        Ok(lock) => Ok(StartupAttempt::Ready(lock)),
        Err(crewdeck_core::Error::Busy(folder)) => Ok(StartupAttempt::Busy { folder }),
        Err(error) => Err(error),
    }
}

pub fn lock_data_folder(dir: &Path) -> Result<DataDirLock, crewdeck_core::Error> {
    std::fs::create_dir_all(dir)?;
    DataDirLock::acquire_within(dir, crewdeck_core::LOCK_WAIT)
}

struct StartupConfig {
    data_dir: PathBuf,
    cache_dir: PathBuf,
}

#[derive(Default)]
struct StartupLockSlot(std::sync::Mutex<Option<DataDirLock>>);

#[derive(Default)]
struct StartupRetrySlot(tokio::sync::Mutex<()>);

fn install_ready_state(
    app: &AppHandle,
    data_dir: PathBuf,
    cache_dir: PathBuf,
) -> Result<(), StoreError> {
    let state =
        AppState::open_with_system_secrets(&data_dir.join(crewdeck_core::DB_FILE), cache_dir)?;
    app.manage(state);
    let store = Arc::clone(&app.state::<AppState>().store);
    let notices = Arc::clone(&app.state::<AppState>().notices);
    forward_store_changes(app.clone(), Arc::clone(&store));
    forward_notification_changes(app.clone(), notices.subscribe());
    let computers = Arc::clone(&app.state::<AppState>().computers);
    tauri::async_runtime::spawn(computers::forward_changes(
        app.clone(),
        computers.subscribe(),
    ));
    tauri::async_runtime::spawn(async move {
        if let Err(error) = computers.start().await {
            eprintln!(
                "crewdeck: the other computers could not be read: {}",
                error.message
            );
        }
    });
    match AwakeKeeper::start(SystemAwake) {
        Ok(keeper) => {
            tauri::async_runtime::spawn(watch_work(Arc::clone(&store), keeper.clone()));
            app.manage(keeper);
        }
        Err(error) => eprintln!("crewdeck: the computer cannot be kept awake: {error}"),
    }
    let profiles = app.state::<AgentProfiles>().inner().clone();
    let handle = app.clone();
    let (quit, quit_requested) = tokio::sync::oneshot::channel();
    let task = tauri::async_runtime::spawn(async move {
        let cards = CardWatch::start(Arc::clone(&store), notices).await;
        let front = handle.clone();
        tauri::async_runtime::spawn(cards.run(move || window::in_front(&front)));
        *handle.state::<TimerSlot>().0.lock().await = Some(start_timers(Arc::clone(&store)));
        let hooks = Arc::clone(&handle.state::<AppState>().hooks);
        *handle.state::<HookSlot>().0.lock().await = Some(hooks.start());
        let settled = handle
            .state::<AppState>()
            .checks
            .unless_quit(crewdeck_core::settle_assistant_agent(&store, &profiles))
            .await;
        let Ok(settled) = settled else {
            return;
        };
        let agent = match settled {
            Ok(agent) => agent,
            Err(error) => {
                eprintln!(
                    "crewdeck: the assistant setting could not be read: {}",
                    error.message
                );
                AgentKind::Devin
            }
        };
        let service_keys = Arc::clone(&handle.state::<AppState>().service_keys);
        let keys = Keys::new(service_keys);
        let seat = start_assistant_unless_quit(
            Arc::clone(&store),
            &data_dir,
            profiles.assistant_runtime(agent),
            profiles.crew_runtimes(),
            keys,
            async {
                let _ = quit_requested.await;
            },
        )
        .await;
        *handle.state::<SeatSlot>().0.lock().await = seat;
        follow_assistant_setting(handle, store, false);
    });
    app.manage(StartupTaskSlot(tokio::sync::Mutex::new(Some(
        StartupTask { quit, task },
    ))));
    Ok(())
}

fn current_startup_view(app: &AppHandle) -> StartupView {
    if app.try_state::<AppState>().is_some() {
        return StartupView::Ready;
    }
    let folder = app
        .try_state::<StartupConfig>()
        .map(|config| config.data_dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    StartupView::Busy { folder }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri commands receive application handles by value"
)]
#[tauri::command(rename = "startup")]
fn startup_command(app: AppHandle) -> StartupView {
    current_startup_view(&app)
}

#[tauri::command(rename = "retry_startup")]
async fn retry_startup_command(app: AppHandle) -> Result<StartupView, CommandError> {
    if app.try_state::<AppState>().is_some() {
        return Ok(StartupView::Ready);
    }
    let retry = app.state::<StartupRetrySlot>();
    let _guard = retry.0.lock().await;
    if app.try_state::<AppState>().is_some() {
        return Ok(StartupView::Ready);
    }
    let (data_dir, cache_dir) = {
        let config = app.state::<StartupConfig>();
        (config.data_dir.clone(), config.cache_dir.clone())
    };
    let lock_dir = data_dir.clone();
    let attempt = tokio::task::spawn_blocking(move || attempt_startup(&lock_dir))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?;
    match attempt {
        StartupAttempt::Busy { folder } => Ok(StartupView::Busy { folder }),
        StartupAttempt::Ready(lock) => {
            install_ready_state(&app, data_dir, cache_dir)
                .map_err(|error| command_error(&error))?;
            app.state::<StartupLockSlot>()
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(lock);
            Ok(StartupView::Ready)
        }
    }
}

fn save_window(app: &AppHandle) {
    let owns_data_folder = app
        .state::<StartupLockSlot>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some();
    if owns_data_folder {
        window::save(app, &app.state::<StartupConfig>().data_dir);
    }
}

fn end_work(app: &AppHandle) {
    save_window(app);
    if let Some(keeper) = app.try_state::<AwakeKeeper>() {
        keeper.stop();
    }
    if let Some(quit) = app.try_state::<AssistantQuit>() {
        quit.0.send_replace(true);
    }
    tauri::async_runtime::block_on(end_agents(app));
}

async fn end_agents<R: Runtime>(app: &AppHandle<R>) {
    if let Some(state) = app.try_state::<AppState>() {
        state.checks.stop().await;
        state.computers.stop().await;
    }
    if let Some(startups) = app.try_state::<StartupTaskSlot>()
        && let Some(startup) = startups.0.lock().await.take()
    {
        let _ = startup.quit.send(());
        if let Err(error) = startup.task.await {
            eprintln!("crewdeck: startup stopped with an error: {error}");
        }
    }
    if let Some(timers) = app.try_state::<TimerSlot>()
        && let Some(driver) = timers.0.lock().await.take()
        && let Err(error) = driver.shutdown().await
    {
        eprintln!("crewdeck: the timer driver stopped with an error: {error}");
    }
    if let Some(hooks) = app.try_state::<HookSlot>()
        && let Some(driver) = hooks.0.lock().await.take()
    {
        driver.shutdown().await;
    }
    if let Some(seats) = app.try_state::<SeatSlot>()
        && let Some(seat) = seats.0.lock().await.take()
    {
        seat.shutdown().await;
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.store.close().await;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    DataFolder(#[from] crewdeck_core::Error),
    #[error("{0}")]
    App(String),
}

pub fn app_context<R: Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> Result<(), StartupError> {
    let mut args = std::env::args().skip(1);
    let mut data_dir = None;
    while let Some(arg) = args.next() {
        if arg == "--data-dir" {
            let Some(dir) = args.next() else {
                return Err(StartupError::App(
                    "usage: crewdeck [--data-dir <DIR>] (--data-dir needs a value)".to_owned(),
                ));
            };
            data_dir = Some(PathBuf::from(dir));
        } else {
            return Err(StartupError::App(format!(
                "usage: crewdeck [--data-dir <DIR>] (unknown argument `{arg}`)"
            )));
        }
    }
    let data_dir = match (data_dir, crewdeck_core::default_data_dir()) {
        (Some(dir), _) => dir,
        (None, Some(dir)) => dir,
        (None, None) => {
            return Err(StartupError::App(
                "no application data folder is available on this system".to_owned(),
            ));
        }
    };
    let profiles = AgentProfiles::from_env().map_err(StartupError::App)?;
    if keys_stay_in_memory() {
        eprintln!("crewdeck: {KEYS_IN_MEMORY_NOTICE}");
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let cache = app.path().app_cache_dir()?;
            std::fs::create_dir_all(&cache)?;
            app.manage(StartupConfig {
                data_dir: data_dir.clone(),
                cache_dir: cache.clone(),
            });
            app.manage(StartupLockSlot::default());
            app.manage(StartupRetrySlot::default());
            app.manage(SeatSlot::default());
            app.manage(AssistantQuit(watch::Sender::new(false)));
            app.manage(TimerSlot::default());
            app.manage(HookSlot::default());
            app.manage(profiles);
            app.manage(window::WindowSlot::default());
            app.manage(window::FocusSlot::default());
            app.manage(attachments::DroppedPaths::default());
            #[cfg(not(any(target_os = "macos", windows)))]
            app.manage(attachments::Pastes::default());
            let handle = app.handle().clone();
            app.manage(Updates::new(
                updates::installed_target(app.handle()),
                move || {
                    end_work(&handle);
                    handle.cleanup_before_exit();
                },
            ));
            window::open(app.handle(), &data_dir)?;
            match attempt_startup(&data_dir)? {
                StartupAttempt::Busy { .. } => {}
                StartupAttempt::Ready(lock) => {
                    app.state::<StartupLockSlot>()
                        .0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .replace(lock);
                    install_ready_state(&app.handle().clone(), data_dir, cache)?;
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            startup_command,
            retry_startup_command,
            snapshot_command,
            first_start_command,
            conversation_command,
            submit_text_command,
            attachment_content_command,
            picture_support_command,
            clipboard_picture_command,
            dropped_files_command,
            answer_card_command,
            task_record_command,
            start_task_again_command,
            steer_task_command,
            moving::move_preview_command,
            moving::move_task_command,
            moving::moved_tasks_command,
            moving::open_moved_task_command,
            schedules_command,
            create_schedule_command,
            set_schedule_paused_command,
            delete_schedule_command,
            directions::directions_command,
            directions::add_direction_command,
            directions::update_direction_command,
            directions::delete_direction_command,
            project_checks::add_project_check_command,
            project_checks::set_check_minutes_command,
            project_checks::delete_project_check_command,
            project_checks::clean_check_folder_command,
            second_targets::set_second_target_command,
            second_targets::remove_second_target_command,
            code_hosts::code_hosts_command,
            code_hosts::save_code_host_command,
            code_hosts::remove_code_host_command,
            computers::computers_command,
            computers::computer_suggestions_command,
            computers::add_computer_command,
            computers::check_computer_command,
            computers::remove_computer_command,
            hooks::hooks_command,
            hooks::add_hook_command,
            hooks::set_hook_enabled_command,
            hooks::delete_hook_command,
            service_keys::service_keys_command,
            service_keys::add_service_key_command,
            service_keys::replace_service_key_command,
            service_keys::delete_service_key_command,
            merge_change::merge_review_command,
            merge_change::merge_files_command,
            merge_change::merge_file_diff_command,
            sharing::set_share_cards_command,
            sharing::card_sharing_command,
            sharing::creating_link_command,
            sharing::share_card_command,
            sharing::remove_card_link_command,
            settings_command,
            set_app_switch_command,
            set_assistant_agent_command,
            set_reviewer_agent_command,
            keyboard_command,
            set_key_bindings_command,
            mark_key_learned_command,
            mark_key_shown_command,
            remove_anthropic_key_command,
            add_project_command,
            remove_project_command,
            set_project_care_command,
            set_project_reviewer_model_command,
            set_project_builder_model_command,
            set_project_agent_command,
            set_project_worker_location_command,
            set_project_finish_mode_command,
            allow_and_remember_command,
            remember_command_command,
            forget_command_command,
            choose_project_folder_command,
            check_agents_command,
            check_agent_command,
            updates::update_view_command,
            updates::check_for_update_command,
            updates::install_update_command
        ])
        .build(app_context())
        .map_err(|error| StartupError::App(error.to_string()))?
        .run(|app, event| match event {
            tauri::RunEvent::WindowEvent { label, event, .. } if label == window::MAIN_WINDOW => {
                match event {
                    tauri::WindowEvent::Resized(_) => {
                        window::remember(app);
                        window::remember_once_settled(app);
                    }
                    tauri::WindowEvent::CloseRequested { .. } => window::remember(app),
                    tauri::WindowEvent::DragDrop(event) => attachments::file_drag(app, &event),
                    tauri::WindowEvent::Focused(focused) if cfg!(windows) => {
                        app.state::<window::FocusSlot>().record(focused);
                    }
                    _ => {}
                }
            }
            tauri::RunEvent::ExitRequested { api, .. } => {
                if !app.state::<Updates>().begin_quit() {
                    api.prevent_exit();
                }
            }
            tauri::RunEvent::Exit => {
                app.state::<Updates>().begin_quit();
                end_work(app);
            }
            _ => {}
        });
    Ok(())
}

#[cfg(test)]
#[path = "../tests/support/fake_agent.rs"]
mod fake_agent;

#[cfg(test)]
mod tests {
    use crewdeck_acp::Launch;
    use crewdeck_core::MemorySecretStore;

    use super::*;

    fn scripted(
        mut profile: AgentProfile,
        dir: &Path,
        model: &str,
        turns: &serde_json::Value,
    ) -> AgentProfile {
        let name = profile.agent.to_string();
        let script = dir.join(format!("{name}.json"));
        std::fs::write(
            &script,
            serde_json::json!({
                "initialize": {
                    "loadSession": true,
                    "close": true,
                    "authMethods": [],
                    "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
                },
                "sessionNew": {"sessionId":format!("{name}-session")},
                "configOptions": [{
                    "id":"model",
                    "name":"Model",
                    "type":"select",
                    "currentValue":model,
                    "options":[{"value":model,"name":model}]
                }],
                "turns": turns
            })
            .to_string(),
        )
        .unwrap();
        profile.launch = Launch::new(fake_agent::fake_agent_path());
        profile.launch.args = vec![
            "--script".to_owned(),
            script.to_string_lossy().into_owned(),
            "--log".to_owned(),
            dir.join(format!("{name}.jsonl"))
                .to_string_lossy()
                .into_owned(),
        ];
        profile
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_during_an_assistant_change_does_not_start_the_old_assistant_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let project = store
            .writer()
            .create_project("demo", dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
        let started = dir.path().join("devin.jsonl");
        let profiles = AgentProfiles {
            devin_assistant: scripted(
                AgentProfile::devin(),
                dir.path(),
                "swe-2-1-medium",
                &serde_json::json!([{
                    "steps":[{"type":"sleepMs","ms":120_000}],
                    "response":{"stopReason":"end_turn","usage":null}
                }]),
            ),
            claude_assistant: scripted(
                AgentProfile::claude(),
                dir.path(),
                "sonnet",
                &serde_json::json!([]),
            ),
            claude_program: fake_agent::fake_agent_path(),
            crew: Vec::new(),
        };
        let seat = start_assistant(
            Arc::clone(&store),
            &dir.path().join("data"),
            profiles.assistant_runtime(AgentKind::Devin),
            profiles.crew_runtimes(),
        )
        .await;
        assert_eq!(seat.down_reason(), None);
        crewdeck_core::submit_text(
            &store,
            SubmitText {
                project_id: project.id,
                text: "work for a long time".to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            while !std::fs::read_to_string(&started)
                .unwrap()
                .contains("work for a long time")
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the turn starts");
        crewdeck_core::set_assistant_agent(&store, AgentKind::Claude)
            .await
            .unwrap();

        let (quit, quitting) = watch::channel(false);
        let mut slot = Some(seat);
        let quit_soon = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            quit.send(true).unwrap();
        };
        let (followed, ()) = tokio::join!(
            follow_in_slot(&mut slot, &store, &profiles, quitting, true),
            quit_soon
        );
        followed.unwrap();
        let seat = slot.take().unwrap();
        assert!(seat.is_down());
        seat.shutdown().await;
        store.close().await;
    }

    async fn app_with_a_waiting_crewmate(dir: &Path) -> tauri::App<tauri::test::MockRuntime> {
        let repo = dir.join("repo");
        let crew_dir = dir.join("crew");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&crew_dir).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["commit", "--allow-empty", "-m", "start"]);
        let done = serde_json::json!({"stopReason":"end_turn","usage":null});
        let assistant = scripted(
            AgentProfile::devin(),
            dir,
            "swe-2-1-medium",
            &serde_json::json!([{
                "steps":[
                    {"type":"mcpCall","tool":"create_task","arguments":{
                        "title":"Add hello.txt",
                        "brief":"add hello.txt to the repository"
                    },"saveAs":"created"},
                    {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                        "taskId":"{{created.task.id}}",
                        "prompt":"create hello.txt"
                    }}
                ],
                "response":done
            }]),
        );
        let crew = scripted(
            AgentProfile::devin(),
            &crew_dir,
            "swe-2",
            &serde_json::json!([{
                "steps":[{
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "title":"touch gate.txt",
                        "kind":"execute",
                        "rawInput":{"command":"touch gate.txt"}
                    },
                    "options":[
                        {"optionId":"allow_once","name":"allow_once","kind":"allow_once"},
                        {"optionId":"reject_once","name":"reject_once","kind":"reject_once"}
                    ]
                }],
                "response":done
            }]),
        );
        let profiles = AgentProfiles {
            claude_assistant: assistant.clone(),
            devin_assistant: assistant,
            claude_program: fake_agent::fake_agent_path(),
            crew: vec![crew],
        };
        let state = AppState::open_with_parts(
            &dir.join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            HashMap::new(),
            dir.to_path_buf(),
        )
        .unwrap();
        let project = crewdeck_core::ensure_project(&state.store, &repo)
            .await
            .unwrap();
        let start = async || {
            start_assistant(
                Arc::clone(&state.store),
                &dir.join("data"),
                profiles.assistant_runtime(AgentKind::Devin),
                profiles.crew_runtimes(),
            )
            .await
        };
        let seat = start().await;
        crewdeck_core::submit_text(
            &state.store,
            SubmitText {
                project_id: project.id,
                text: "add hello.txt".to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
        permission_card(&state.store).await;
        seat.shutdown().await;
        let seat = start().await;
        assert_eq!(seat.recovered().len(), 1);
        permission_card(&state.store).await;

        let app = tauri::test::mock_app();
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        app.manage(TimerSlot(tokio::sync::Mutex::new(Some(start_timers(
            Arc::clone(&state.store),
        )))));
        app.manage(state);
        app
    }

    async fn permission_card(store: &Store) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while store.reader().unwrap().open_cards().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the crewmate asks for permission");
    }

    #[test]
    fn a_quit_after_a_recovery_fits_the_main_thread_stack_of_windows() {
        const WINDOWS_MAIN_STACK: usize = 1024 * 1024;

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::async_runtime::block_on(app_with_a_waiting_crewmate(dir.path()));
        let handle = app.handle().clone();
        std::thread::Builder::new()
            .stack_size(WINDOWS_MAIN_STACK / 4 * 3)
            .spawn(move || tauri::async_runtime::block_on(end_agents(&handle)))
            .unwrap()
            .join()
            .unwrap();
        assert!(app.state::<SeatSlot>().0.try_lock().unwrap().is_none());
    }

    async fn install_claude_then_add_a_project(is_repo: bool) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        if is_repo {
            let init = std::process::Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&folder)
                .output()
                .unwrap();
            assert!(init.status.success());
        }
        let fake_agent = fake_agent::fake_agent_path();
        let mut devin_assistant = AgentProfile::devin();
        devin_assistant.launch = Launch::new(dir.path().join("no-devin"));
        let claude_assistant = scripted(
            AgentProfile::claude(),
            dir.path(),
            "sonnet",
            &serde_json::json!([]),
        );
        let claude_program = dir
            .path()
            .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        let profiles = AgentProfiles {
            devin_assistant,
            claude_assistant,
            claude_program: claude_program.clone(),
            crew: Vec::new(),
        };
        let state = AppState::open_with_parts(
            &dir.path().join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            HashMap::new(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        let store = Arc::clone(&state.store);
        let agent = crewdeck_core::settle_assistant_agent(&store, &profiles)
            .await
            .unwrap();
        let seat = start_assistant(
            Arc::clone(&store),
            &dir.path().join("data"),
            profiles.assistant_runtime(agent),
            profiles.crew_runtimes(),
        )
        .await;
        assert_eq!(seat.agent(), AgentKind::Devin);
        assert!(seat.is_down());

        let app = tauri::test::mock_app();
        app.manage(state);
        app.manage(profiles);
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        app.manage(AssistantQuit(watch::channel(false).0));
        std::fs::copy(&fake_agent, &claude_program).unwrap();
        let added = add_project_command(
            app.handle().clone(),
            app.state(),
            app.state(),
            AddProject {
                path: folder.to_string_lossy().into_owned(),
            },
        )
        .await;
        assert_eq!(added.is_ok(), is_repo);

        let seats = app.state::<SeatSlot>();
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if seats
                    .0
                    .lock()
                    .await
                    .as_ref()
                    .is_some_and(|seat| seat.agent() == AgentKind::Claude && !seat.is_down())
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the assistant runs on Claude without a restart");
        let seat = seats.0.lock().await.take().unwrap();
        seat.shutdown().await;
        store.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adding_a_project_starts_the_assistant_it_settled_on() {
        install_claude_then_add_a_project(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_project_still_starts_the_assistant_it_settled_on() {
        install_claude_then_add_a_project(false).await;
    }

    async fn quit_while_agents_hang<F>(
        agents: usize,
        command: impl FnOnce(AppHandle<tauri::test::MockRuntime>) -> F,
    ) where
        F: Future<Output = Result<(), CommandError>> + Send + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let hanging = |agent: AgentKind| {
            let profile = scripted(
                AgentProfile::for_agent(agent),
                dir.path(),
                "sonnet",
                &serde_json::json!([]),
            );
            let script = dir.path().join(format!("{agent}.json"));
            let mut hanging: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&script).unwrap()).unwrap();
            hanging["initialize"]["sleepMs"] = serde_json::json!(600_000);
            std::fs::write(&script, hanging.to_string()).unwrap();
            profile
        };
        let crew = AgentKind::ALL.into_iter().map(hanging).collect::<Vec<_>>();
        let state = AppState::open_with_parts(
            &dir.path().join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            crew.iter()
                .map(|profile| (profile.agent, profile.clone()))
                .collect(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        state
            .store
            .writer()
            .create_project("demo", dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        app.manage(state);
        app.manage(AgentProfiles {
            devin_assistant: crew[0].clone(),
            claude_assistant: crew[0].clone(),
            claude_program: fake_agent::fake_agent_path(),
            crew,
        });
        app.manage(SeatSlot::default());
        app.manage(AssistantQuit(watch::channel(false).0));
        let command = tokio::spawn(command(handle.clone()));
        let pids = || {
            AgentKind::ALL
                .into_iter()
                .filter_map(|agent| {
                    std::fs::read_to_string(dir.path().join(format!("{agent}.jsonl"))).ok()
                })
                .flat_map(|log| {
                    log.lines()
                        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                        .filter_map(|line| line["pid"].as_u64())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        tokio::time::timeout(Duration::from_secs(60), async {
            while pids().len() < agents {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the checks start their agents");

        let state = handle.state::<AppState>();
        tokio::time::timeout(Duration::from_secs(10), state.checks.stop())
            .await
            .expect("the quit does not wait for the checks");

        tokio::time::timeout(Duration::from_secs(10), async {
            while pids().into_iter().any(process_running) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a check left its agent running");
        assert_eq!(pids().len(), agents);
        assert_eq!(
            command.await.unwrap().unwrap_err().message,
            "crewdeck is quitting"
        );
        state.store.close().await;
    }

    fn process_running(pid: u64) -> bool {
        let pid = pid.to_string();
        if cfg!(windows) {
            let output = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).contains(&pid)
        } else {
            let output = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&output.stdout);
            !stat.trim().is_empty() && !stat.trim().starts_with('Z')
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_ends_every_hung_settings_check() {
        quit_while_agents_hang(3, async |app| {
            check_agents_command(app.clone(), app.state(), app.state())
                .await
                .map(|_| ())
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_ends_a_hung_first_start_check() {
        quit_while_agents_hang(1, async |app| {
            check_agent_command(app.clone(), app.state(), app.state(), AgentKind::Claude)
                .await
                .map(|_| ())
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_ends_a_hung_picture_check() {
        quit_while_agents_hang(1, async |app| {
            let state = app.state::<AppState>();
            let project = state.store.reader().unwrap().projects().unwrap()[0].id;
            picture_support_command(app.clone(), state, project)
                .await
                .map(|_| ())
        })
        .await;
    }

    fn git(folder: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
            .args(["-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn partial_clone_with_a_missing_file(dir: &Path, base: &str) -> PathBuf {
        let source = dir.join("source");
        std::fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        std::fs::write(source.join("here.txt"), "here\n").unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "first"]);
        git(&source, &["switch", "-q", "-c", "next"]);
        std::fs::write(source.join("missing.txt"), "missing\n").unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "second"]);
        git(&source, &["switch", "-q", "main"]);
        git(dir, &["clone", "-q", "--bare", "source", "origin.git"]);
        for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
            git(&dir.join("origin.git"), &["config", key, "true"]);
        }
        let options = ["clone", "-q", "--no-local", "--filter=blob:none"];
        git(dir, &[&options[..], &["origin.git", "project"]].concat());
        let repo = dir.join("project");
        git(&repo, &["config", "core.autocrlf", "false"]);
        git(&repo, &["branch", "-q", base, "origin/next"]);
        repo
    }

    fn lasting_turn(steps: &[serde_json::Value]) -> serde_json::Value {
        let sleep = serde_json::json!({"type":"sleepMs","ms":600_000});
        let steps = [steps, &[sleep]].concat();
        serde_json::json!([{
            "steps": steps,
            "response": {"stopReason":"end_turn","usage":null}
        }])
    }

    async fn seat_with_scripts(
        store: &Arc<Store>,
        dir: &Path,
        run: &str,
        assistant: &serde_json::Value,
    ) -> AssistantSeat {
        let agent = |name: &str, turns| {
            let folder = dir.join(run).join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let profile = scripted(AgentProfile::devin(), &folder, "swe-2-1-medium", turns);
            let script = folder.join("devin.json");
            let written = std::fs::read_to_string(&script).unwrap();
            std::fs::write(&script, written.replace("devin-session", run)).unwrap();
            profile
        };
        let profiles = AgentProfiles {
            devin_assistant: agent("assistant", assistant),
            claude_assistant: AgentProfile::claude(),
            claude_program: fake_agent::fake_agent_path(),
            crew: vec![agent("crew", &lasting_turn(&[]))],
        };
        let seat = start_assistant(
            Arc::clone(store),
            &dir.join("data"),
            profiles.assistant_runtime(AgentKind::Devin),
            profiles.crew_runtimes(),
        )
        .await;
        assert_eq!(seat.down_reason(), None);
        seat
    }

    async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !check() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    }

    fn working(store: &Store, task: TaskId) -> bool {
        let sessions = store.reader().unwrap().sessions(task).unwrap();
        sessions
            .iter()
            .any(|session| session.state == crewdeck_types::SessionState::Active)
    }

    async fn install_an_update_during_a_file_fetch(base: &str) {
        let dir = tempfile::tempdir().unwrap();
        let repo = partial_clone_with_a_missing_file(dir.path(), base);
        let origin = git(&repo, &["config", "remote.origin.url"]);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("git://{}/project.git", listener.local_addr().unwrap());
        git(&repo, &["config", "remote.origin.url", &silent]);
        let database = dir.path().join("crewdeck.db");
        let state = AppState::open_with_parts(
            &database,
            Arc::new(MemorySecretStore::default()),
            HashMap::new(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        let store = Arc::clone(&state.store);
        let project = store
            .writer()
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        let start = |title: &str, base: &str| {
            [
                serde_json::json!({"type":"mcpCall","tool":"create_task","saveAs":title,
                    "arguments":{"title":title,"brief":title}}),
                serde_json::json!({"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                    "taskId":format!("{{{{{title}.task.id}}}}"),"prompt":title,"base":base}}),
            ]
        };
        let steps = [start("working", "main"), start("fetching", base)].concat();
        let seat = seat_with_scripts(&store, dir.path(), "before", &lasting_turn(&steps)).await;
        crewdeck_core::submit_text(
            &store,
            SubmitText {
                project_id: project.id,
                text: "do both".to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
        let accepted = tokio::task::spawn_blocking(move || listener.accept());
        let (mut fetch, _) = tokio::time::timeout(Duration::from_secs(60), accepted)
            .await
            .expect("the file fetch starts")
            .unwrap()
            .unwrap();
        let tasks = store.reader().unwrap().tasks(project.id).unwrap();
        let task = |title: &str| tasks.iter().find(|task| task.title == title).unwrap().id;
        let (working_task, fetching_task) = (task("working"), task("fetching"));
        assert!(working(&store, working_task));
        assert!(!working(&store, fetching_task));

        let app = tauri::test::mock_app();
        app.manage(state);
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        tokio::time::timeout(Duration::from_secs(30), end_agents(app.handle()))
            .await
            .expect("the update does not wait for the file fetch");

        if cfg!(unix) {
            fetch
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            std::io::copy(&mut fetch, &mut std::io::sink()).expect("the file fetch ended");
        }
        drop(fetch);
        let new_folder = dir
            .path()
            .join("data/worktrees")
            .join(fetching_task.to_string());
        wait_until("the stopped task folder is gone", || !new_folder.exists()).await;
        drop(app);
        drop(store);

        git(&repo, &["config", "remote.origin.url", &origin]);
        let store = Arc::new(Store::open(&database).unwrap());
        let again = [start("fetching", base)[1].clone()];
        let mut again = lasting_turn(&again);
        again[0]["steps"][0]["arguments"]["taskId"] = serde_json::json!(fetching_task);
        let seat = seat_with_scripts(&store, dir.path(), "after", &again).await;

        let crew_log = dir.path().join("after/crew/devin.jsonl");
        wait_until("the working task goes on", || {
            let log = std::fs::read_to_string(&crew_log).unwrap_or_default();
            log.contains("\"session/load\"") && working(&store, working_task)
        })
        .await;
        wait_until("the waiting task starts", || working(&store, fetching_task)).await;
        assert_eq!(
            std::fs::read_to_string(new_folder.join("missing.txt")).unwrap(),
            "missing\n"
        );
        seat.shutdown().await;
        store.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn installing_an_update_ends_a_file_fetch_and_the_tasks_go_on_after_the_restart() {
        install_an_update_during_a_file_fetch("next").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn installing_an_update_ends_a_fetch_for_another_tasks_branch() {
        install_an_update_during_a_file_fetch(&format!("crewdeck/task/{}", TaskId::new())).await;
    }
}
