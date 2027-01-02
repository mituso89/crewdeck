mod checks;
mod code_hosts;
mod connect;
mod copies;
mod hooks;
mod installed;
mod moving;
mod second_targets;
mod service;
mod service_keys;
mod tickets;

use std::collections::HashSet;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand};
use crewdeck_acp::AgentProfile;
use crewdeck_core::{
    AgentProfiles, AssistantEvent, AssistantSeat, AwakeKeeper, CONTROL_FILE, Control, Core,
    CoreParts, DOOR_PING_PATH, DOOR_REQUEST_PATH, DataDirLock, Door, Host, KEYS_IN_MEMORY_NOTICE,
    RemoteAccess, SystemAwake, WorkHere, inside_wsl, remove_old_control_files, system_secret_store,
    watch_work,
};
use crewdeck_store::{Reader, Store, StoredSettings};
use crewdeck_types::{
    AGENT_SESSION_VAR, AddProject, AgentKind, AnswerCard, AppSwitch, CHECK_MINUTES, CardId,
    CardShape, CareLevel, CommandError, CoreAnswer, CoreCommand, CoreReply, CoreRequest,
    CreateSchedule, FinishMode, HookEvent, HookKind, Keys, NotificationProblem, Project, ProjectId,
    RequestId, Schedule, ScheduleId, ScheduleRule, SetAppSwitch, SetAssistantAgent, SetFinishMode,
    SetProjectAgent, SetProjectBuilderModel, SetProjectCare, SetProjectReviewerModel,
    SetReviewerAgent, SetSchedulePaused, SetWorkerLocation, SettingsView, Snapshot, SubmitText,
    TaskEventKind, TaskId, WorkerLocation, keys_stay_in_memory, latest_review,
    latest_review_request,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{broadcast, mpsc, watch};

use copies::CopiesCommand;
use second_targets::SecondTargetCommand;
use tickets::TicketsCommand;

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
const CONTROL_POLL: Duration = Duration::from_millis(25);
const CONTROL_WAIT: Duration = Duration::from_secs(5);
const CONTROL_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const CONTROL_ANSWER_WAIT: Duration = Duration::from_secs(30);
const OTHER_ANSWER: &str = "the crewdeck core answered something else than it was asked; use the crewdeck-cli of the same version as the running core";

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
    Tickets {
        #[command(subcommand)]
        command: TicketsCommand,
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
    LetComputersIn {
        state: Option<OnOff>,
    },
    Copies {
        #[command(subcommand)]
        command: CopiesCommand,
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
enum OnOff {
    On,
    Off,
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

struct CliHost {
    follow: mpsc::UnboundedSender<bool>,
}

impl Host for CliHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, retry_if_down: bool) {
        let _ = self.follow.send(retry_if_down);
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
            | Self::LetComputersIn { state: Some(_) }
            | Self::CrewAgent { agent: Some(_) }
            | Self::AssistantAgent { agent: Some(_) }
            | Self::ReviewerAgent { agent: Some(_) } => true,
            Self::Check { command } => !matches!(command, CheckCommand::List { .. }),
            Self::Copies { command } => !matches!(command, CopiesCommand::List { .. }),
            Self::SecondTarget { command } => !matches!(command, SecondTargetCommand::Show { .. }),
            Self::Tickets { command } => !matches!(command, TicketsCommand::Show { .. }),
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
            | Self::LetComputersIn { state: None }
            | Self::CrewAgent { agent: None }
            | Self::AssistantAgent { agent: None }
            | Self::ReviewerAgent { agent: None } => false,
        }
    }
}

fn is_agent_session() -> bool {
    std::env::var_os(AGENT_SESSION_VAR).is_some()
}

async fn execute(cli: Cli) -> Result<(), String> {
    if cli.command.acts_as_user() && is_agent_session() {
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
        Command::Tickets { command } => tickets::run(&data_dir, cli.project, command).await,
        Command::ReviewerModel { model } => reviewer_model(&data_dir, cli.project, &model).await,
        Command::BuilderModel { model } => {
            builder_model(&data_dir, cli.project, model.as_deref()).await
        }
        Command::CrewAgent { agent } => crew_agent(&data_dir, cli.project, agent.as_deref()).await,
        Command::AssistantAgent { agent } => assistant_agent(&data_dir, agent.as_deref()).await,
        Command::ReviewerAgent { agent } => reviewer_agent(&data_dir, agent.as_deref()).await,
        Command::LetComputersIn { state } => let_computers_in(&data_dir, state).await,
        Command::Copies { command } => copies::run(&data_dir, command).await,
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
    remove_old_control_files(data_dir).map_err(|error| error.to_string())?;
    let device_id = lock.device_id().map_err(|error| error.to_string())?;
    let store = Arc::new(
        crewdeck_core::open_store(&data_dir.join(crewdeck_core::DB_FILE))
            .map_err(|error| error.to_string())?,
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
    if keys_stay_in_memory() {
        print_error_line!("crewdeck-cli: {KEYS_IN_MEMORY_NOTICE}");
    }
    let (follow, assistant_changed) = mpsc::unbounded_channel();
    let inside_wsl = inside_wsl();
    let core = Arc::new(Core::new(CoreParts {
        store: Arc::clone(&store),
        data_dir: data_dir.to_path_buf(),
        device_id,
        check_root: data_dir.to_path_buf(),
        secrets: system_secret_store(false),
        service_secrets: system_secret_store(inside_wsl),
        profiles,
        check_profiles: AgentKind::ALL
            .into_iter()
            .map(|agent| (agent, AgentProfile::for_agent(agent)))
            .collect(),
        inside_wsl,
        remote_access: RemoteAccess::of_this_computer(inside_wsl),
        host: Arc::new(CliHost { follow }),
    }));
    let mut work = core.copies.work_here();
    let door = Door::open(Arc::clone(&core), device_id)
        .await
        .map_err(|error| error.to_string())?;
    let timers = crewdeck_core::start_timers(Arc::clone(&store));
    let hook_driver = core.hooks.start();
    let keeper = keep_awake(&store);
    let service_keys = Arc::clone(&core.service_keys);
    let mut interrupted = None;
    let seat = crewdeck_core::start_assistant_unless_quit(
        Arc::clone(&store),
        data_dir,
        core.profiles.assistant_runtime(agent),
        core.profiles.crew_runtimes(),
        Keys::new(service_keys),
        async {
            tokio::select! {
                biased;
                stopped = &mut stop => interrupted = Some(stopped),
                () = work.until_stopped() => {}
            }
        },
    )
    .await;
    let (quit, quit_requested) = watch::channel(false);
    let mut follower = None;
    if let Some(seat) = seat {
        report_startup(&seat);
        follower = Some(tokio::spawn(follow_assistant_setting(
            seat,
            Arc::clone(&core),
            work,
            assistant_changed,
            quit_requested,
        )));
    } else {
        drop(work);
        if interrupted.is_none() {
            print_taken_over(&core).await;
        }
    }
    if interrupted.is_none() {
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
    if let Some(keeper) = keeper {
        keeper.stop();
    }
    door.close().await;
    core.checks.stop().await;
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

async fn print_taken_over(core: &Core) {
    print_line!(
        "another computer took over the work of this one, so the assistant and the crewmates stop here"
    );
    match core.copies.view().await {
        Ok(copies) => {
            if let Some(what) = copies.earlier_work {
                print_line!("{}", clean_line(&what));
            }
        }
        Err(error) => print_error_line!("crewdeck-cli: {}", error.message),
    }
}

async fn follow_assistant_setting(
    mut seat: AssistantSeat,
    core: Arc<Core>,
    mut work: WorkHere,
    mut changed: mpsc::UnboundedReceiver<bool>,
    mut quit: watch::Receiver<bool>,
) {
    let mut printer = seat
        .subscribe()
        .map(|events| tokio::spawn(print_events(events)));
    loop {
        core.set_crew(seat.crew());
        let asked = tokio::select! {
            biased;
            _ = quit.wait_for(|quit| *quit) => break,
            () = work.until_stopped() => None,
            Some(retry_if_down) = changed.recv() => Some(retry_if_down),
        };
        let Some(mut retry_if_down) = asked else {
            print_taken_over(&core).await;
            break;
        };
        while let Ok(retry) = changed.try_recv() {
            retry_if_down |= retry;
        }
        let mut restarted = match seat
            .follow_setting(&core.store, &core.profiles, quit.clone())
            .await
        {
            Ok(restarted) => restarted,
            Err(error) => {
                print_error_line!(
                    "crewdeck-cli: the assistant setting could not be read: {}",
                    error.message
                );
                continue;
            }
        };
        if retry_if_down && !restarted && seat.is_down() && !*quit.borrow() {
            let runtime = core.profiles.assistant_runtime(seat.agent());
            let mut quitting = quit.clone();
            let quitting_core = Arc::clone(&core);
            let retried = seat
                .retry_if_down_unless_quit(
                    Arc::clone(&core.store),
                    runtime,
                    core.profiles.crew_runtimes(),
                    async move {
                        let _ = quitting.wait_for(|quit| *quit).await.is_ok();
                        quitting_core.set_crew(None);
                    },
                )
                .await;
            let Some(retried) = retried else {
                return;
            };
            seat = retried;
            restarted = true;
        }
        if restarted {
            print_line!("the assistant now runs on {}", seat.agent());
            if let Some(reason) = seat.down_reason() {
                print_error_line!("crewdeck-cli: the assistant is down: {reason}");
            }
            print_first_session(&seat);
            printer = seat
                .subscribe()
                .map(|events| tokio::spawn(print_events(events)));
        }
    }
    core.set_crew(None);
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

pub(crate) async fn ask(
    data_dir: &Path,
    command: CoreCommand,
    wait: Duration,
) -> Result<CoreAnswer, String> {
    let control = require_running_core(data_dir).await?;
    send(&control, command, wait).await
}

pub(crate) async fn send(
    control: &Control,
    command: CoreCommand,
    wait: Duration,
) -> Result<CoreAnswer, String> {
    let request = CoreRequest {
        id: RequestId::new(),
        device_id: control.device_id,
        command,
    };
    match post_to_door(control, DOOR_REQUEST_PATH, &request, wait).await? {
        CoreReply::Done { answer } => Ok(answer),
        CoreReply::AlreadyDone { .. } | CoreReply::Unfinished { .. } => {
            Err("the crewdeck core already had a request with this number; check before you repeat the command".to_owned())
        }
    }
}

pub(crate) async fn post_to_door<T: DeserializeOwned>(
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

pub(crate) async fn change_settings(
    control: &Control,
    command: CoreCommand,
    wait: Duration,
) -> Result<SettingsView, String> {
    match send(control, command, wait).await? {
        CoreAnswer::Settings(settings) => Ok(settings),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
}

async fn project_root(project: Option<PathBuf>) -> Result<String, String> {
    let path = match project {
        Some(path) => path,
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let root = crewdeck_git::repo_root(&path)
        .await
        .map_err(|error| error.to_string())?;
    Ok(root.to_string_lossy().into_owned())
}

pub(crate) async fn read_database<T, F>(data_dir: &Path, query: F) -> Result<Option<T>, String>
where
    T: Send + 'static,
    F: FnOnce(&Reader) -> Result<T, crewdeck_store::Error> + Send + 'static,
{
    let database = data_dir.join(crewdeck_core::DB_FILE);
    if !database.exists() {
        return Ok(None);
    }
    tokio::task::spawn_blocking(move || query(&Reader::open(&database)?))
        .await
        .map_err(|error| error.to_string())?
        .map(Some)
        .map_err(|error| error.to_string())
}

async fn project_at(data_dir: &Path, root: &str) -> Result<Option<Project>, String> {
    let projects = read_database(data_dir, Reader::projects).await?;
    Ok(projects
        .into_iter()
        .flatten()
        .find(|project| project.repo_path == root))
}

pub(crate) async fn registered_project(
    data_dir: &Path,
    project: Option<PathBuf>,
) -> Result<Project, String> {
    let root = project_root(project).await?;
    project_at(data_dir, &root)
        .await?
        .ok_or_else(|| format!("no project is registered for {root}"))
}

pub(crate) async fn ensure_project(
    data_dir: &Path,
    control: &Control,
    project: Option<PathBuf>,
) -> Result<Project, String> {
    let root = project_root(project).await?;
    if let Some(project) = project_at(data_dir, &root).await? {
        return Ok(project);
    }
    let add = CoreCommand::AddProject(AddProject { path: root.clone() });
    let added = change_settings(control, add, CONTROL_ANSWER_WAIT).await;
    if let Some(project) = project_at(data_dir, &root).await? {
        return Ok(project);
    }
    added?;
    Err(format!("no project is registered for {root}"))
}

async fn say(data_dir: &Path, project: Option<PathBuf>, text: &str) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let project = ensure_project(data_dir, &control, project).await?;
    let input = SubmitText {
        project_id: project.id,
        text: text.to_owned(),
        attachments: Vec::new(),
    };
    let sent = send(
        &control,
        CoreCommand::SubmitText(input),
        CONTROL_ANSWER_WAIT,
    )
    .await?;
    let CoreAnswer::Message(message) = sent else {
        return Err(OTHER_ANSWER.to_owned());
    };
    println!(
        "sent message {} to the assistant for project {}",
        message.id, project.name
    );
    Ok(())
}

async fn answer(data_dir: &Path, card_id: &str, choice: &str) -> Result<(), String> {
    let control = require_running_core(data_dir).await?;
    let card_id: CardId = card_id
        .parse()
        .map_err(|error| format!("card id {card_id} is not a valid id: {error}"))?;
    let card = read_database(data_dir, move |reader| reader.card(card_id))
        .await?
        .flatten();
    let is_note = card.is_some_and(|card| card.shape == CardShape::Note);
    let input = AnswerCard {
        card_id,
        option_id: (!(is_note && choice == "ack")).then(|| choice.to_owned()),
        note: None,
    };
    let answered = send(
        &control,
        CoreCommand::AnswerCard(input),
        CONTROL_ANSWER_WAIT,
    )
    .await?;
    let CoreAnswer::Card(card) = answered else {
        return Err(OTHER_ANSWER.to_owned());
    };
    println!("answered card {} with {choice}", card.id);
    Ok(())
}

fn remote_access() -> RemoteAccess {
    RemoteAccess::of_this_computer(inside_wsl())
}

async fn let_computers_in(data_dir: &Path, state: Option<OnOff>) -> Result<(), String> {
    let on = match state {
        Some(state) => {
            let input = SetAppSwitch {
                switch: AppSwitch::LetComputersIn,
                on: matches!(state, OnOff::On),
            };
            let control = require_running_core(data_dir).await?;
            let change = CoreCommand::SetAppSwitch(input);
            change_settings(&control, change, CONTROL_ANSWER_WAIT)
                .await?
                .let_computers_in
        }
        None => read_settings(data_dir)
            .await?
            .is_some_and(|settings| settings.let_computers_in),
    };
    if on {
        remote_access().require().await.map_err(|error| {
            format!(
                "the setting is on, but other computers are not let in: {}",
                error.message
            )
        })?;
        println!("other computers that can sign in here over SSH as you are let in");
    } else {
        println!("other computers are not let in");
    }
    Ok(())
}

async fn care(data_dir: &Path, project: Option<PathBuf>, level: &str) -> Result<(), String> {
    let care = level
        .parse::<CareLevel>()
        .map_err(|error| format!("care must be quick or default: {error}"))?;
    let project = change_project(data_dir, project, |project_id| {
        CoreCommand::SetProjectCare(SetProjectCare { project_id, care })
    })
    .await?;
    println!("project {} care is now {}", project.name, project.care);
    Ok(())
}

async fn worker_location(
    data_dir: &Path,
    project: Option<PathBuf>,
    location: &str,
) -> Result<(), String> {
    let worker_location = location
        .parse::<WorkerLocation>()
        .map_err(|error| format!("worker-location must be local or cloud: {error}"))?;
    let project = change_project(data_dir, project, |project_id| {
        CoreCommand::SetProjectWorkerLocation(SetWorkerLocation {
            project_id,
            worker_location,
        })
    })
    .await?;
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
    let project = change_project(data_dir, project, |project_id| {
        CoreCommand::SetProjectFinishMode(SetFinishMode {
            project_id,
            finish_mode: mode,
        })
    })
    .await?;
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
    let model = chosen_model(model);
    let project = change_project(data_dir, project, |project_id| {
        CoreCommand::SetProjectReviewerModel(SetProjectReviewerModel { project_id, model })
    })
    .await?;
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
            change_project(data_dir, project, |project_id| {
                CoreCommand::SetProjectBuilderModel(SetProjectBuilderModel {
                    project_id,
                    model: chosen_model(model),
                })
            })
            .await?,
            "is now",
        ),
        None => (registered_project(data_dir, project).await?, "is"),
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
        let agent = agent
            .parse::<AgentKind>()
            .map_err(|error| format!("crew agent must be devin, claude, or codex: {error}"))?;
        let control = require_running_core(data_dir).await?;
        let project_id = registered_project(data_dir, project).await?.id;
        let change = CoreCommand::SetProjectAgent(SetProjectAgent { project_id, agent });
        let settings = change_settings(&control, change, CONTROL_ANSWER_WAIT).await?;
        let project = project_of(settings, project_id)?;
        println!(
            "project {} crew agent is now {}",
            project.name, project.crew_agent
        );
        return Ok(());
    }
    let project = registered_project(data_dir, project).await?;
    println!(
        "project {} crew agent is {}",
        project.name, project.crew_agent
    );
    Ok(())
}

fn chosen_model(model: &str) -> Option<String> {
    (model != AUTOMATIC).then(|| model.to_owned())
}

fn project_of(settings: SettingsView, project_id: ProjectId) -> Result<Project, String> {
    settings
        .projects
        .into_iter()
        .find(|project| project.id == project_id)
        .ok_or_else(|| OTHER_ANSWER.to_owned())
}

async fn change_project(
    data_dir: &Path,
    project: Option<PathBuf>,
    change: impl FnOnce(ProjectId) -> CoreCommand,
) -> Result<Project, String> {
    let control = require_running_core(data_dir).await?;
    let project_id = ensure_project(data_dir, &control, project).await?.id;
    let settings = change_settings(&control, change(project_id), CONTROL_ANSWER_WAIT).await?;
    project_of(settings, project_id)
}

async fn assistant_agent(data_dir: &Path, agent: Option<&str>) -> Result<(), String> {
    if let Some(agent) = agent {
        let input = SetAssistantAgent {
            agent: limited_agent("assistant agent must be devin or claude", agent)?,
        };
        ask(
            data_dir,
            CoreCommand::SetAssistantAgent(input),
            CONTROL_ANSWER_WAIT,
        )
        .await?;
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
        let chosen = (agent != AUTOMATIC)
            .then(|| limited_agent("reviewer agent must be auto, devin or claude", agent))
            .transpose()?;
        let input = SetReviewerAgent { agent: chosen };
        ask(
            data_dir,
            CoreCommand::SetReviewerAgent(input),
            CONTROL_ANSWER_WAIT,
        )
        .await?;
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

fn limited_agent(rule: &str, agent: &str) -> Result<AgentKind, String> {
    match agent.parse::<AgentKind>() {
        Ok(agent) if crewdeck_types::can_run_limited(agent) => Ok(agent),
        _ => Err(format!("{rule}: {agent}")),
    }
}

async fn read_settings(data_dir: &Path) -> Result<Option<StoredSettings>, String> {
    read_database(data_dir, Reader::settings).await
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
            let project = ensure_project(data_dir, &control, project).await?;
            let input = CreateSchedule {
                project_id: project.id,
                name,
                text,
                rule,
            };
            let create = CoreCommand::CreateSchedule(input);
            let created = send(&control, create, CONTROL_ANSWER_WAIT).await?;
            let CoreAnswer::Schedule(schedule) = created else {
                return Err(OTHER_ANSWER.to_owned());
            };
            println!(
                "created schedule {} for project {}: {}; next run {}",
                schedule.id,
                clean_line(&project.name),
                schedule.rule.describe(),
                next_run_text(&schedule)
            );
            Ok(())
        }
        ScheduleCommand::List { json } => list_schedules(data_dir, project, json).await,
        ScheduleCommand::Pause { schedule_id } => {
            let schedule = pause_schedule(data_dir, &schedule_id, true).await?;
            println!(
                "paused schedule {} ({})",
                schedule.id,
                clean_line(&schedule.name)
            );
            Ok(())
        }
        ScheduleCommand::Resume { schedule_id } => {
            let schedule = pause_schedule(data_dir, &schedule_id, false).await?;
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
            let delete = CoreCommand::DeleteSchedule { schedule_id };
            ask(data_dir, delete, CONTROL_ANSWER_WAIT).await?;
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

async fn pause_schedule(
    data_dir: &Path,
    schedule_id: &str,
    paused: bool,
) -> Result<Schedule, String> {
    let input = SetSchedulePaused {
        schedule_id: parse_schedule_id(schedule_id)?,
        paused,
    };
    let change = CoreCommand::SetSchedulePaused(input);
    match ask(data_dir, change, CONTROL_ANSWER_WAIT).await? {
        CoreAnswer::Schedule(schedule) => Ok(schedule),
        _ => Err(OTHER_ANSWER.to_owned()),
    }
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
    let (mut schedules, projects) = read_database(data_dir, |reader| {
        Ok((reader.schedules()?, reader.projects()?))
    })
    .await?
    .unwrap_or_default();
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
        let shown: HashSet<TaskId> = snapshot.tasks.iter().map(|task| task.id).collect();
        let mut tasks = read_database(data_dir, Reader::all_tasks)
            .await?
            .unwrap_or_default();
        tasks.retain(|task| shown.contains(&task.id));
        println!(
            "{}",
            serde_json::to_string_pretty(&tasks).map_err(|error| error.to_string())?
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
    let look = if is_agent_session() {
        Reader::snapshot_for_agents
    } else {
        Reader::snapshot
    };
    let snapshot = read_database(data_dir, look).await?;
    Ok(snapshot.unwrap_or_else(empty_snapshot))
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
        .collect::<HashSet<_>>();
    snapshot
        .open_cards
        .retain(|card| task_ids.contains(&card.task_id));
    Ok(snapshot)
}

pub(crate) enum NoCore {
    NotRunning(String),
    WithoutControl(String),
    OffByPolicy(String),
    Failed(String),
}

async fn require_running_core(data_dir: &Path) -> Result<Control, String> {
    running_core(data_dir).await.map_err(|error| match error {
        NoCore::NotRunning(message) | NoCore::WithoutControl(message) | NoCore::Failed(message) => {
            message
        }
        NoCore::OffByPolicy(why) => format!(
            "the crewdeck app that runs here takes no commands: {why}; close the app and start crewdeck-cli run"
        ),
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
            if let Err(error) = remote_access().require().await {
                return Err(NoCore::OffByPolicy(error.message));
            }
            return Err(NoCore::WithoutControl(format!(
                "crewdeck is already running on this data folder ({}) without a CLI control server; in the desktop app, turn on Let my other computers in under Settings > Computers, or close the app and start crewdeck-cli run",
                data_dir.display()
            )));
        }
        tokio::time::sleep(CONTROL_POLL).await;
    }
}

async fn control_answers(client: &reqwest::Client, control: &Control) -> bool {
    client
        .get(format!("{}{DOOR_PING_PATH}", control.url))
        .bearer_auth(&control.token)
        .timeout(CONTROL_PROBE_TIMEOUT)
        .send()
        .await
        .is_ok_and(|response| response.status() == StatusCode::NO_CONTENT)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CONTROL_ANSWER_WAIT)
        .build()
        .map_err(|error| error.to_string())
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

fn empty_snapshot() -> Snapshot {
    Snapshot {
        last_seq: 0,
        projects: Vec::new(),
        tasks: Vec::new(),
        task_keys: Vec::new(),
        open_cards: Vec::new(),
        notice_marks: Vec::new(),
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
    use std::net::Ipv4Addr;

    use clap::CommandFactory;

    use super::*;

    const READ_COMMANDS: [&str; 3] = ["tasks", "task", "cards"];
    const READ_WITHOUT_VALUE_COMMANDS: [&str; 5] = [
        "builder-model",
        "let-computers-in",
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
                        ["tickets", "show"],
                        ["copies", "list"],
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
        let text = late_request_error(&error, CONTROL_ANSWER_WAIT);
        assert!(text.contains("did not answer within 30 seconds"), "{text}");

        drop(silent);
        let error = client()
            .unwrap()
            .get(format!("http://{address}/say"))
            .send()
            .await
            .unwrap_err();
        let text = late_request_error(&error, CONTROL_ANSWER_WAIT);
        assert!(
            text.starts_with("the connection to the crewdeck core failed: "),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_core_cannot_send_the_client_to_another_address() {
        let elsewhere = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let there = elsewhere.local_addr().unwrap();
        let routes = axum::Router::new().fallback(move || async move {
            axum::response::Redirect::temporary(&format!("http://{there}/request"))
        });
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let control = Control {
            url: format!("http://{}", listener.local_addr().unwrap()),
            token: "secret".to_owned(),
            device_id: crewdeck_types::DeviceId::new(),
            running: crewdeck_core::LinkVersion::of_this_crewdeck(),
        };
        let core = tokio::spawn(async move { axum::serve(listener, routes).await });
        let sent = send(&control, CoreCommand::Settings, CONTROL_ANSWER_WAIT).await;
        assert!(sent.is_err());
        assert_eq!(
            elsewhere.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        core.abort();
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
        let error = response.json::<CoreReply>().await.err().unwrap();
        core.join().unwrap();
        late_request_error(&error, CONTROL_ANSWER_WAIT)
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
