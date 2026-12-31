mod checks;
mod code_hosts;
mod connect;
mod hooks;
mod moving;
mod second_targets;
mod service;
mod service_keys;

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::net::Ipv4Addr;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand};
use crewdeck_core::{
    AgentProfiles, AssistantEvent, AssistantSeat, AwakeKeeper, CodeHosts, DataDirLock, Hooks,
    KEYS_IN_MEMORY_NOTICE, ServiceKeys, SystemAwake, TaskMover, inside_wsl, system_secret_store,
    watch_work,
};
use crewdeck_store::{Reader, Store, StoredSettings};
use crewdeck_types::{
    AGENT_SESSION_VAR, AgentKind, AnswerCard, CHECK_MINUTES, Card, CardId, CardShape, CareLevel,
    CommandError, CreateSchedule, FinishMode, HookEvent, HookKind, InboxMessage, Keys, Project,
    Schedule, ScheduleId, ScheduleRule, SetSchedulePaused, Snapshot, SubmitText, TaskEventKind,
    TaskId, WorkerLocation, keys_stay_in_memory, latest_review, latest_review_request,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{Notify, broadcast, watch};

use second_targets::SecondTargetCommand;

macro_rules! print_line {
    ($($line:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($line)*);
    }};
}

macro_rules! print_error_line {
    ($($line:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($line)*);
    }};
}

const AUTOMATIC: &str = "auto";
const CONTROL_FILE: &str = "cli-control.json";
const CONTROL_POLL: Duration = Duration::from_millis(25);
const CONTROL_WAIT: Duration = Duration::from_secs(5);
const CONTROL_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const CONTROL_ANSWER_WAIT: Duration = Duration::from_secs(30);
const CONTROL_STOP_WAIT: Duration = Duration::from_secs(5);

#[derive(Parser)]
#[command(
    name = "crewdeck-cli",
    version,
    about = "Run and control a headless crewdeck core"
)]
struct Cli {
    #[arg(long, global = true, value_name = "DIR")]
    project: Option<PathBuf>,
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run,
    Service {
        #[command(subcommand)]
        command: service::ServiceCommand,
    },
    Say {
        text: String,
    },
    Tasks {
        #[arg(long)]
        json: bool,
    },
    Task {
        task_id: String,
        #[arg(long)]
        json: bool,
    },
    Care {
        level: String,
    },
    WorkerLocation {
        location: String,
    },
    FinishMode {
        mode: FinishChoice,
    },
    SecondTarget {
        #[command(subcommand)]
        command: SecondTargetCommand,
    },
    ReviewerModel {
        model: String,
    },
    BuilderModel {
        model: Option<String>,
    },
    CrewAgent {
        agent: Option<String>,
    },
    AssistantAgent {
        agent: Option<String>,
    },
    ReviewerAgent {
        agent: Option<String>,
    },
    Cards {
        #[arg(long)]
        json: bool,
    },
    Answer {
        card_id: String,
        choice: String,
    },
    Move {
        task_id: String,
        #[arg(long, value_name = "VERSION")]
        confirm: Option<String>,
    },
    Moved {
        #[arg(long)]
        json: bool,
    },
    OpenMoved {
        moved_id: String,
    },
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    ServiceKey {
        #[command(subcommand)]
        command: ServiceKeyCommand,
    },
    Check {
        #[command(subcommand)]
        command: CheckCommand,
    },
    Hook {
        #[command(subcommand)]
        command: HookCommand,
    },
    CodeHost {
        #[command(subcommand)]
        command: CodeHostCommand,
    },
    Connect,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum FinishChoice {
    Land,
    PullRequest,
}

impl From<FinishChoice> for FinishMode {
    fn from(choice: FinishChoice) -> Self {
        match choice {
            FinishChoice::Land => Self::Land,
            FinishChoice::PullRequest => Self::PullRequest,
        }
    }
}

#[derive(Subcommand)]
enum ScheduleCommand {
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        days: String,
        #[arg(long, value_name = "HH:MM")]
        at: String,
        #[arg(long, value_name = "IANA_ZONE")]
        timezone: Option<String>,
        text: String,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Pause {
        schedule_id: String,
    },
    Resume {
        schedule_id: String,
    },
    Delete {
        schedule_id: String,
    },
}

#[derive(Subcommand)]
enum CheckCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Add {
        command: String,
        #[arg(long, default_value_t = CHECK_MINUTES)]
        minutes: u32,
    },
    Time {
        check_id: String,
        minutes: u32,
    },
    Delete {
        check_id: String,
    },
    Clean,
}

#[derive(Subcommand)]
enum CodeHostCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Add {
        #[arg(long)]
        kind: code_hosts::KindChoice,
        #[arg(long)]
        address: String,
    },
    Delete {
        host_id: String,
    },
}

