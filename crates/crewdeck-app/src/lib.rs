mod attachments;
mod computers;
mod moving;
mod notices;
mod runs_on;
mod updates;
mod window;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crewdeck_acp::AgentProfile;
use crewdeck_core::{
    AgentProfiles, AwakeKeeper, Computers, Core, CoreParts, DataDirLock, DoorKeeper, HookDriver,
    Host, KEYS_IN_MEMORY_NOTICE, RemoteAccess, SecretStore, SshSetup, SystemAwake, WorkHere,
    command_error, inside_wsl, read, system_secret_store, watch_work,
};
use crewdeck_store::{Error as StoreError, Reader, Store};
use crewdeck_types::{
    AgentKind, ClipboardPicture, CommandError, CoreAnswer, CoreCommand, DeviceId, DroppedFiles,
    KeyboardView, Keys, NotificationProblem, NotificationsChanged, SetKeyBindings, StartupView,
    StoreChanged, UpdateView, keys_stay_in_memory,
};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::watch;

pub use attachments::{checked_picture, read_dropped};
pub use computers::{
    add_computer, check_computer, computer_suggestions, computers, remove_computer,
    request_on_computer, update_computer,
};
pub use moving::{keep_moving_task, look_at_move, move_to_computer};
pub use notices::{
    CardWatch, Notice, NoticeError, NoticeService, Notices, OtherCardWatch, SystemNotices,
    WslNotices, notices_for, system_notices,
};
pub use updates::{
    ReadyUpdate, Updates, check_for_update, download_update, start_update, update_view,
};

type FollowAssistant = Box<dyn Fn(bool) + Send + Sync>;
type UpdateApp = Box<dyn Fn(bool) -> Option<UpdateView> + Send + Sync>;

struct AppHost {
    notices: Arc<Notices>,
    follow_assistant: FollowAssistant,
    update: UpdateApp,
}

impl Host for AppHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        self.notices.problem()
    }

    fn follow_assistant_setting(&self, retry_if_down: bool) {
        (self.follow_assistant)(retry_if_down);
    }

    fn update(&self, start: bool) -> Option<UpdateView> {
        (self.update)(start)
    }
}

struct StateParts {
    device_id: DeviceId,
    secrets: Arc<dyn SecretStore>,
    service_secrets: Arc<dyn SecretStore>,
    profiles: AgentProfiles,
    check_profiles: HashMap<AgentKind, AgentProfile>,
    check_root: PathBuf,
    inside_wsl: bool,
    remote_access: RemoteAccess,
    notices: Arc<Notices>,
    follow_assistant: FollowAssistant,
    update: UpdateApp,
}

pub struct AppState {
    pub core: Arc<Core>,
    pub computers: Arc<Computers>,
    pub notices: Arc<Notices>,
}

