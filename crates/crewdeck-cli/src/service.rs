mod launchd;
mod systemd;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crewdeck_core::{CONTROL_FILE, Control, DataDirLock, LOCK_WAIT};
use crewdeck_types::clean_program_env;
use launchd::Launchd;
use systemd::Systemd;

use crate::{client, control_answers};

macro_rules! print_line {
    ($($line:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($line)*);
    }};
}

const READY_WAIT: Duration = Duration::from_secs(60);
const READY_POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, clap::Subcommand)]
pub(crate) enum ServiceCommand {
    On,
    Off,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct State {
    on: bool,
    running: bool,
    running_or_waiting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Started {
    Now,
    AtSignIn,
}

trait ServiceManager {
    fn file(&self) -> &Path;
    fn definition(&self, program: &str, data_dir: &str) -> String;
    fn data_dir_arguments(&self, data_dir: &str) -> String;
    fn log_command(&self) -> String;
    async fn state(&self) -> Result<State, String>;
    async fn has_ended(&self) -> Result<bool, String>;
    async fn start(&self) -> Result<Started, String>;
    async fn stop(&self) -> Result<(), String>;
    async fn forget(&self) -> Result<(), String>;
    async fn notes(&self) -> Result<Vec<String>, String>;
}

pub(crate) async fn carry_out(command: ServiceCommand, data_dir: &Path) -> Result<(), String> {
    if cfg!(target_os = "linux") {
        carry_out_with(&Systemd::find()?, command, data_dir).await
    } else if cfg!(target_os = "macos") {
        carry_out_with(&Launchd::find().await?, command, data_dir).await
    } else {
        Err(
            "crewdeck-cli service works on Linux and macOS only; on Windows, use the desktop app"
                .to_owned(),
        )
    }
}

pub(crate) async fn runs_with(data_dir: &Path) -> bool {
    let runs = if cfg!(target_os = "linux") {
        match Systemd::find() {
            Ok(manager) => runs_with_folder(&manager, data_dir).await,
            Err(error) => Err(error),
        }
    } else if cfg!(target_os = "macos") {
        match Launchd::find().await {
            Ok(manager) => runs_with_folder(&manager, data_dir).await,
            Err(error) => Err(error),
        }
    } else {
        Ok(false)
    };
    runs.unwrap_or(false)
}

async fn runs_with_folder<M: ServiceManager>(manager: &M, data_dir: &Path) -> Result<bool, String> {
    let Some(definition) = read_definition(manager.file())? else {
        return Ok(false);
    };
    let data_dir = data_dir.canonicalize().map_err(|error| error.to_string())?;
    let folder_arguments = manager.data_dir_arguments(plain_path(&data_dir)?);
    Ok(definition.contains(&folder_arguments) && manager.state().await?.running)
}

async fn carry_out_with<M: ServiceManager>(
    manager: &M,
    command: ServiceCommand,
    data_dir: &Path,
) -> Result<(), String> {
    match command {
        ServiceCommand::On => turn_on(manager, data_dir).await,
        ServiceCommand::Off => turn_off(manager).await,
        ServiceCommand::Status => show_status(manager).await,
    }
}

async fn turn_on<M: ServiceManager>(manager: &M, data_dir: &Path) -> Result<(), String> {
    let program = std::env::current_exe()
        .and_then(|program| program.canonicalize())
        .map_err(|error| format!("the path of crewdeck-cli could not be read: {error}"))?;
    let folder_error = |error: std::io::Error| {
        format!(
            "the data folder {} could not be used: {error}",
            data_dir.display()
        )
    };
    fs::create_dir_all(data_dir).map_err(folder_error)?;
    let data_dir = data_dir.canonicalize().map_err(folder_error)?;
    let folder = plain_path(&data_dir)?;
    let definition = manager.definition(plain_path(&program)?, folder);
    let earlier = read_definition(manager.file())?;
    let state = manager.state().await?;
    let started = if state.on && state.running && earlier.as_ref() == Some(&definition) {
        wait_until_ready(manager, &data_dir)
            .await
            .map_err(|error| {
                format!(
                    "the service is on, but {error}; read why with: {}",
                    manager.log_command()
                )
            })?;
        Started::Now
    } else {
        let folder_arguments = manager.data_dir_arguments(folder);
        let holds_folder = state.running
            && earlier
                .as_ref()
                .is_some_and(|earlier| earlier.contains(&folder_arguments));
        if !holds_folder {
            require_free_data_folder(&data_dir).await?;
        }
        let started = match replace_service(manager, &data_dir, &definition).await {
            Ok(started) => started,
            Err(error) => return Err(put_back(manager, earlier, state, error).await),
        };
        if started == Started::Now
            && let Err(error) = wait_until_ready(manager, &data_dir).await
        {
            let error = format!("{error}; read why with: {}", manager.log_command());
            return Err(if earlier.is_some() {
                put_back(manager, earlier, state, error).await
            } else {
                match manager.stop().await {
                    Ok(()) => format!("{error}; the service is installed but stopped"),
                    Err(second) => {
                        format!("{error}; the service could not be stopped: {second}")
                    }
                }
            });
        }
        started
    };
    match started {
        Started::Now => print_line!(
            "the service is on: crewdeck runs now with data folder {} and starts again after a restart",
            data_dir.display()
        ),
        Started::AtSignIn => print_line!(
            "the service is on, but nobody is signed in on the desktop of this Mac: crewdeck starts at the next sign-in there, with data folder {}",
            data_dir.display()
        ),
    }
    print_notes(manager).await
}

async fn replace_service<M: ServiceManager>(
    manager: &M,
    data_dir: &Path,
    definition: &str,
) -> Result<Started, String> {
    manager.stop().await?;
    require_free_data_folder(data_dir).await?;
    write_definition(manager.file(), definition)?;
    manager.start().await
}

async fn put_back<M: ServiceManager>(
    manager: &M,
    earlier: Option<String>,
    state: State,
    error: String,
) -> String {
    match restore(manager, earlier.as_deref(), state).await {
        Ok(()) if earlier.is_none() => error,
        Ok(()) if state.running_or_waiting => format!("{error}; the earlier service is back"),
        Ok(()) => format!("{error}; the earlier service is back, but stopped as before"),
        Err(second) => format!("{error}; the earlier state could not be put back: {second}"),
    }
}

async fn restore<M: ServiceManager>(
    manager: &M,
    earlier: Option<&str>,
    state: State,
) -> Result<(), String> {
    manager.stop().await?;
    if earlier.is_none() || !(state.on || state.running_or_waiting) {
        manager.forget().await?;
    }
    if let Some(earlier) = earlier {
        write_definition(manager.file(), earlier)?;
        if state.running_or_waiting {
            manager.start().await?;
        }
    }
    Ok(())
}

async fn turn_off<M: ServiceManager>(manager: &M) -> Result<(), String> {
    let state = manager.state().await?;
    if !state.on && !state.running && !manager.file().exists() {
        print_line!("the service is already off");
        return Ok(());
    }
    manager.stop().await?;
    manager.forget().await?;
    print_line!("the service is off: crewdeck is stopped and no longer starts by itself");
    Ok(())
}

async fn show_status<M: ServiceManager>(manager: &M) -> Result<(), String> {
    let state = manager.state().await?;
    if !state.on {
        print_line!("the service is off");
        return Ok(());
    }
    if state.running {
        print_line!("the service is on and running");
    } else {
        print_line!(
            "the service is on, but crewdeck is not running; read why with: {}",
            manager.log_command()
        );
    }
    print_line!("service file: {}", manager.file().display());
    print_notes(manager).await
}

async fn print_notes<M: ServiceManager>(manager: &M) -> Result<(), String> {
    for note in manager.notes().await? {
        print_line!("{note}");
    }
    Ok(())
}

fn plain_path(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| {
            format!(
                "the path {} has characters that a service file cannot hold",
                path.display()
            )
        })
}

async fn require_free_data_folder(data_dir: &Path) -> Result<(), String> {
    let folder = data_dir.to_path_buf();
    let lock = tokio::task::spawn_blocking(move || DataDirLock::acquire_within(&folder, LOCK_WAIT))
        .await
        .map_err(|error| error.to_string())?;
    match lock {
        Ok(_) => Ok(()),
        Err(crewdeck_core::Error::Busy(folder)) => Err(format!(
            "crewdeck is already running on this data folder ({folder}); close the desktop app or stop crewdeck-cli run, then try again"
        )),
        Err(error) => Err(error.to_string()),
    }
}

fn read_definition(file: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(file) {
        Ok(definition) => Ok(Some(definition)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{} could not be read: {error}", file.display())),
    }
}

fn write_definition(file: &Path, definition: &str) -> Result<(), String> {
    file.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(file, definition))
        .map_err(|error| format!("{} could not be written: {error}", file.display()))
}

fn remove_definition(file: &Path) -> Result<(), String> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{} could not be removed: {error}", file.display()))
        }
        _ => Ok(()),
    }
}