#[derive(Subcommand)]
enum ServiceKeyCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Add {
        #[arg(long)]
        service: String,
        #[arg(long)]
        name: String,
    },
    Delete {
        key_id: String,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum HookChoice {
    Webhook,
    Slack,
    Teams,
    Script,
    BeforeStart,
}

impl From<HookChoice> for HookKind {
    fn from(choice: HookChoice) -> Self {
        match choice {
            HookChoice::Webhook => Self::Webhook,
            HookChoice::Slack => Self::Slack,
            HookChoice::Teams => Self::Teams,
            HookChoice::Script => Self::Script,
            HookChoice::BeforeStart => Self::BeforeStart,
        }
    }
}

fn known_event() -> impl TypedValueParser<Value = HookEvent> {
    PossibleValuesParser::new(HookEvent::ALL.map(HookEvent::as_str))
        .try_map(|event| event.parse::<HookEvent>())
}

#[derive(Subcommand)]
enum HookCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Add {
        #[arg(long)]
        kind: HookChoice,
        #[arg(long)]
        name: String,
        #[arg(long = "event", value_name = "EVENT", value_parser = known_event())]
        events: Vec<HookEvent>,
        #[arg(last = true, value_name = "PROGRAM")]
        command: Vec<String>,
    },
    On {
        hook_id: String,
    },
    Off {
        hook_id: String,
    },
    Delete {
        hook_id: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Control {
    url: String,
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SayRequest {
    project_path: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectSettingRequest {
    project_path: String,
    value: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerRequest {
    card_id: CardId,
    choice: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateScheduleRequest {
    project_path: String,
    name: String,
    text: String,
    rule: ScheduleRule,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateScheduleResponse {
    schedule: Schedule,
    project: Project,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleRequest {
    schedule_id: ScheduleId,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SayResponse {
    message: InboxMessage,
    project: Project,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppSettingRequest {
    value: String,
}

type Crew = crewdeck_crew::CrewSupervisor<crewdeck_acp::AcpRuntime>;

#[derive(Clone)]
struct ControlState {
    assistant_changed: Arc<Notify>,
    crew: watch::Receiver<Option<Crew>>,
    data_dir: Arc<Path>,
    mover: TaskMover,
    profiles: Arc<AgentProfiles>,
    code_hosts: Arc<CodeHosts>,
    service_keys: Arc<ServiceKeys>,
    hooks: Arc<Hooks>,
    store: Arc<Store>,
    token: Arc<str>,
}

struct ApiError(StatusCode, CommandError);

struct ControlFile {
    path: PathBuf,
}

impl ControlFile {
    fn write(data_dir: &Path, control: &Control) -> std::io::Result<Self> {
        write_control_file(data_dir, control)?;
        Ok(Self {
            path: data_dir.join(CONTROL_FILE),
        })
    }
}

impl Drop for ControlFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

#[tokio::main]
async fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let rendered = error.to_string();
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                print!("{rendered}");
                std::process::exit(0);
            }
            eprintln!("{}", rendered.lines().next().unwrap_or("invalid arguments"));
            std::process::exit(2);
        }
    };
    let result = tokio::spawn(execute(cli))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    if let Err(error) = result {
        print_error_line!("crewdeck-cli: {}", one_line(&error));
        std::process::exit(1);
    }
}

impl Command {
    fn acts_as_user(&self) -> bool {
        match self {
            Self::Run
            | Self::Service { .. }
            | Self::Say { .. }
            | Self::Care { .. }
            | Self::WorkerLocation { .. }
            | Self::FinishMode { .. }
            | Self::ReviewerModel { .. }
            | Self::BuilderModel { model: Some(_) }
            | Self::Answer { .. }
            | Self::Move { .. }
            | Self::Moved { .. }
            | Self::OpenMoved { .. }
            | Self::ServiceKey { .. }
            | Self::Hook { .. }
            | Self::CodeHost { .. }
            | Self::Connect
            | Self::CrewAgent { agent: Some(_) }
            | Self::AssistantAgent { agent: Some(_) }
            | Self::ReviewerAgent { agent: Some(_) } => true,
            Self::Check { command } => !matches!(command, CheckCommand::List { .. }),
            Self::SecondTarget { command } => !matches!(command, SecondTargetCommand::Show { .. }),
            Self::Schedule { command } => match command {
                ScheduleCommand::Create { .. }
                | ScheduleCommand::Pause { .. }
                | ScheduleCommand::Resume { .. }
                | ScheduleCommand::Delete { .. } => true,
                ScheduleCommand::List { .. } => false,
            },
            Self::Tasks { .. }
            | Self::Task { .. }
            | Self::Cards { .. }
            | Self::BuilderModel { model: None }
            | Self::CrewAgent { agent: None }
            | Self::AssistantAgent { agent: None }
            | Self::ReviewerAgent { agent: None } => false,
        }
    }
}

async fn execute(cli: Cli) -> Result<(), String> {
    if cli.command.acts_as_user() && std::env::var_os(AGENT_SESSION_VAR).is_some() {
        return Err(
            "this command acts as the user, so the assistant and crewmates are not allowed to use it; the user can run it in their own terminal"
                .to_owned(),
        );
    }
    let data_dir = cli
        .data_dir
        .or_else(crewdeck_core::default_data_dir)
        .ok_or_else(|| {
            "no default data folder is available on this system; pass --data-dir".to_owned()
        })?;
    match cli.command {
        Command::Run => run_core(&data_dir, cli.project).await,
        Command::Service { command } => service::carry_out(command, &data_dir).await,
        Command::Say { text } => say(&data_dir, cli.project, &text).await,
        Command::Tasks { json } => tasks(&data_dir, cli.project, json).await,
        Command::Task { task_id, json } => task(&data_dir, cli.project, &task_id, json).await,
        Command::Care { level } => care(&data_dir, cli.project, &level).await,
        Command::WorkerLocation { location } => {
            worker_location(&data_dir, cli.project, &location).await
        }
        Command::FinishMode { mode } => finish_mode(&data_dir, cli.project, mode.into()).await,
        Command::SecondTarget { command } => {
            second_targets::run(&data_dir, cli.project, command).await
        }
        Command::ReviewerModel { model } => reviewer_model(&data_dir, cli.project, &model).await,
        Command::BuilderModel { model } => {
            builder_model(&data_dir, cli.project, model.as_deref()).await
        }
        Command::CrewAgent { agent } => crew_agent(&data_dir, cli.project, agent.as_deref()).await,
        Command::AssistantAgent { agent } => assistant_agent(&data_dir, agent.as_deref()).await,
        Command::ReviewerAgent { agent } => reviewer_agent(&data_dir, agent.as_deref()).await,
        Command::Cards { json } => cards(&data_dir, cli.project, json).await,
        Command::Answer { card_id, choice } => answer(&data_dir, &card_id, &choice).await,
        Command::Move { task_id, confirm } => moving::move_task(&data_dir, &task_id, confirm).await,
        Command::Moved { json } => moving::moved(&data_dir, json).await,
        Command::OpenMoved { moved_id } => moving::open_moved(&data_dir, &moved_id).await,
        Command::Schedule { command } => schedule(&data_dir, cli.project, command).await,
        Command::Check { command } => match command {
            CheckCommand::List { json } => checks::list(&data_dir, cli.project, json).await,
            CheckCommand::Add { command, minutes } => {
                checks::add(&data_dir, cli.project, command, minutes).await
            }
            CheckCommand::Time { check_id, minutes } => {
                checks::time(&data_dir, &check_id, minutes).await
            }
            CheckCommand::Delete { check_id } => checks::delete(&data_dir, &check_id).await,
            CheckCommand::Clean => checks::clean(&data_dir, cli.project).await,
        },
        Command::CodeHost { command } => match command {
            CodeHostCommand::List { json } => code_hosts::list(&data_dir, json).await,
            CodeHostCommand::Add { kind, address } => {
                code_hosts::add(&data_dir, kind, &address).await
            }
            CodeHostCommand::Delete { host_id } => code_hosts::delete(&data_dir, &host_id).await,
        },
        Command::ServiceKey { command } => match command {
            ServiceKeyCommand::List { json } => service_keys::list(&data_dir, json).await,
            ServiceKeyCommand::Add { service, name } => {
                service_keys::add(&data_dir, &service, &name).await
            }
            ServiceKeyCommand::Delete { key_id } => service_keys::delete(&data_dir, &key_id).await,
        },
        Command::Hook { command } => match command {
            HookCommand::List { json } => hooks::list(&data_dir, json).await,
            HookCommand::Add {
                kind,
                name,
                events,
                command,
            } => {
                let new = hooks::NewHook {
                    kind: kind.into(),
                    name,
                    events,
                    command,
                };
                hooks::add(&data_dir, cli.project, new).await
            }
            HookCommand::On { hook_id } => hooks::set_enabled(&data_dir, &hook_id, true).await,
            HookCommand::Off { hook_id } => hooks::set_enabled(&data_dir, &hook_id, false).await,
            HookCommand::Delete { hook_id } => hooks::delete(&data_dir, &hook_id).await,
        },
        Command::Connect => connect::connect(&data_dir).await,
    }
}

async fn run_core(data_dir: &Path, project: Option<PathBuf>) -> Result<(), String> {
    let mut stop = tokio::spawn(stop_requested().await.map_err(|error| error.to_string())?);
    let profiles = AgentProfiles::from_env()?;
    fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
    let lock_dir = data_dir.to_path_buf();
    let lock = tokio::task::spawn_blocking(move || {
        DataDirLock::acquire_within(&lock_dir, crewdeck_core::LOCK_WAIT)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    remove_if_exists(&data_dir.join(CONTROL_FILE)).map_err(|error| error.to_string())?;
    remove_if_exists(&control_temp_path(data_dir)).map_err(|error| error.to_string())?;
    let store = Arc::new(
        Store::open(data_dir.join(crewdeck_core::DB_FILE)).map_err(|error| error.to_string())?,
    );
    let settled = tokio::select! {
        biased;
        interrupted = &mut stop => Err(interrupted),
        agent = crewdeck_core::settle_assistant_agent(&store, &profiles) => Ok(agent),
    };
    let agent = match settled {
        Ok(agent) => agent.map_err(|error| error.message)?,
        Err(interrupted) => {
            interrupted
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            return stop_core(&store, lock).await;
        }
    };
    if let Some(project) = project {
        crewdeck_core::ensure_project(&store, &project)
            .await
            .map_err(|error| error.message)?;
    }
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|error| error.to_string())?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let token = random_token()?;
    let control = Control {
        url: format!("http://{address}"),
        token,
    };
    let assistant_changed = Arc::new(Notify::new());
    let (crew, crew_of_seat) = watch::channel(None);
    if keys_stay_in_memory() {
        print_error_line!("crewdeck-cli: {KEYS_IN_MEMORY_NOTICE}");
    }
    let service_keys = Arc::new(ServiceKeys::new(
        Arc::clone(&store),
        system_secret_store(inside_wsl()),
    ));
    let hooks = Arc::new(Hooks::new(
        Arc::clone(&store),
        Arc::clone(&service_keys),
        data_dir,
    ));
    let app = Router::new()
        .route("/ping", get(ping_handler))
        .route("/say", post(say_handler))
        .route("/answer", post(answer_handler))
        .route("/move/preview", post(moving::preview_handler))
        .route("/move", post(moving::move_handler))
        .route("/moved", post(moving::moved_handler))
        .route("/moved/open", post(moving::open_handler))
        .route("/care", post(care_handler))
        .route("/worker-location", post(worker_location_handler))
        .route("/finish-mode", post(finish_mode_handler))
        .route("/second-target/set", post(second_targets::set_handler))
        .route(
            "/second-target/remove",
            post(second_targets::remove_handler),
        )
        .route("/reviewer-model", post(reviewer_model_handler))
        .route("/builder-model", post(builder_model_handler))
        .route("/schedules/create", post(create_schedule_handler))
        .route("/schedules/pause", post(pause_schedule_handler))
        .route("/schedules/resume", post(resume_schedule_handler))
        .route("/schedules/delete", post(delete_schedule_handler))
        .route("/checks/add", post(checks::add_handler))
        .route("/checks/time", post(checks::time_handler))
        .route("/checks/delete", post(checks::delete_handler))
        .route("/checks/clean", post(checks::clean_handler))
        .route("/code-hosts", post(code_hosts::list_handler))
        .route("/code-hosts/add", post(code_hosts::add_handler))
        .route("/code-hosts/delete", post(code_hosts::delete_handler))
        .route("/service-keys", post(service_keys::list_handler))
        .route("/service-keys/add", post(service_keys::add_handler))
        .route("/service-keys/delete", post(service_keys::delete_handler))
        .route("/hooks", post(hooks::list_handler))
        .route("/hooks/add", post(hooks::add_handler))
        .route("/hooks/enable", post(hooks::enable_handler))
        .route("/hooks/delete", post(hooks::delete_handler))
        .route("/link", post(connect::link_handler))
        .route("/crew-agent", post(crew_agent_handler))
        .route("/assistant-agent", post(assistant_agent_handler))
        .route("/reviewer-agent", post(reviewer_agent_handler))
        .with_state(ControlState {
            assistant_changed: Arc::clone(&assistant_changed),
            crew: crew_of_seat,
            data_dir: Arc::from(data_dir),
            mover: TaskMover::new(Arc::clone(&store), data_dir),
            profiles: Arc::new(profiles.clone()),
            hooks: Arc::clone(&hooks),
            code_hosts: Arc::new(CodeHosts::new(
                Arc::clone(&store),
                Arc::clone(&service_keys),
            )),
            service_keys: Arc::clone(&service_keys),
            store: Arc::clone(&store),
            token: Arc::from(control.token.as_str()),
        });
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stop_rx.await;
            })
            .await;
        if let Err(error) = result {
            print_error_line!("crewdeck-cli: the control server stopped with an error: {error}");
        }
    });
    let control_file = ControlFile::write(data_dir, &control).map_err(|error| error.to_string())?;
    let timers = crewdeck_core::start_timers(Arc::clone(&store));
    let hook_driver = hooks.start();
    let keeper = keep_awake(&store);
    let mut interrupted = None;
    let seat = crewdeck_core::start_assistant_unless_quit(
        Arc::clone(&store),
        data_dir,
        profiles.assistant_runtime(agent),
        profiles.crew_runtimes(),
        Keys::new(service_keys),
        async { interrupted = Some((&mut stop).await) },
    )
    .await;
    let (quit, quit_requested) = watch::channel(false);
    let mut follower = None;
    if let Some(seat) = seat {
        report_startup(&seat);
        follower = Some(tokio::spawn(follow_assistant_setting(
            seat,
            Arc::clone(&store),
            profiles,
            assistant_changed,
            crew,
            quit_requested,
        )));
        print_line!(
            "crewdeck core running with data folder {}; press Ctrl-C to stop",
            data_dir.display()
        );
    }
    let interrupted = match interrupted {
        Some(interrupted) => interrupted,
        None => stop.await,
    };
    interrupted
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    drop(control_file);
    if let Some(keeper) = keeper {
        keeper.stop();
    }
    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(CONTROL_STOP_WAIT, server).await;
    if let Err(error) = timers.shutdown().await {
        print_error_line!("crewdeck-cli: the timer driver stopped with an error: {error}");
    }
    hook_driver.shutdown().await;
    let _ = quit.send(true);
    if let Some(follower) = follower
        && let Err(error) = follower.await
    {
        print_error_line!("crewdeck-cli: the assistant stopped with an error: {error}");
    }
    stop_core(&store, lock).await
}

fn keep_awake(store: &Arc<Store>) -> Option<AwakeKeeper> {
    match AwakeKeeper::start(SystemAwake) {
        Ok(keeper) => {
            tokio::spawn(watch_work(Arc::clone(store), keeper.clone()));
            Some(keeper)
        }
        Err(error) => {
            print_error_line!("crewdeck-cli: the computer cannot be kept awake: {error}");
            None
        }
    }
}

async fn stop_requested() -> std::io::Result<impl Future<Output = std::io::Result<()>>> {
    #[cfg(unix)]
    let mut terminate = signal(SignalKind::terminate())?;
    #[cfg(unix)]
    let mut hangup = hangup_unless_ignored().await?;
    Ok(async move {
        #[cfg(unix)]
        return tokio::select! {
            interrupted = tokio::signal::ctrl_c() => interrupted,
            _ = terminate.recv() => Ok(()),
            Some(()) = async { hangup.as_mut()?.recv().await } => Ok(()),
        };
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await
    })
}

#[cfg(unix)]
async fn hangup_unless_ignored() -> std::io::Result<Option<Signal>> {
    let hangup = SignalKind::hangup();
    let mut child = tokio::process::Command::new("/bin/sh");
    crewdeck_types::clean_program_env(child.as_std_mut());
    let ends_a_child = child
        .args(["-c", "kill -HUP $$"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.signal() == Some(hangup.as_raw_value()));
    ends_a_child.then(|| signal(hangup)).transpose()
}

async fn stop_core(store: &Store, lock: DataDirLock) -> Result<(), String> {
    store.close().await;
    drop(lock);
    print_line!("crewdeck core stopped");
    Ok(())
}

fn report_startup(seat: &AssistantSeat) {
    if seat.is_down()
        && let Some(reason) = seat.down_reason()
    {
        print_error_line!("crewdeck-cli: the assistant is down: {reason}");
    }
    for (session_id, task_id, outcome) in seat.recovered() {
        match outcome {
            crewdeck_crew::ResumeOutcome::Resumed(_) => {
                print_line!("resumed crewmate {session_id} for task {task_id}");
            }
            crewdeck_crew::ResumeOutcome::ClosedTaskFinished { state, .. } => {
                print_line!(
                    "crewmate {session_id} for task {task_id} was stopped: the task is already {state}"
                );
            }
            crewdeck_crew::ResumeOutcome::Failed(error) => {
                print_line!(
                    "crewmate {session_id} for task {task_id} was stopped: {}",
                    one_line(&crewdeck_crew::error_chain(error))
                );
            }
        }
    }
    print_first_session(seat);
}

fn print_first_session(seat: &AssistantSeat) {
    match seat.first_session_resumed() {
        Some(true) => print_line!("assistant resumed its session"),
        Some(false) => print_line!("assistant started a fresh session"),
        None => {}
    }
}

async fn follow_assistant_setting(
    mut seat: AssistantSeat,
    store: Arc<Store>,
    profiles: AgentProfiles,
    changed: Arc<Notify>,
    crew: watch::Sender<Option<Crew>>,
    mut quit: watch::Receiver<bool>,
) {
    let mut printer = seat
        .subscribe()
        .map(|events| tokio::spawn(print_events(events)));
    loop {
        crew.send_replace(seat.crew());
        tokio::select! {
            biased;
            _ = quit.wait_for(|quit| *quit) => break,
            () = changed.notified() => {}
        }
        match seat.follow_setting(&store, &profiles, quit.clone()).await {
            Ok(true) => {
                print_line!("the assistant now runs on {}", seat.agent());
                if let Some(reason) = seat.down_reason() {
                    print_error_line!("crewdeck-cli: the assistant is down: {reason}");
                }
                print_first_session(&seat);
                printer = seat
                    .subscribe()
                    .map(|events| tokio::spawn(print_events(events)));
            }
            Ok(false) => {}
            Err(error) => print_error_line!(
                "crewdeck-cli: the assistant setting could not be read: {}",
                error.message
            ),
        }
    }
    crew.send_replace(None);
    seat.shutdown().await;
    if let Some(printer) = printer {
        printer.abort();
    }
}

async fn print_events(mut events: broadcast::Receiver<AssistantEvent>) {
    loop {
        match events.recv().await {
            Ok(AssistantEvent::TurnStarted { message_id }) => {
                print_line!("assistant turn started for message {message_id}");
            }
            Ok(AssistantEvent::TurnEnded { message_id, .. }) => {
                print_line!("assistant turn ended for message {message_id}");
            }
            Ok(AssistantEvent::TurnFailed {
                message_id, error, ..
            }) => {
                print_line!(
                    "assistant turn failed for message {message_id}: {}",
                    one_line(&error)
                );
            }
            Ok(AssistantEvent::Restarting { reason, .. }) => {
                print_line!("assistant restarting: {}", one_line(&reason));
            }
            Ok(AssistantEvent::Stopped { reason }) => {
                print_line!("assistant stopped: {}", one_line(&reason));
            }
            Ok(AssistantEvent::SessionOpened { resumed }) => {
                if resumed {
                    print_line!("assistant resumed its session");
                } else {
                    print_line!("assistant started a fresh session");
                }
            }
            Ok(AssistantEvent::Session(_)) => {}
            Err(broadcast::error::RecvError::Closed) => break,
            Err(broadcast::error::RecvError::Lagged(count)) => {
                print_line!("missed {count} assistant events");
            }
        }
    }
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(&mut token, "{byte:02x}").map_err(|error| error.to_string())?;
    }
    Ok(token)
}

fn control_temp_path(data_dir: &Path) -> PathBuf {
    data_dir.join(format!("{CONTROL_FILE}.tmp"))
}

fn remove_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn write_control_file(data_dir: &Path, control: &Control) -> std::io::Result<()> {
    let temporary = control_temp_path(data_dir);
    let bytes = serde_json::to_vec(control)?;
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::rename(&temporary, data_dir.join(CONTROL_FILE))?;
    Ok(())
}

fn authorized(headers: &HeaderMap, expected: &str) -> bool {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some(token) = value.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected.as_bytes())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |different, (left, right)| different | (left ^ right))
        == 0
}

fn control_auth(headers: &HeaderMap, token: &str) -> Result<(), ApiError> {
    if authorized(headers, token) {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::UNAUTHORIZED,
            CommandError {
                message: "unauthorized".to_owned(),
            },
        ))
    }
}