impl AppState {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let check_root = path.parent().unwrap_or_else(|| Path::new("."));
        Self::open_with_system_secrets(
            path,
            check_root.to_path_buf(),
            AgentProfiles::default(),
            Box::new(|_| {}),
            Box::new(|_| None),
            DeviceId::new(),
        )
    }

    fn open_with_system_secrets(
        path: &Path,
        check_root: PathBuf,
        profiles: AgentProfiles,
        follow_assistant: FollowAssistant,
        update: UpdateApp,
        device_id: DeviceId,
    ) -> Result<Self, StoreError> {
        let inside_wsl = inside_wsl();
        Self::build(
            path,
            StateParts {
                device_id,
                secrets: system_secret_store(false),
                service_secrets: system_secret_store(inside_wsl),
                profiles,
                check_profiles: default_agent_profiles(),
                check_root,
                inside_wsl,
                remote_access: RemoteAccess::of_this_computer(inside_wsl),
                notices: Arc::new(Notices::new(system_notices(inside_wsl))),
                follow_assistant,
                update,
            },
        )
    }

    pub fn open_with_parts(
        path: &Path,
        secrets: Arc<dyn SecretStore>,
        check_profiles: HashMap<AgentKind, AgentProfile>,
        check_root: PathBuf,
    ) -> Result<Self, StoreError> {
        let notices = Arc::new(Notices::new(system_notices(inside_wsl())));
        Self::open_with_notices(path, secrets, check_profiles, check_root, notices)
    }

    pub fn open_with_notices(
        path: &Path,
        secrets: Arc<dyn SecretStore>,
        check_profiles: HashMap<AgentKind, AgentProfile>,
        check_root: PathBuf,
        notices: Arc<Notices>,
    ) -> Result<Self, StoreError> {
        Self::build(
            path,
            StateParts {
                device_id: DeviceId::new(),
                service_secrets: Arc::clone(&secrets),
                secrets,
                profiles: AgentProfiles::default(),
                check_profiles,
                check_root,
                inside_wsl: inside_wsl(),
                remote_access: only_policy_of(path),
                notices,
                follow_assistant: Box::new(|_| {}),
                update: Box::new(|_| None),
            },
        )
    }

    fn build(path: &Path, parts: StateParts) -> Result<Self, StoreError> {
        let StateParts {
            device_id,
            secrets,
            service_secrets,
            profiles,
            check_profiles,
            check_root,
            inside_wsl,
            remote_access,
            notices,
            follow_assistant,
            update,
        } = parts;
        let host = AppHost {
            notices: Arc::clone(&notices),
            follow_assistant,
            update,
        };
        let core = Core::new(CoreParts {
            store: Arc::new(crewdeck_core::open_store(path)?),
            device_id,
            data_dir: path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            check_root,
            secrets,
            service_secrets,
            profiles,
            check_profiles,
            inside_wsl,
            remote_access: remote_access.clone(),
            host: Arc::new(host),
        });
        Ok(Self {
            computers: Arc::new(Computers::new(
                &core,
                SshSetup::of_this_computer(&core.data_dir, remote_access),
            )),
            core: Arc::new(core),
            notices,
        })
    }
}

fn only_policy_of(database: &Path) -> RemoteAccess {
    RemoteAccess::only_from(database.with_file_name("policy.json"))
}

fn default_agent_profiles() -> HashMap<AgentKind, AgentProfile> {
    AgentKind::ALL
        .into_iter()
        .map(|agent| (agent, AgentProfile::for_agent(agent)))
        .collect()
}

use crewdeck_core::start_assistant_unless_quit;
pub use crewdeck_core::{AssistantSeat, TimerDriver, start_assistant, start_timers};

pub async fn keyboard(state: &AppState) -> Result<KeyboardView, CommandError> {
    read(&state.core.store, Reader::keyboard).await
}