async fn wait_until_ready<M: ServiceManager>(manager: &M, data_dir: &Path) -> Result<(), String> {
    let client = client()?;
    let deadline = Instant::now() + READY_WAIT;
    while Instant::now() < deadline {
        let control = fs::read_to_string(data_dir.join(CONTROL_FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<Control>(&text).ok());
        if let Some(control) = control
            && control_answers(&client, &control).await
        {
            return Ok(());
        }
        if manager.has_ended().await? {
            return Err("crewdeck ended before it answered".to_owned());
        }
        tokio::time::sleep(READY_POLL).await;
    }
    Err(format!(
        "crewdeck did not answer within {} seconds",
        READY_WAIT.as_secs()
    ))
}

async fn try_program(program: &str, args: &[&str]) -> Result<std::process::Output, String> {
    let mut command = tokio::process::Command::new(program);
    clean_program_env(command.as_std_mut());
    command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|error| format!("{program} could not be started: {error}"))
}

async fn run_program(program: &str, args: &[&str]) -> Result<String, String> {
    let output = try_program(program, args).await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(|| output.status.to_string(), str::to_owned);
    Err(format!("{program} {} failed: {reason}", args.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::plain_path;
    use std::path::Path;

    #[test]
    fn a_path_with_a_line_break_is_refused() {
        assert_eq!(plain_path(Path::new("/a b/c")), Ok("/a b/c"));
        assert!(plain_path(Path::new("/a\nExecStart=/bin/x")).is_err());
    }
}