async fn ping_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    control_auth(&headers, &state.token)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn say_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<SayRequest>,
) -> Result<Json<SayResponse>, ApiError> {
    control_auth(&headers, &state.token)?;
    let project = crewdeck_core::ensure_project(&state.store, Path::new(&input.project_path))
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    let (message, _) = crewdeck_core::submit_text(
        &state.store,
        SubmitText {
            project_id: project.id,
            text: input.text,
            attachments: Vec::new(),
        },
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(SayResponse { message, project }))
}

async fn care_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let care = input.value.parse::<CareLevel>().map_err(|error| {
        ApiError(
            StatusCode::BAD_REQUEST,
            CommandError {
                message: error.to_string(),
            },
        )
    })?;
    let project =
        crewdeck_core::set_project_care(&state.store, Path::new(&input.project_path), care)
            .await
            .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

async fn worker_location_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let location = input.value.parse::<WorkerLocation>().map_err(|error| {
        ApiError(
            StatusCode::BAD_REQUEST,
            CommandError {
                message: error.to_string(),
            },
        )
    })?;
    let project = crewdeck_core::set_project_worker_location(
        &state.store,
        Path::new(&input.project_path),
        location,
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

async fn finish_mode_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let mode = input.value.parse::<FinishMode>().map_err(|error| {
        ApiError(
            StatusCode::BAD_REQUEST,
            CommandError {
                message: error.to_string(),
            },
        )
    })?;
    let project =
        crewdeck_core::set_project_finish_mode(&state.store, Path::new(&input.project_path), mode)
            .await
            .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

async fn reviewer_model_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let model = if input.value == "auto" {
        None
    } else {
        Some(input.value)
    };
    let project = crewdeck_core::set_project_reviewer_model(
        &state.store,
        Path::new(&input.project_path),
        model,
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

async fn builder_model_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let project = crewdeck_core::set_project_builder_model(
        &state.store,
        Path::new(&input.project_path),
        Some(input.value).filter(|model| model != AUTOMATIC),
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

async fn crew_agent_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ProjectSettingRequest>,
) -> Result<Json<Project>, ApiError> {
    control_auth(&headers, &state.token)?;
    let agent = input.value.parse::<AgentKind>().map_err(|error| {
        ApiError(
            StatusCode::BAD_REQUEST,
            CommandError {
                message: error.to_string(),
            },
        )
    })?;
    let project =
        crewdeck_core::set_project_crew_agent(&state.store, Path::new(&input.project_path), agent)
            .await
            .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(project))
}

fn parse_agent(value: &str) -> Result<AgentKind, ApiError> {
    value.parse::<AgentKind>().map_err(|error| {
        ApiError(
            StatusCode::BAD_REQUEST,
            CommandError {
                message: error.to_string(),
            },
        )
    })
}

async fn assistant_agent_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AppSettingRequest>,
) -> Result<StatusCode, ApiError> {
    control_auth(&headers, &state.token)?;
    let agent = parse_agent(&input.value)?;
    crewdeck_core::set_assistant_agent(&state.store, agent)
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    state.assistant_changed.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

async fn reviewer_agent_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AppSettingRequest>,
) -> Result<StatusCode, ApiError> {
    control_auth(&headers, &state.token)?;
    let agent = match input.value.as_str() {
        AUTOMATIC => None,
        value => Some(parse_agent(value)?),
    };
    crewdeck_core::set_reviewer_agent(&state.store, agent)
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn answer_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<AnswerRequest>,
) -> Result<Json<Card>, ApiError> {
    control_auth(&headers, &state.token)?;
    let card_id = input.card_id;
    let card = crewdeck_core::read(&state.store, move |reader| reader.card(card_id))
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?
        .ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                CommandError {
                    message: format!("card {card_id} not found"),
                },
            )
        })?;
    let option_id = match card.shape {
        CardShape::Note if input.choice == "ack" => None,
        _ => Some(input.choice),
    };
    let (card, _) = crewdeck_core::answer_card(
        &state.store,
        AnswerCard {
            card_id,
            option_id,
            note: None,
        },
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(card))
}