pub async fn set_key_bindings(
    state: &AppState,
    input: SetKeyBindings,
) -> Result<KeyboardView, CommandError> {
    state
        .core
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
        .core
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
        .core
        .store
        .writer()
        .mark_key_shown(command)
        .await
        .map_err(|error| command_error(&error))?;
    keyboard(state).await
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

#[derive(Default)]
struct DoorSlot(tokio::sync::Mutex<Option<DoorKeeper>>);

fn follow_assistant_setting<R: Runtime>(app: AppHandle<R>, retry: bool) {
    let quit = app.state::<AssistantQuit>().0.subscribe();
    tauri::async_runtime::spawn(async move {
        let core = Arc::clone(&app.state::<AppState>().core);
        let seats = app.state::<SeatSlot>();
        let mut slot = seats.0.lock().await;
        if *quit.borrow() {
            return;
        }
        let followed = follow_in_slot(&mut slot, &core, quit, retry).await;
        core.set_crew(slot.as_ref().and_then(AssistantSeat::crew));
        if let Err(error) = followed {
            eprintln!(
                "crewdeck: the assistant setting could not be read: {}",
                error.message
            );
        }
    });
}

async fn follow_in_slot(
    slot: &mut Option<AssistantSeat>,
    core: &Arc<Core>,
    quit: watch::Receiver<bool>,
    retry: bool,
) -> Result<(), CommandError> {
    let Some(seat) = slot.as_mut() else {
        return Ok(());
    };
    let profiles = &core.profiles;
    let changed = seat
        .follow_setting(&core.store, profiles, quit.clone())
        .await?;
    if retry
        && !changed
        && !*quit.borrow()
        && let Some(seat) = slot.take()
    {
        let runtime = profiles.assistant_runtime(seat.agent());
        let mut quit = quit;
        let quitting_core = Arc::clone(core);
        *slot = seat
            .retry_if_down_unless_quit(
                Arc::clone(&core.store),
                runtime,
                profiles.crew_runtimes(),
                async move {
                    let _ = quit.wait_for(|quit| *quit).await.is_ok();
                    quitting_core.set_crew(None);
                },
            )
            .await;
    }
    Ok(())
}

#[tauri::command(rename = "request")]
async fn request_command(
    state: tauri::State<'_, AppState>,
    command: CoreCommand,
) -> Result<CoreAnswer, CommandError> {
    state.core.answer(command).await
}

pub fn check_notifications(state: &AppState) {
    let notices = Arc::clone(&state.notices);
    tokio::spawn(async move { notices.check().await });
}

#[tauri::command(rename = "check_notifications")]
async fn check_notifications_command(
    state: tauri::State<'_, AppState>,
) -> Result<(), CommandError> {
    check_notifications(&state);
    Ok(())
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

#[tauri::command(rename = "choose_project_folder")]
async fn choose_project_folder_command(app: AppHandle) -> Result<Option<String>, CommandError> {
    choose_project_folder(app).await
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

#[derive(Default)]
struct NewerData(AtomicBool);

fn install_ready_state(
    app: &AppHandle,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    device_id: DeviceId,
) -> Result<(), StoreError> {
    let follower = app.clone();
    let updated = app.clone();
    let state = AppState::open_with_system_secrets(
        &data_dir.join(crewdeck_core::DB_FILE),
        cache_dir,
        app.state::<AgentProfiles>().inner().clone(),
        Box::new(move |retry| follow_assistant_setting(follower.clone(), retry)),
        Box::new(move |start| {
            Some(if start {
                start_update(&updated)
            } else {
                update_view(&updated)
            })
        }),
        device_id,
    )?;
    let core = Arc::clone(&state.core);
    app.manage(state);
    let store = Arc::clone(&core.store);
    let notices = Arc::clone(&app.state::<AppState>().notices);
    forward_store_changes(app.clone(), Arc::clone(&store));
    forward_notification_changes(app.clone(), notices.subscribe());
    let computers = Arc::clone(&app.state::<AppState>().computers);
    tauri::async_runtime::spawn(computers::forward_changes(
        app.clone(),
        "computers-changed",
        computers.subscribe(),
    ));
    tauri::async_runtime::spawn(computers::forward_changes(
        app.clone(),
        "other-computers-changed",
        computers.subscribe_views(),
    ));
    tauri::async_runtime::spawn(computers::forward_changes(
        app.clone(),
        "waiting-messages-changed",
        computers.subscribe_messages(),
    ));
    tauri::async_runtime::spawn(moving::forward_waits_for_copy(
        app.clone(),
        computers.subscribe_waits_for_copy(),
    ));
    let other_cards = OtherCardWatch::new(
        Arc::clone(&computers),
        Arc::clone(&store),
        Arc::clone(&notices),
    );
    let front = app.clone();
    tauri::async_runtime::spawn(async move {
        tauri::async_runtime::spawn(other_cards.run(move || window::in_front(&front)));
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
    let handle = app.clone();
    let mut work = core.copies.work_here();
    let (quit, quit_requested) = tokio::sync::oneshot::channel();
    let task = tauri::async_runtime::spawn(async move {
        let cards = CardWatch::start(Arc::clone(&store), notices).await;
        let front = handle.clone();
        tauri::async_runtime::spawn(cards.run(move || window::in_front(&front)));
        *handle.state::<TimerSlot>().0.lock().await = Some(start_timers(Arc::clone(&store)));
        *handle.state::<HookSlot>().0.lock().await = Some(core.hooks.start());
        *handle.state::<DoorSlot>().0.lock().await =
            Some(DoorKeeper::start(Arc::clone(&core), device_id));
        let profiles = &core.profiles;
        let settled = core
            .checks
            .unless_quit(crewdeck_core::settle_assistant_agent(&store, profiles))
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
        let service_keys = Arc::clone(&core.service_keys);
        let keys = Keys::new(service_keys);
        let seat = start_assistant_unless_quit(
            Arc::clone(&store),
            &data_dir,
            profiles.assistant_runtime(agent),
            profiles.crew_runtimes(),
            keys,
            async {
                tokio::select! {
                    _ = quit_requested => {}
                    () = work.until_stopped() => {}
                }
            },
        )
        .await;
        core.set_crew(seat.as_ref().and_then(AssistantSeat::crew));
        *handle.state::<SeatSlot>().0.lock().await = seat;
        tauri::async_runtime::spawn(stop_after_take_over(handle.clone(), work));
        follow_assistant_setting(handle, false);
    });
    app.manage(StartupTaskSlot(tokio::sync::Mutex::new(Some(
        StartupTask { quit, task },
    ))));
    Ok(())
}

async fn stop_after_take_over<R: Runtime>(app: AppHandle<R>, mut work: WorkHere) {
    work.until_stopped().await;
    let core = Arc::clone(&app.state::<AppState>().core);
    let seat = app.state::<SeatSlot>().0.lock().await.take();
    core.set_crew(None);
    if let Some(seat) = seat {
        seat.shutdown().await;
    }
}

fn current_startup_view(app: &AppHandle) -> StartupView {
    if app.try_state::<AppState>().is_some() {
        return StartupView::Ready;
    }
    let folder = app
        .try_state::<StartupConfig>()
        .map(|config| config.data_dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    if app.state::<NewerData>().0.load(Ordering::SeqCst) {
        StartupView::NewerData { folder }
    } else {
        StartupView::Busy { folder }
    }
}

fn start_with_lock(app: &AppHandle, lock: DataDirLock) -> Result<StartupView, StartupError> {
    let config = app.state::<StartupConfig>();
    let device_id = lock.device_id()?;
    let installed = install_ready_state(
        app,
        config.data_dir.clone(),
        config.cache_dir.clone(),
        device_id,
    );
    let newer_data = matches!(installed, Err(StoreError::DatabaseTooNew { .. }));
    app.state::<NewerData>()
        .0
        .store(newer_data, Ordering::SeqCst);
    if let Err(error) = installed {
        if !newer_data {
            return Err(error.into());
        }
        eprintln!("crewdeck: {error}");
    } else {
        app.state::<StartupLockSlot>()
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(lock);
    }
    Ok(current_startup_view(app))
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
    let lock_dir = app.state::<StartupConfig>().data_dir.clone();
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
        StartupAttempt::Ready(lock) => start_with_lock(&app, lock).map_err(|error| CommandError {
            message: error.to_string(),
        }),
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
    if let Some(doors) = app.try_state::<DoorSlot>()
        && let Some(door) = doors.0.lock().await.take()
    {
        door.stop().await;
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.core.checks.stop().await;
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
        if let Some(state) = app.try_state::<AppState>() {
            state.core.set_crew(None);
        }
        seat.shutdown().await;
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.core.store.close().await;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    DataFolder(#[from] crewdeck_core::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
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
                cache_dir: cache,
            });
            app.manage(StartupLockSlot::default());
            app.manage(StartupRetrySlot::default());
            app.manage(NewerData::default());
            app.manage(SeatSlot::default());
            app.manage(AssistantQuit(watch::Sender::new(false)));
            app.manage(TimerSlot::default());
            app.manage(HookSlot::default());
            app.manage(DoorSlot::default());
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
                    start_with_lock(app.handle(), lock)?;
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            startup_command,
            retry_startup_command,
            request_command,
            check_notifications_command,
            clipboard_picture_command,
            dropped_files_command,
            computers::computers_command,
            computers::computer_suggestions_command,
            computers::add_computer_command,
            computers::check_computer_command,
            computers::update_computer_command,
            computers::remove_computer_command,
            computers::other_computers_command,
            computers::other_conversations_command,
            computers::request_on_computer_command,
            computers::remote_access_problem_command,
            computers::set_computer_copy_command,
            computers::take_over_computer_command,
            computers::set_taken_over_folder_command,
            computers::clone_taken_over_project_command,
            runs_on::send_to_computer_command,
            runs_on::waiting_messages_command,
            runs_on::cancel_message_command,
            runs_on::add_project_on_command,
            runs_on::change_computer_command,
            runs_on::computer_sign_ins_command,
            moving::look_at_move_command,
            moving::move_to_computer_command,
            moving::keep_moving_task_command,
            keyboard_command,
            set_key_bindings_command,
            mark_key_learned_command,
            mark_key_shown_command,
            choose_project_folder_command,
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
    use std::time::Duration;

    use crewdeck_acp::{AcpRuntime, Launch};
    use crewdeck_core::MemorySecretStore;
    use crewdeck_types::{AddProject, SubmitText, TaskId};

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

    fn state_with_profiles(
        dir: &Path,
        app: &AppHandle<tauri::test::MockRuntime>,
        profiles: AgentProfiles,
        check_profiles: HashMap<AgentKind, AgentProfile>,
    ) -> AppState {
        let follower = app.clone();
        AppState::build(
            &dir.join("crewdeck.db"),
            StateParts {
                device_id: DeviceId::new(),
                secrets: Arc::new(MemorySecretStore::default()),
                service_secrets: Arc::new(MemorySecretStore::default()),
                profiles,
                check_profiles,
                check_root: dir.to_path_buf(),
                inside_wsl: false,
                remote_access: only_policy_of(&dir.join("crewdeck.db")),
                notices: Arc::new(Notices::new(system_notices(false))),
                follow_assistant: Box::new(move |retry| {
                    follow_assistant_setting(follower.clone(), retry);
                }),
                update: Box::new(|_| None),
            },
        )
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_during_an_assistant_change_does_not_start_the_old_assistant_again() {
        let dir = tempfile::tempdir().unwrap();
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
        let app = tauri::test::mock_app();
        let state = state_with_profiles(dir.path(), app.handle(), profiles.clone(), HashMap::new());
        let store = Arc::clone(&state.core.store);
        let project = store
            .writer()
            .create_project("demo", dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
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
            follow_in_slot(&mut slot, &state.core, quitting, true),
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
        let project = crewdeck_core::ensure_project(&state.core.store, &repo)
            .await
            .unwrap();
        let start = async || {
            start_assistant(
                Arc::clone(&state.core.store),
                &dir.join("data"),
                profiles.assistant_runtime(AgentKind::Devin),
                profiles.crew_runtimes(),
            )
            .await
        };
        let seat = start().await;
        crewdeck_core::submit_text(
            &state.core.store,
            SubmitText {
                project_id: project.id,
                text: "add hello.txt".to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .unwrap();
        permission_card(&state.core.store).await;
        seat.shutdown().await;
        let seat = start().await;
        assert_eq!(seat.recovered().len(), 1);
        permission_card(&state.core.store).await;
        state.core.set_crew(seat.crew());

        let app = tauri::test::mock_app();
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        app.manage(TimerSlot(tokio::sync::Mutex::new(Some(start_timers(
            Arc::clone(&state.core.store),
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

    fn tool_server(assistant_log: &Path) -> Option<String> {
        std::fs::read_to_string(assistant_log)
            .ok()?
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|line| {
                line.pointer("/message/params/mcpServers/0/url")?
                    .as_str()?
                    .strip_prefix("http://")?
                    .split('/')
                    .next()
                    .map(str::to_owned)
            })
            .next_back()
    }

    fn takes_connections(server: &str) -> bool {
        std::net::TcpStream::connect(server).is_ok()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_quit_with_a_running_crewmate_stops_the_tool_server() {
        let dir = tempfile::tempdir().unwrap();
        let app = app_with_a_waiting_crewmate(dir.path()).await;
        let server = tool_server(&dir.path().join("devin.jsonl")).unwrap();
        assert!(takes_connections(&server));

        end_agents(app.handle()).await;

        assert!(!takes_connections(&server));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_quit_stops_the_tool_server_while_the_crew_is_still_held() {
        let dir = tempfile::tempdir().unwrap();
        let app = app_with_a_waiting_crewmate(dir.path()).await;
        let server = tool_server(&dir.path().join("devin.jsonl")).unwrap();
        let held = app
            .state::<SeatSlot>()
            .0
            .lock()
            .await
            .as_ref()
            .and_then(AssistantSeat::crew);
        assert!(held.is_some());

        end_agents(app.handle()).await;

        assert!(!takes_connections(&server));
        drop(held);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_quit_during_the_first_start_stops_the_tool_server() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let log = dir.path().join("devin.jsonl");
        let quit = wait_until("the assistant is started", || tool_server(&log).is_some());

        let seat = start_assistant_unless_quit(
            Arc::clone(&store),
            &dir.path().join("data"),
            AcpRuntime::new(assistant_that_never_opens(dir.path())),
            AgentProfiles::default().crew_runtimes(),
            Keys::default(),
            quit,
        )
        .await;

        assert!(seat.is_none());
        assert!(!takes_connections(&tool_server(&log).unwrap()));
        store.close().await;
    }

    fn assistant_that_never_opens(dir: &Path) -> AgentProfile {
        let assistant = scripted(
            AgentProfile::devin(),
            dir,
            "swe-2-1-medium",
            &serde_json::json!([]),
        );
        let script = dir.join("devin.json");
        let mut hanging: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&script).unwrap()).unwrap();
        hanging["sessionNew"]["hang"] = serde_json::json!(true);
        std::fs::write(&script, hanging.to_string()).unwrap();
        assistant
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_quit_while_the_assistant_is_tried_again_stops_the_tool_server() {
        let dir = tempfile::tempdir().unwrap();
        let assistant = assistant_that_never_opens(dir.path());
        let mut missing = AgentProfile::devin();
        missing.launch = Launch::new(dir.path().join("no-devin"));
        let profiles = AgentProfiles {
            claude_assistant: assistant.clone(),
            devin_assistant: assistant,
            claude_program: fake_agent::fake_agent_path(),
            crew: Vec::new(),
        };
        let app = tauri::test::mock_app();
        let state = state_with_profiles(dir.path(), app.handle(), profiles, HashMap::new());
        let seat = start_assistant(
            Arc::clone(&state.core.store),
            &dir.path().join("data"),
            AcpRuntime::new(missing),
            state.core.profiles.crew_runtimes(),
        )
        .await;
        assert!(seat.is_down());
        assert!(seat.crew().is_some());
        state.core.set_crew(seat.crew());
        app.manage(state);
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        app.manage(AssistantQuit(watch::channel(false).0));

        follow_assistant_setting(app.handle().clone(), true);
        let log = dir.path().join("devin.jsonl");
        wait_until("the assistant is tried again", || {
            tool_server(&log).is_some()
        })
        .await;
        let server = tool_server(&log).unwrap();
        assert!(takes_connections(&server));

        app.state::<AssistantQuit>().0.send_replace(true);
        end_agents(app.handle()).await;

        assert!(!takes_connections(&server));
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
        let app = tauri::test::mock_app();
        let state = state_with_profiles(dir.path(), app.handle(), profiles.clone(), HashMap::new());
        let store = Arc::clone(&state.core.store);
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

        let core = Arc::clone(&state.core);
        app.manage(state);
        app.manage(SeatSlot(tokio::sync::Mutex::new(Some(seat))));
        app.manage(AssistantQuit(watch::channel(false).0));
        std::fs::copy(&fake_agent, &claude_program).unwrap();
        let added = core
            .answer(CoreCommand::AddProject(AddProject {
                path: folder.to_string_lossy().into_owned(),
            }))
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

    async fn quit_while_agents_hang(agents: usize, command: impl FnOnce(&Core) -> CoreCommand) {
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
        let app = tauri::test::mock_app();
        let state = state_with_profiles(
            dir.path(),
            app.handle(),
            AgentProfiles {
                devin_assistant: crew[0].clone(),
                claude_assistant: crew[0].clone(),
                claude_program: fake_agent::fake_agent_path(),
                crew: crew.clone(),
            },
            crew.into_iter()
                .map(|profile| (profile.agent, profile))
                .collect(),
        );
        state
            .core
            .store
            .writer()
            .create_project("demo", dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
        let core = Arc::clone(&state.core);
        app.manage(state);
        app.manage(SeatSlot::default());
        app.manage(AssistantQuit(watch::channel(false).0));
        let command = command(&core);
        let asked = Arc::clone(&core);
        let command = tokio::spawn(async move { asked.answer(command).await });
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

        tokio::time::timeout(Duration::from_secs(10), core.checks.stop())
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
            command.await.unwrap().err().unwrap().message,
            "crewdeck is quitting"
        );
        core.store.close().await;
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
        quit_while_agents_hang(3, |_| CoreCommand::CheckAgents).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_ends_a_hung_first_start_check() {
        quit_while_agents_hang(1, |_| CoreCommand::CheckAgent {
            agent: AgentKind::Claude,
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quitting_ends_a_hung_picture_check() {
        quit_while_agents_hang(1, |core| CoreCommand::PictureSupport {
            project_id: core.store.reader().unwrap().projects().unwrap()[0].id,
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
        let store = Arc::clone(&state.core.store);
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
