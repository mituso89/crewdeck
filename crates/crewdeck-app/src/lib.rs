mod secrets;

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{
    AcpRuntime, AgentProfile, ApiKey, CheckRequest, Credentials, Error as AcpError, SignInState,
};
use crewdeck_core::{DataDirLock, command_error, read};
use crewdeck_store::{Error as StoreError, Reader, Store, Writer};
use crewdeck_types::{
    AddProject, AgentKind, AgentModelOption, AgentStatus, AgentStatusView, AnswerCard, Card,
    CardShape, ClaudeSignIn, CommandError, DecisionOption, InboxMessage, KeyState, RemoveProject,
    SetAgentModel, SettingsView, Snapshot, StoreChanged, SubmitText, TaskId, TaskState,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

pub use secrets::{MemorySecretStore, OsSecretStore, SecretError, SecretStore};

const DEMO_ARRIVAL_DELAY: Duration = Duration::from_secs(12);
const AGENT_CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const ANTHROPIC_KEY_DETAIL: &str = "Add an Anthropic API key below.";
const ANTHROPIC_KEY_REJECTED_DETAIL: &str = "The saved Anthropic API key was not accepted.";
const UNKNOWN_SIGN_IN_DETAIL: &str = "Unknown - open a session to check";

pub struct AppState {
    pub store: Arc<Store>,
    pub secrets: Arc<dyn SecretStore>,
    pub agent_profiles: HashMap<AgentKind, AgentProfile>,
    pub check_root: PathBuf,
}

impl AppState {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let check_root = path.parent().unwrap_or_else(|| Path::new("."));
        Self::open_with_parts(
            path,
            Arc::new(OsSecretStore),
            default_agent_profiles(),
            check_root.to_path_buf(),
        )
    }

    pub fn open_with_parts(
        path: &Path,
        secrets: Arc<dyn SecretStore>,
        agent_profiles: HashMap<AgentKind, AgentProfile>,
        check_root: PathBuf,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            store: Arc::new(Store::open(path)?),
            secrets,
            agent_profiles,
            check_root,
        })
    }

    pub async fn demo(dir: &Path) -> Result<(Self, TaskId), StoreError> {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        std::fs::create_dir_all(dir)?;
        let state = Self::open_with_parts(
            &dir.join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            default_agent_profiles(),
            dir.to_path_buf(),
        )?;
        let arrival_task = seed_demo(&state.store.writer()).await?;
        Ok((state, arrival_task))
    }
}

fn default_agent_profiles() -> HashMap<AgentKind, AgentProfile> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| (agent, AgentProfile::for_agent(agent)))
        .collect()
}

pub use crewdeck_core::{MateSeat, demo_first_mate, start_first_mate};

pub async fn snapshot(state: &AppState) -> Result<Snapshot, CommandError> {
    crewdeck_core::snapshot(&state.store).await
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

async fn anthropic_key(state: &AppState) -> Result<Option<ApiKey>, String> {
    let secrets = Arc::clone(&state.secrets);
    tokio::task::spawn_blocking(move || secrets.get())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

pub async fn settings(state: &AppState) -> Result<SettingsView, CommandError> {
    let (stored, projects) = read(&state.store, |reader| {
        Ok((reader.settings()?, reader.projects()?))
    })
    .await?;
    let anthropic_key = match stored.claude_sign_in {
        ClaudeSignIn::Subscription => None,
        ClaudeSignIn::ApiKey => Some(match anthropic_key(state).await {
            Ok(Some(_)) => KeyState::Saved,
            Ok(None) => KeyState::Missing,
            Err(_) => KeyState::Unavailable,
        }),
    };
    Ok(SettingsView {
        claude_sign_in: stored.claude_sign_in,
        anthropic_key,
        agent_models: stored.agent_models,
        projects,
    })
}

pub async fn set_claude_sign_in(
    state: &AppState,
    sign_in: ClaudeSignIn,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_claude_sign_in(sign_in)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn set_agent_model(
    state: &AppState,
    input: SetAgentModel,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_agent_model(input.agent, input.model)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

pub async fn save_anthropic_key(
    state: &AppState,
    key: String,
) -> Result<SettingsView, CommandError> {
    let key = key.trim().to_owned();
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return Err(CommandError {
            message: "the Anthropic API key must not be empty or contain whitespace".to_owned(),
        });
    }
    let secrets = Arc::clone(&state.secrets);
    let scrub = key.clone();
    tokio::task::spawn_blocking(move || secrets.set(&key))
        .await
        .map_err(|error| CommandError {
            message: error.to_string(),
        })?
        .map_err(|error| CommandError {
            message: error.to_string().replace(&scrub, "[redacted]"),
        })?;
    settings(state).await
}

pub async fn remove_anthropic_key(state: &AppState) -> Result<SettingsView, CommandError> {
    let secrets = Arc::clone(&state.secrets);
    tokio::task::spawn_blocking(move || secrets.delete())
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
    state
        .store
        .writer()
        .remove_project(input.project_id)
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
    }
}

fn failed_views(detail: &str) -> Vec<AgentStatusView> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| {
            status_view(
                agent,
                AgentStatus::CheckFailed,
                Some(detail.to_owned()),
                Vec::new(),
                None,
            )
        })
        .collect()
}