async fn create_schedule_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<CreateScheduleRequest>,
) -> Result<Json<CreateScheduleResponse>, ApiError> {
    control_auth(&headers, &state.token)?;
    let project = crewdeck_core::ensure_project(&state.store, Path::new(&input.project_path))
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    let schedule = crewdeck_core::create_schedule(
        &state.store,
        CreateSchedule {
            project_id: project.id,
            name: input.name,
            text: input.text,
            rule: input.rule,
        },
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(CreateScheduleResponse { schedule, project }))
}

async fn set_schedule_paused(
    state: &ControlState,
    headers: &HeaderMap,
    schedule_id: ScheduleId,
    paused: bool,
) -> Result<Json<Schedule>, ApiError> {
    control_auth(headers, &state.token)?;
    let schedule = crewdeck_core::set_schedule_paused(
        &state.store,
        SetSchedulePaused {
            schedule_id,
            paused,
        },
    )
    .await
    .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(schedule))
}

async fn pause_schedule_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ScheduleRequest>,
) -> Result<Json<Schedule>, ApiError> {
    set_schedule_paused(&state, &headers, input.schedule_id, true).await
}

async fn resume_schedule_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ScheduleRequest>,
) -> Result<Json<Schedule>, ApiError> {
    set_schedule_paused(&state, &headers, input.schedule_id, false).await
}

async fn delete_schedule_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(input): Json<ScheduleRequest>,
) -> Result<StatusCode, ApiError> {
    control_auth(&headers, &state.token)?;
    crewdeck_core::delete_schedule(&state.store, input.schedule_id)
        .await
        .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn unless_client_leaves<T: Send + 'static>(
    work: impl Future<Output = Result<T, CommandError>> + Send + 'static,
) -> Result<Json<T>, ApiError> {
    let failed = |status, message: String| ApiError(status, CommandError { message });
    match tokio::spawn(work).await {
        Ok(Ok(done)) => Ok(Json(done)),
        Ok(Err(error)) => Err(ApiError(StatusCode::BAD_REQUEST, error)),
        Err(error) => Err(failed(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())),
    }
}

pub(crate) async fn ask<T: DeserializeOwned>(
    data_dir: &Path,
    path: &str,
    input: &impl Serialize,
    wait: Duration,
) -> Result<T, String> {
    let control = require_running_core(data_dir).await?;
    ask_core(&control, path, input, wait).await
}

pub(crate) async fn ask_core<T: DeserializeOwned>(
    control: &Control,
    path: &str,
    input: &impl Serialize,
    wait: Duration,
) -> Result<T, String> {
    let late = |error: reqwest::Error| late_request_error(&error, wait);
    let response = client()?
        .post(format!("{}{path}", control.url))
        .timeout(wait)
        .bearer_auth(&control.token)
        .json(input)
        .send()
        .await
        .map_err(late)?;
    checked_response(response).await?.json().await.map_err(late)
}

async fn say(data_dir: &Path, project: Option<PathBuf>, text: &str) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let project_path = absolute_project_path(project)?;
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Request<'a> {
        project_path: String,
        text: &'a str,
    }
    let response = client()?
        .post(format!("{}/say", control.url))
        .bearer_auth(&control.token)
        .json(&Request { project_path, text })
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    let response = checked_response(response).await?;
    let body: SayResponse = response
        .json()
        .await
        .map_err(|error| request_error(&error))?;
    println!(
        "sent message {} to the assistant for project {}",
        body.message.id, body.project.name
    );
    Ok(())
}

async fn answer(data_dir: &Path, card_id: &str, choice: &str) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let card_id: CardId = card_id
        .parse()
        .map_err(|error| format!("card id {card_id} is not a valid id: {error}"))?;
    let response = client()?
        .post(format!("{}/answer", control.url))
        .bearer_auth(&control.token)
        .json(&AnswerRequest {
            card_id,
            choice: choice.to_owned(),
        })
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    let response = checked_response(response).await?;
    let card: Card = response
        .json()
        .await
        .map_err(|error| request_error(&error))?;
    println!("answered card {} with {choice}", card.id);
    Ok(())
}

async fn care(data_dir: &Path, project: Option<PathBuf>, level: &str) -> Result<(), String> {
    level
        .parse::<CareLevel>()
        .map_err(|error| format!("care must be quick or default: {error}"))?;
    let project = set_project_setting(data_dir, project, "care", level).await?;
    println!("project {} care is now {}", project.name, project.care);
    Ok(())
}

async fn worker_location(
    data_dir: &Path,
    project: Option<PathBuf>,
    location: &str,
) -> Result<(), String> {
    location
        .parse::<WorkerLocation>()
        .map_err(|error| format!("worker-location must be local or cloud: {error}"))?;
    let project = set_project_setting(data_dir, project, "worker-location", location).await?;
    println!(
        "project {} worker location is now {}",
        project.name, project.worker_location
    );
    Ok(())
}

async fn finish_mode(
    data_dir: &Path,
    project: Option<PathBuf>,
    mode: FinishMode,
) -> Result<(), String> {
    let project = set_project_setting(data_dir, project, "finish-mode", mode.as_str()).await?;
    let how = match project.finish_mode {
        FinishMode::Land => "land; finished work merges on this computer and nothing is pushed",
        FinishMode::PullRequest => {
            "pull-request; each finished and reviewed task branch is pushed to origin and opened as a pull request"
        }
    };
    println!("project {} finish mode is now {how}", project.name);
    Ok(())
}

async fn reviewer_model(
    data_dir: &Path,
    project: Option<PathBuf>,
    model: &str,
) -> Result<(), String> {
    let project = set_project_setting(data_dir, project, "reviewer-model", model).await?;
    let model = project.reviewer_model.as_deref().unwrap_or("automatic");
    println!("project {} reviewer model is now {model}", project.name);
    Ok(())
}

async fn builder_model(
    data_dir: &Path,
    project: Option<PathBuf>,
    model: Option<&str>,
) -> Result<(), String> {
    let (project, verb) = match model {
        Some(model) => (
            set_project_setting(data_dir, project, "builder-model", model).await?,
            "is now",
        ),
        None => (shown_project(data_dir, project).await?, "is"),
    };
    let model = project
        .claude_builder_model
        .as_deref()
        .map_or_else(|| "automatic".to_owned(), clean_line);
    let unused = if project.crew_agent == AgentKind::Claude {
        String::new()
    } else {
        format!(
            "; it is used when the crew agent is claude, and now it is {}",
            project.crew_agent
        )
    };
    println!(
        "project {} Claude builder model {verb} {model}{unused}",
        project.name
    );
    Ok(())
}

async fn crew_agent(
    data_dir: &Path,
    project: Option<PathBuf>,
    agent: Option<&str>,
) -> Result<(), String> {
    if let Some(agent) = agent {
        agent
            .parse::<AgentKind>()
            .map_err(|error| format!("crew agent must be devin, claude, or codex: {error}"))?;
        let project = set_project_setting(data_dir, project, "crew-agent", agent).await?;
        println!(
            "project {} crew agent is now {}",
            project.name, project.crew_agent
        );
        return Ok(());
    }
    let project = shown_project(data_dir, project).await?;
    println!(
        "project {} crew agent is {}",
        project.name, project.crew_agent
    );
    Ok(())
}