fn not_installed_detail(agent: AgentKind, program: &Path) -> String {
    let program = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| agent.as_str().to_owned());
    let program = program.strip_suffix(".cmd").unwrap_or(&program).to_owned();
    if program == "npx" {
        "npx (Node.js) is not on PATH".to_owned()
    } else {
        format!("{program} is not on PATH")
    }
}

async fn check_one_agent(
    state: &AppState,
    claude_sign_in: ClaudeSignIn,
    agent: AgentKind,
) -> AgentStatusView {
    let api_key_mode = agent == AgentKind::Claude && claude_sign_in == ClaudeSignIn::ApiKey;
    let credentials = if api_key_mode {
        match anthropic_key(state).await {
            Ok(Some(key)) => Credentials::AnthropicApiKey(key),
            Ok(None) => {
                return status_view(
                    agent,
                    AgentStatus::NeedsSignIn,
                    Some(ANTHROPIC_KEY_DETAIL.to_owned()),
                    Vec::new(),
                    None,
                );
            }
            Err(error) => {
                return status_view(
                    agent,
                    AgentStatus::CheckFailed,
                    Some(one_line(&error)),
                    Vec::new(),
                    None,
                );
            }
        }
    } else {
        Credentials::AgentLogin
    };
    let Some(profile) = state.agent_profiles.get(&agent).cloned() else {
        return status_view(
            agent,
            AgentStatus::CheckFailed,
            Some(format!("no launch profile is configured for {agent}")),
            Vec::new(),
            None,
        );
    };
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
    let runtime = AcpRuntime::new(profile);
    let request = CheckRequest {
        cwd,
        state_dir,
        credentials,
    };
    let checked = tokio::time::timeout(AGENT_CHECK_TIMEOUT, runtime.check(request)).await;
    match checked {
        Err(_) => status_view(
            agent,
            AgentStatus::CheckFailed,
            Some("the check timed out".to_owned()),
            Vec::new(),
            None,
        ),
        Ok(Ok(report)) => {
            let models = report
                .models
                .into_iter()
                .map(|model| AgentModelOption {
                    id: model.id,
                    name: model.name,
                    description: model.description,
                })
                .collect();
            if report.signed_in == SignInState::Unconfirmed {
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
            if api_key_mode {
                status_view(
                    agent,
                    AgentStatus::NeedsSignIn,
                    Some(ANTHROPIC_KEY_REJECTED_DETAIL.to_owned()),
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
        Ok(Err(AcpError::NotInstalled { program, .. })) => status_view(
            agent,
            AgentStatus::NotInstalled,
            Some(not_installed_detail(agent, &program)),
            Vec::new(),
            None,
        ),
        Ok(Err(error)) => status_view(
            agent,
            AgentStatus::CheckFailed,
            Some(one_line(&error.to_string())),
            Vec::new(),
            None,
        ),
    }
}

pub async fn check_agents(state: &AppState) -> Vec<AgentStatusView> {
    let claude_sign_in = match read(&state.store, |reader| reader.settings()).await {
        Ok(stored) => stored.claude_sign_in,
        Err(error) => return failed_views(&one_line(&error.message)),
    };
    let (devin, claude, codex) = tokio::join!(
        check_one_agent(state, claude_sign_in, AgentKind::Devin),
        check_one_agent(state, claude_sign_in, AgentKind::Claude),
        check_one_agent(state, claude_sign_in, AgentKind::Codex),
    );
    vec![devin, claude, codex]
}

pub async fn seed_demo(writer: &Writer) -> Result<TaskId, StoreError> {
    let project = writer.create_project("crewdeck", "~/work/crewdeck").await?;

    let mut waiting = Vec::new();
    for (title, brief) in [
        (
            "Merge the message inbox",
            "Finish the inbox work and bring the pull request home.",
        ),
        (
            "Check the tool server",
            "The tool server needed a full check pass before release.",
        ),
    ] {
        let task = writer.create_task(project.id, title, brief).await?;
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await?;
        writer
            .transition_task(task.id, TaskState::Waiting, None)
            .await?;
        waiting.push(task);
    }
    let mut running = Vec::new();
    for (title, brief) in [
        (
            "Add the project switcher",
            "One menu to jump between projects.",
        ),
        ("Speed up the task list", "The task list redraws too often."),
        (
            "Write the Windows install notes",
            "Short notes for the Windows build.",
        ),
    ] {
        let task = writer.create_task(project.id, title, brief).await?;
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await?;
        running.push(task);
    }
    for (title, brief) in [
        ("Draft the settings page", "The first settings page."),
        (
            "Rename the export command",
            "The export command needs a clearer name.",
        ),
    ] {
        writer.create_task(project.id, title, brief).await?;
    }
    let done = writer
        .create_task(project.id, "Set up the card deck", "The first card deck.")
        .await?;
    writer
        .transition_task(done.id, TaskState::Running, None)
        .await?;
    writer
        .transition_task(done.id, TaskState::Done, None)
        .await?;

    writer
        .emit_card(
            waiting[0].id,
            "Merge the message inbox?",
            "<p>All three checks pass. The review found nothing blocking.</p><p class=\"faint\">Messages now survive a restart and timers fire after the app was closed.</p>",
            CardShape::Decision {
                options: vec![
                    DecisionOption {
                        id: "merge".to_owned(),
                        label: "Merge".to_owned(),
                        recommended: true,
                    },
                    DecisionOption {
                        id: "show-pr".to_owned(),
                        label: "Show the PR".to_owned(),
                        recommended: false,
                    },
                    DecisionOption {
                        id: "not-now".to_owned(),
                        label: "Not now".to_owned(),
                        recommended: false,
                    },
                ],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await?;
    writer
        .emit_card(
            waiting[1].id,
            "Checks passed on the tool server",
            "<p>Every check is green. The server is ready for the next step.</p>",
            CardShape::Note,
        )
        .await?;
    Ok(running[0].id)
}

pub async fn demo_arrival(store: &Arc<Store>, task_id: TaskId) -> Result<i64, CommandError> {
    let writer = store.writer();
    writer
        .transition_task(task_id, TaskState::Waiting, None)
        .await
        .map_err(|error| command_error(&error))?;
    writer
        .emit_card(
            task_id,
            "Show counts in the project switcher?",
            "<p>The switcher can show open work counts next to each project name.</p>",
            CardShape::Decision {
                options: vec![
                    DecisionOption {
                        id: "show-counts".to_owned(),
                        label: "Show counts".to_owned(),
                        recommended: true,
                    },
                    DecisionOption {
                        id: "keep-plain".to_owned(),
                        label: "Keep it plain".to_owned(),
                        recommended: false,
                    },
                ],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .map_err(|error| command_error(&error))?;
    read(store, Reader::last_seq).await
}

fn emit_changed(app: &AppHandle, last_seq: i64) {
    if let Err(error) = app.emit("store-changed", StoreChanged { last_seq }) {
        eprintln!("failed to emit store-changed: {error}");
    }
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
struct SeatSlot(tokio::sync::Mutex<Option<MateSeat>>);

#[tauri::command(rename = "snapshot")]
async fn snapshot_command(state: tauri::State<'_, AppState>) -> Result<Snapshot, CommandError> {
    snapshot(&state).await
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

#[tauri::command(rename = "settings")]
async fn settings_command(state: tauri::State<'_, AppState>) -> Result<SettingsView, CommandError> {
    settings(&state).await
}

#[tauri::command(rename = "set_claude_sign_in")]
async fn set_claude_sign_in_command(
    state: tauri::State<'_, AppState>,
    sign_in: ClaudeSignIn,
) -> Result<SettingsView, CommandError> {
    set_claude_sign_in(&state, sign_in).await
}

#[tauri::command(rename = "set_agent_model")]
async fn set_agent_model_command(
    state: tauri::State<'_, AppState>,
    input: SetAgentModel,
) -> Result<SettingsView, CommandError> {
    set_agent_model(&state, input).await
}

#[tauri::command(rename = "save_anthropic_key")]
async fn save_anthropic_key_command(
    state: tauri::State<'_, AppState>,
    key: String,
) -> Result<SettingsView, CommandError> {
    save_anthropic_key(&state, key).await
}

#[tauri::command(rename = "remove_anthropic_key")]
async fn remove_anthropic_key_command(
    state: tauri::State<'_, AppState>,
) -> Result<SettingsView, CommandError> {
    remove_anthropic_key(&state).await
}

#[tauri::command(rename = "add_project")]
async fn add_project_command(
    state: tauri::State<'_, AppState>,
    input: AddProject,
) -> Result<SettingsView, CommandError> {
    add_project(&state, input).await
}

#[tauri::command(rename = "remove_project")]
async fn remove_project_command(
    state: tauri::State<'_, AppState>,
    input: RemoveProject,
) -> Result<SettingsView, CommandError> {
    remove_project(&state, input).await
}

#[tauri::command(rename = "choose_project_folder")]
async fn choose_project_folder_command(app: AppHandle) -> Result<Option<String>, CommandError> {
    choose_project_folder(app).await
}

#[tauri::command(rename = "check_agents")]
async fn check_agents_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<AgentStatusView>, CommandError> {
    let views = check_agents(&state).await;
    let store = Arc::clone(&state.store);
    tauri::async_runtime::spawn(async move {
        let seats = app.state::<SeatSlot>();
        let mut slot = seats.0.lock().await;
        if let Some(seat) = slot.take() {
            *slot = Some(
                seat.retry_if_down(store, AcpRuntime::devin(), AcpRuntime::devin())
                    .await,
            );
        }
    });
    Ok(views)
}

pub fn lock_data_folder(dir: &Path) -> Result<DataDirLock, crewdeck_core::Error> {
    std::fs::create_dir_all(dir)?;
    DataDirLock::acquire_within(dir, crewdeck_core::LOCK_WAIT)
}

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    DataFolder(#[from] crewdeck_core::Error),
    #[error("{0}")]
    App(String),
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> Result<(), StartupError> {
    let demo = std::env::args().any(|arg| arg == "--demo");
    let data_dir = match (demo, crewdeck_core::default_data_dir()) {
        (true, _) => None,
        (false, Some(dir)) => Some(dir),
        (false, None) => {
            return Err(StartupError::App(
                "no application data folder is available on this system".to_owned(),
            ));
        }
    };
    let data_lock = data_dir.as_deref().map(lock_data_folder).transpose()?;
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let (state, arrival_task) = match &data_dir {
                None => {
                    let dir = app.path().app_cache_dir()?.join("demo");
                    let (state, arrival_task) =
                        tauri::async_runtime::block_on(AppState::demo(&dir))
                            .map_err(std::io::Error::other)?;
                    eprintln!("crewdeck: demo mode, seeded store in {}", dir.display());
                    (state, Some(arrival_task))
                }
                Some(dir) => {
                    let cache = app.path().app_cache_dir()?;
                    std::fs::create_dir_all(&cache)?;
                    (
                        AppState::open_with_parts(
                            &dir.join(crewdeck_core::DB_FILE),
                            Arc::new(OsSecretStore),
                            default_agent_profiles(),
                            cache,
                        )?,
                        None,
                    )
                }
            };
            app.manage(state);
            app.manage(SeatSlot::default());
            let handle = app.handle().clone();
            let store = Arc::clone(&app.state::<AppState>().store);
            forward_store_changes(handle.clone(), Arc::clone(&store));
            match data_dir {
                None => {
                    tauri::async_runtime::spawn(async move {
                        *handle.state::<SeatSlot>().0.lock().await = Some(demo_first_mate(store));
                    });
                }
                Some(dir) => {
                    tauri::async_runtime::spawn(async move {
                        let seat =
                            start_first_mate(store, &dir, AcpRuntime::devin(), AcpRuntime::devin())
                                .await;
                        *handle.state::<SeatSlot>().0.lock().await = Some(seat);
                    });
                }
            }
            if let Some(task_id) = arrival_task {
                let handle = app.handle().clone();
                let store = Arc::clone(&app.state::<AppState>().store);
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(DEMO_ARRIVAL_DELAY).await;
                    match demo_arrival(&store, task_id).await {
                        Ok(last_seq) => {
                            eprintln!("crewdeck: demo arrival emitted store-changed");
                            emit_changed(&handle, last_seq);
                        }
                        Err(error) => eprintln!("demo arrival failed: {}", error.message),
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            snapshot_command,
            submit_text_command,
            answer_card_command,
            settings_command,
            set_claude_sign_in_command,
            set_agent_model_command,
            save_anthropic_key_command,
            remove_anthropic_key_command,
            add_project_command,
            remove_project_command,
            choose_project_folder_command,
            check_agents_command
        ])
        .build(tauri::generate_context!())
        .map_err(|error| StartupError::App(error.to_string()))?
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                tauri::async_runtime::block_on(async {
                    if let Some(seat) = app.state::<SeatSlot>().0.lock().await.take() {
                        seat.shutdown().await;
                    }
                    app.state::<AppState>().store.close().await;
                });
            }
        });
    drop(data_lock);
    Ok(())
}