async fn shown_project(data_dir: &Path, project: Option<PathBuf>) -> Result<Project, String> {
    let path = match project {
        Some(path) => path,
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    let root = crewdeck_git::repo_root(&path)
        .await
        .map_err(|error| error.to_string())?;
    let root = root.to_string_lossy().into_owned();
    read_snapshot(data_dir)
        .await?
        .projects
        .into_iter()
        .find(|project| project.repo_path == root)
        .ok_or_else(|| format!("no project is registered for {root}"))
}

async fn assistant_agent(data_dir: &Path, agent: Option<&str>) -> Result<(), String> {
    if let Some(agent) = agent {
        limited_agent("assistant agent must be devin or claude", agent)?;
        set_app_setting(data_dir, "assistant-agent", agent).await?;
        println!("the assistant agent is now {agent}");
        return Ok(());
    }
    match read_settings(data_dir).await? {
        Some(StoredSettings {
            assistant_agent: Some(agent),
            ..
        }) => println!("the assistant agent is {agent}"),
        _ => println!("the assistant agent is not chosen yet; crewdeck chooses it at first start"),
    }
    Ok(())
}

async fn reviewer_agent(data_dir: &Path, agent: Option<&str>) -> Result<(), String> {
    if let Some(agent) = agent {
        if agent != AUTOMATIC {
            limited_agent("reviewer agent must be auto, devin or claude", agent)?;
        }
        set_app_setting(data_dir, "reviewer-agent", agent).await?;
        println!("the reviewer agent is now {agent}");
        return Ok(());
    }
    let settings = read_settings(data_dir).await?;
    let chosen = settings.as_ref().and_then(|found| found.reviewer_agent);
    let used = crewdeck_types::reviewer_agent(
        chosen,
        settings.as_ref().and_then(|found| found.assistant_agent),
    );
    match chosen {
        Some(agent) => println!("the reviewer agent is {agent}"),
        None => println!("the reviewer agent is auto; it uses {used}, like the assistant"),
    }
    Ok(())
}

fn limited_agent(rule: &str, agent: &str) -> Result<(), String> {
    match agent.parse::<AgentKind>() {
        Ok(agent) if crewdeck_types::can_run_limited(agent) => Ok(()),
        _ => Err(format!("{rule}: {agent}")),
    }
}

async fn set_app_setting(data_dir: &Path, endpoint: &str, value: &str) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let response = client()?
        .post(format!("{}/{endpoint}", control.url))
        .bearer_auth(&control.token)
        .json(&AppSettingRequest {
            value: value.to_owned(),
        })
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    checked_response(response).await.map(|_| ())
}

async fn read_settings(data_dir: &Path) -> Result<Option<StoredSettings>, String> {
    let database = data_dir.join(crewdeck_core::DB_FILE);
    if !database.exists() {
        return Ok(None);
    }
    tokio::task::spawn_blocking(move || Reader::open(&database)?.settings())
        .await
        .map_err(|error| error.to_string())?
        .map(Some)
        .map_err(|error| error.to_string())
}

async fn set_project_setting(
    data_dir: &Path,
    project: Option<PathBuf>,
    endpoint: &str,
    value: &str,
) -> Result<Project, String> {
    let control = require_running_core(data_dir).await?;
    let project_path = absolute_project_path(project)?;
    let response = client()?
        .post(format!("{}/{endpoint}", control.url))
        .bearer_auth(&control.token)
        .json(&ProjectSettingRequest {
            project_path,
            value: value.to_owned(),
        })
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    let response = checked_response(response).await?;
    response.json().await.map_err(|error| request_error(&error))
}

async fn schedule(
    data_dir: &Path,
    project: Option<PathBuf>,
    command: ScheduleCommand,
) -> Result<(), String> {
    match command {
        ScheduleCommand::Create {
            name,
            days,
            at,
            timezone,
            text,
        } => {
            let timezone = match timezone {
                Some(timezone) => timezone,
                None => system_time_zone()?,
            };
            let rule = ScheduleRule::parse(&days, &at, &timezone).map_err(|error| error.0)?;
            let control = require_running_core(data_dir).await?;
            let project_path = absolute_project_path(project)?;
            let response = client()?
                .post(format!("{}/schedules/create", control.url))
                .bearer_auth(&control.token)
                .json(&CreateScheduleRequest {
                    project_path,
                    name,
                    text,
                    rule,
                })
                .send()
                .await
                .map_err(|error| request_error(&error))?;
            let response = checked_response(response).await?;
            let body: CreateScheduleResponse = response
                .json()
                .await
                .map_err(|error| request_error(&error))?;
            println!(
                "created schedule {} for project {}: {}; next run {}",
                body.schedule.id,
                clean_line(&body.project.name),
                body.schedule.rule.describe(),
                next_run_text(&body.schedule)
            );
            Ok(())
        }
        ScheduleCommand::List { json } => list_schedules(data_dir, project, json).await,
        ScheduleCommand::Pause { schedule_id } => {
            let schedule = change_schedule(data_dir, "pause", &schedule_id).await?;
            println!(
                "paused schedule {} ({})",
                schedule.id,
                clean_line(&schedule.name)
            );
            Ok(())
        }
        ScheduleCommand::Resume { schedule_id } => {
            let schedule = change_schedule(data_dir, "resume", &schedule_id).await?;
            println!(
                "resumed schedule {} ({}); next run {}",
                schedule.id,
                clean_line(&schedule.name),
                next_run_text(&schedule)
            );
            Ok(())
        }
        ScheduleCommand::Delete { schedule_id } => {
            let schedule_id = parse_schedule_id(&schedule_id)?;
            let control = require_running_core(data_dir).await?;
            let response = client()?
                .post(format!("{}/schedules/delete", control.url))
                .bearer_auth(&control.token)
                .json(&ScheduleRequest { schedule_id })
                .send()
                .await
                .map_err(|error| request_error(&error))?;
            checked_response(response).await?;
            println!("deleted schedule {schedule_id}");
            Ok(())
        }
    }
}

fn system_time_zone() -> Result<String, String> {
    jiff::tz::TimeZone::try_system()
        .ok()
        .and_then(|zone| zone.iana_name().map(str::to_owned))
        .ok_or_else(|| {
            "the system time zone has no IANA name; pass --timezone, for example --timezone Europe/Berlin".to_owned()
        })
}

fn parse_schedule_id(text: &str) -> Result<ScheduleId, String> {
    text.parse()
        .map_err(|error| format!("schedule id {text} is not a valid id: {error}"))
}

async fn change_schedule(
    data_dir: &Path,
    endpoint: &str,
    schedule_id: &str,
) -> Result<Schedule, String> {
    let schedule_id = parse_schedule_id(schedule_id)?;
    let control = require_running_core(data_dir).await?;
    let response = client()?
        .post(format!("{}/schedules/{endpoint}", control.url))
        .bearer_auth(&control.token)
        .json(&ScheduleRequest { schedule_id })
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    let response = checked_response(response).await?;
    response.json().await.map_err(|error| request_error(&error))
}

fn next_run_text(schedule: &Schedule) -> String {
    match schedule.next_run_at_ms {
        Some(at_ms) => schedule
            .rule
            .local_time(at_ms)
            .unwrap_or_else(|| at_ms.to_string()),
        None => "none".to_owned(),
    }
}

async fn list_schedules(
    data_dir: &Path,
    project: Option<PathBuf>,
    json: bool,
) -> Result<(), String> {
    let database = data_dir.join(crewdeck_core::DB_FILE);
    let (mut schedules, projects) = if database.exists() {
        tokio::task::spawn_blocking(move || -> Result<_, crewdeck_store::Error> {
            let reader = Reader::open(&database)?;
            Ok((reader.schedules()?, reader.projects()?))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?
    } else {
        (Vec::new(), Vec::new())
    };
    if let Some(project) = project {
        let root = crewdeck_git::repo_root(&project)
            .await
            .map_err(|error| error.to_string())?;
        let root = root.to_string_lossy().into_owned();
        let registered = projects
            .iter()
            .find(|project| project.repo_path == root)
            .ok_or_else(|| format!("no project is registered for {root}"))?;
        let project_id = registered.id;
        schedules.retain(|schedule| schedule.project_id == project_id);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&schedules).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if schedules.is_empty() {
        println!("No schedules.");
        return Ok(());
    }
    for schedule in &schedules {
        let project_name = projects
            .iter()
            .find(|project| project.id == schedule.project_id)
            .map(|project| project.name.as_str())
            .unwrap_or("unknown");
        let state = if schedule.paused { "paused" } else { "active" };
        println!(
            "{}  {}  {}  {}  {}  next run {}",
            schedule.id,
            state,
            clean_line(project_name),
            clean_line(&schedule.name),
            schedule.rule.describe(),
            next_run_text(schedule)
        );
        println!("  text: {}", clean_line(&schedule.text));
    }
    Ok(())
}

async fn tasks(data_dir: &Path, project: Option<PathBuf>, json: bool) -> Result<(), String> {
    let snapshot = read_snapshot(data_dir).await?;
    let snapshot = filter_snapshot(snapshot, project).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot.tasks).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if snapshot.tasks.is_empty() {
        println!("No tasks.");
        return Ok(());
    }
    for task in &snapshot.tasks {
        let project_name = snapshot
            .projects
            .iter()
            .find(|project| project.id == task.project_id)
            .map(|project| project.name.as_str())
            .unwrap_or("unknown");
        println!(
            "{}  {}  {}  {}",
            task.id,
            task.state,
            clean_line(project_name),
            clean_line(&task.title)
        );
    }
    Ok(())
}

async fn task(
    data_dir: &Path,
    _project: Option<PathBuf>,
    task_id: &str,
    json: bool,
) -> Result<(), String> {
    let task_id: TaskId = task_id
        .parse()
        .map_err(|error| format!("task id {task_id} is not a valid id: {error}"))?;
    let database = data_dir.join(crewdeck_core::DB_FILE);
    let detail = tokio::task::spawn_blocking(move || -> Result<_, String> {
        if !database.exists() {
            return Err(format!("task {task_id} not found"));
        }
        let reader = Reader::open(&database).map_err(|error| error.to_string())?;
        let task = reader
            .task(task_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("task {task_id} not found"))?;
        let project = reader
            .project(task.project_id)
            .map_err(|error| error.to_string())?;
        let sessions = reader
            .sessions(task_id)
            .map_err(|error| error.to_string())?;
        let mut events = reader.events(task_id).map_err(|error| error.to_string())?;
        events.retain(|event| !event.combined_review);
        Ok((task, project, sessions, events))
    })
    .await
    .map_err(|error| error.to_string())??;
    let (task, project, sessions, events) = detail;
    let latest_review_record = latest_review(&events, &sessions);
    let review = latest_review_record.map(|(_, review)| review.clone());
    let review_seq = events.iter().rev().find_map(|event| match event.kind {
        TaskEventKind::Reviewed { .. } => Some(event.seq),
        _ => None,
    });
    let request_seq = events.iter().rev().find_map(|event| match event.kind {
        TaskEventKind::ReviewRequested { .. } => Some(event.seq),
        _ => None,
    });
    let pending_request = if request_seq.is_some_and(|seq| Some(seq) > review_seq) {
        latest_review_request(&events).and_then(|(session_id, request)| {
            sessions
                .iter()
                .any(|session| {
                    session.id == session_id
                        && session.state == crewdeck_types::SessionState::Active
                })
                .then(|| request.clone())
        })
    } else {
        None
    };
    if json {
        let output = serde_json::json!({
            "task": task,
            "review": review,
            "reviewRequest": pending_request,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&output).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    let project_name = project
        .as_ref()
        .map(|project| project.name.as_str())
        .unwrap_or("unknown");
    println!(
        "{}  {}  {}  {}",
        task.id,
        task.state,
        clean_line(project_name),
        clean_line(&task.title)
    );
    if let Some(request) = &pending_request {
        let head: String = request.head.chars().take(12).collect();
        println!(
            "review: requested from {} on head {}",
            clean_line(&request.reviewer_model),
            head
        );
        if let Some((reviewer, review)) = latest_review_record {
            println!(
                "previous review: {}",
                clean_line(&review.summary_line(reviewer.agent))
            );
        }
    } else if let Some((reviewer, review)) = latest_review_record {
        println!(
            "review: {}",
            clean_line(&review.summary_line(reviewer.agent))
        );
    } else {
        println!("review: none");
    }
    if let Some(review) = &review {
        println!("  summary: {}", clean_line(&review.summary));
        for finding in &review.findings {
            match finding.line {
                Some(line) => println!(
                    "  finding: {}:{} {}",
                    clean_line(&finding.file),
                    line,
                    clean_line(&finding.note)
                ),
                None => println!(
                    "  finding: {} {}",
                    clean_line(&finding.file),
                    clean_line(&finding.note)
                ),
            }
        }
    }
    Ok(())
}

async fn cards(data_dir: &Path, project: Option<PathBuf>, json: bool) -> Result<(), String> {
    let snapshot = read_snapshot(data_dir).await?;
    let snapshot = filter_snapshot(snapshot, project).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot.open_cards).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if snapshot.open_cards.is_empty() {
        println!("No open cards.");
        return Ok(());
    }
    for card in &snapshot.open_cards {
        let task_title = snapshot
            .tasks
            .iter()
            .find(|task| task.id == card.task_id)
            .map(|task| task.title.as_str())
            .unwrap_or("unknown");
        let kind = match card.shape {
            CardShape::Decision { .. } => "decision",
            CardShape::Note => "note",
        };
        println!(
            "{}  {}  {}  {}",
            card.id,
            kind,
            clean_line(task_title),
            clean_line(&card.title)
        );
        if let CardShape::Decision { options, .. } = &card.shape {
            let rendered = options
                .iter()
                .map(|option| {
                    if option.recommended {
                        format!(
                            "{} ({}) recommended",
                            clean_line(&option.id),
                            clean_line(&option.label)
                        )
                    } else {
                        format!("{} ({})", clean_line(&option.id), clean_line(&option.label))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            println!("  options: {rendered}");
        }
        println!(
            "  body: {}",
            clean_text(&card.body_html).replace('\n', "\n  ")
        );
    }
    Ok(())
}

async fn read_snapshot(data_dir: &Path) -> Result<Snapshot, String> {
    let database = data_dir.join(crewdeck_core::DB_FILE);
    if !database.exists() {
        return Ok(empty_snapshot());
    }
    tokio::task::spawn_blocking(move || Reader::open(&database)?.snapshot())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

async fn filter_snapshot(
    mut snapshot: Snapshot,
    project: Option<PathBuf>,
) -> Result<Snapshot, String> {
    let Some(project) = project else {
        return Ok(snapshot);
    };
    let root = crewdeck_git::repo_root(&project)
        .await
        .map_err(|error| error.to_string())?;
    let root = root.to_string_lossy().into_owned();
    let Some(registered) = snapshot
        .projects
        .iter()
        .find(|project| project.repo_path == root)
    else {
        return Err(format!("no project is registered for {root}"));
    };
    let project_id = registered.id;
    snapshot.tasks.retain(|task| task.project_id == project_id);
    let task_ids = snapshot
        .tasks
        .iter()
        .map(|task| task.id)
        .collect::<std::collections::HashSet<_>>();
    snapshot
        .open_cards
        .retain(|card| task_ids.contains(&card.task_id));
    Ok(snapshot)
}

pub(crate) enum NoCore {
    NotRunning(String),
    WithoutControl(String),
    Failed(String),
}

async fn require_running_core(data_dir: &Path) -> Result<Control, String> {
    running_core(data_dir).await.map_err(|error| match error {
        NoCore::NotRunning(message) | NoCore::WithoutControl(message) | NoCore::Failed(message) => {
            message
        }
    })
}

pub(crate) async fn running_core(data_dir: &Path) -> Result<Control, NoCore> {
    let not_running = || {
        NoCore::NotRunning(format!(
            "no crewdeck core is running with data folder {}; start one with crewdeck-cli run",
            data_dir.display()
        ))
    };
    if !data_dir.exists() {
        return Err(not_running());
    }
    match DataDirLock::acquire(data_dir) {
        Ok(lock) => {
            drop(lock);
            Err(not_running())
        }
        Err(crewdeck_core::Error::Busy(_)) => read_control(data_dir).await,
        Err(error) => Err(NoCore::Failed(error.to_string())),
    }
}

async fn read_control(data_dir: &Path) -> Result<Control, NoCore> {
    let path = data_dir.join(CONTROL_FILE);
    let client = client().map_err(NoCore::Failed)?;
    let deadline = Instant::now() + CONTROL_WAIT;
    loop {
        match fs::read_to_string(&path) {
            Ok(text) => {
                if let Ok(control) = serde_json::from_str::<Control>(&text)
                    && control_answers(&client, &control).await
                {
                    return Ok(control);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(NoCore::Failed(format!(
                    "the control file for data folder {} is unavailable: {error}",
                    data_dir.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            return Err(NoCore::WithoutControl(format!(
                "crewdeck is already running on this data folder ({}) without a CLI control server; use the desktop app, or close it and start crewdeck-cli run",
                data_dir.display()
            )));
        }
        tokio::time::sleep(CONTROL_POLL).await;
    }
}

async fn control_answers(client: &reqwest::Client, control: &Control) -> bool {
    client
        .get(format!("{}/ping", control.url))
        .bearer_auth(&control.token)
        .timeout(CONTROL_PROBE_TIMEOUT)
        .send()
        .await
        .is_ok_and(|response| response.status() == StatusCode::NO_CONTENT)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(CONTROL_ANSWER_WAIT)
        .build()
        .map_err(|error| error.to_string())
}

fn request_error(error: &reqwest::Error) -> String {
    late_request_error(error, CONTROL_ANSWER_WAIT)
}

fn late_request_error(error: &reqwest::Error, wait: Duration) -> String {
    if error.is_timeout() {
        return format!(
            "the crewdeck core did not answer within {} seconds; the request may still have been carried out, so check before you repeat it",
            wait.as_secs()
        );
    }
    if let Some(cause) = std::error::Error::source(error)
        && cause.is::<serde_json::Error>()
    {
        return format!(
            "the crewdeck core carried out the request, but its answer could not be read: {cause}"
        );
    }
    format!(
        "the connection to the crewdeck core failed: {}",
        crewdeck_crew::error_chain(error)
    )
}

async fn checked_response(response: reqwest::Response) -> Result<reqwest::Response, String> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    match response.json::<CommandError>().await {
        Ok(error) => Err(error.message),
        Err(_) => Err(format!("the control server returned {status}")),
    }
}

fn absolute_project_path(project: Option<PathBuf>) -> Result<String, String> {
    let path = match project {
        Some(path) => path,
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

fn empty_snapshot() -> Snapshot {
    Snapshot {
        last_seq: 0,
        projects: Vec::new(),
        tasks: Vec::new(),
        task_keys: Vec::new(),
        open_cards: Vec::new(),
        activity: Vec::new(),
        exchange: None,
    }
}

fn clean_text(text: &str) -> String {
    let mut clean = String::new();
    for character in text.chars() {
        if character == '\n' || !character.is_control() {
            clean.push(character);
        } else {
            clean.push_str(&format!("\\u{{{:x}}}", u32::from(character)));
        }
    }
    clean
}

fn clean_line(text: &str) -> String {
    let mut clean = String::new();
    for character in text.chars() {
        match character {
            '\n' => clean.push_str("\\n"),
            '\r' => clean.push_str("\\r"),
            '\t' => clean.push_str("\\t"),
            character if character.is_control() => {
                clean.push_str(&format!("\\u{{{:x}}}", u32::from(character)));
            }
            character => clean.push(character),
        }
    }
    clean
}

fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or("").to_owned()
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    const READ_COMMANDS: [&str; 3] = ["tasks", "task", "cards"];
    const READ_WITHOUT_VALUE_COMMANDS: [&str; 4] = [
        "builder-model",
        "crew-agent",
        "assistant-agent",
        "reviewer-agent",
    ];

    fn acts_as_user(path: &[&str], command: &clap::Command, all_values: bool) -> bool {
        let mut line = vec!["crewdeck-cli".to_owned()];
        line.extend(path.iter().map(|name| (*name).to_owned()));
        for argument in command.get_arguments() {
            if argument.is_required_set() || all_values && argument.is_positional() {
                line.extend(argument.get_long().map(|name| format!("--{name}")));
                let accepted = argument.get_possible_values();
                line.push(
                    accepted
                        .first()
                        .map_or("1", |value| value.get_name())
                        .to_owned(),
                );
            }
        }
        let cli = Cli::try_parse_from(&line).unwrap_or_else(|error| panic!("{line:?}: {error}"));
        cli.command.acts_as_user()
    }

    #[test]
    fn only_the_reading_commands_do_not_act_as_the_user() {
        let cli = Cli::command();
        let mut names = Vec::new();
        for command in cli.get_subcommands() {
            let name = command.get_name();
            names.push(name);
            if command.has_subcommands() {
                for action in command.get_subcommands() {
                    let path = [name, action.get_name()];
                    let acts = acts_as_user(&path, action, false);
                    let reads = [
                        ["schedule", "list"],
                        ["check", "list"],
                        ["second-target", "show"],
                    ]
                    .contains(&path);
                    assert_eq!(acts, !reads, "{path:?}");
                }
                continue;
            }
            let reads = READ_COMMANDS.contains(&name);
            let reads_without_value = READ_WITHOUT_VALUE_COMMANDS.contains(&name);
            assert_eq!(acts_as_user(&[name], command, true), !reads, "{name}");
            assert_eq!(
                acts_as_user(&[name], command, false),
                !reads && !reads_without_value,
                "{name}"
            );
        }
        for name in READ_COMMANDS.iter().chain(&READ_WITHOUT_VALUE_COMMANDS) {
            assert!(names.contains(name), "{name}");
        }
    }

    #[tokio::test]
    async fn a_core_that_never_answers_is_told_apart_from_a_lost_connection() {
        let silent = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = silent.local_addr().unwrap();
        let error = client()
            .unwrap()
            .get(format!("http://{address}/say"))
            .timeout(Duration::from_millis(100))
            .send()
            .await
            .unwrap_err();
        let text = request_error(&error);
        assert!(text.contains("did not answer within 30 seconds"), "{text}");

        drop(silent);
        let error = client()
            .unwrap()
            .get(format!("http://{address}/say"))
            .send()
            .await
            .unwrap_err();
        let text = request_error(&error);
        assert!(
            text.starts_with("the connection to the crewdeck core failed: "),
            "{text}"
        );
    }

    async fn read_error(answer: &'static str) -> String {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let core = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while std::io::BufRead::read_line(&mut request, &mut line).unwrap() > 2 {
                line.clear();
            }
            stream.write_all(answer.as_bytes()).unwrap();
        });
        let response = client()
            .unwrap()
            .get(format!("http://{address}/say"))
            .send()
            .await
            .unwrap();
        let error = response.json::<SayResponse>().await.err().unwrap();
        core.join().unwrap();
        request_error(&error)
    }

    #[tokio::test]
    async fn an_unreadable_answer_is_told_apart_from_a_connection_lost_in_the_body() {
        let text = read_error("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
        assert!(
            text.starts_with(
                "the crewdeck core carried out the request, but its answer could not be read: missing field"
            ),
            "{text}"
        );
        assert_eq!(text.lines().count(), 1, "{text}");

        let text = read_error("HTTP/1.1 200 OK\r\ncontent-length: 20\r\n\r\n{}").await;
        assert!(
            text.starts_with("the connection to the crewdeck core failed: "),
            "{text}"
        );
    }
}
