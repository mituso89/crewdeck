use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_forge::short_public_line;
use crewdeck_process::{Ended, Finished, Limits, run};
use crewdeck_types::TaskId;
use tokio::process::Command;

use crate::{Error, Folders, Result};

pub const TASK_ID_VAR: &str = "CREWDECK_TASK_ID";
const TIME: Duration = Duration::from_secs(60);

fn working_folder() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

pub fn check_command(command: &[String], folders: &Folders) -> Result<()> {
    let program = command
        .first()
        .filter(|program| !program.trim().is_empty())
        .ok_or(Error::NoProgram)?;
    if !Path::new(program).is_absolute() {
        return Err(Error::NotAFullPath(program.clone()));
    }
    if !Path::new(program).is_file() {
        return Err(Error::NoSuchProgram(program.clone()));
    }
    let base = working_folder();
    for part in command {
        let value = part.split_once('=').map(|(_, value)| value);
        let inside = std::iter::once(part.as_str())
            .chain(value)
            .filter(|path| !path.is_empty())
            .any(|path| is_inside(&base.join(path), folders));
        if inside {
            return Err(Error::ScriptInProject(part.clone()));
        }
    }
    Ok(())
}

fn is_inside(path: &Path, folders: &Folders) -> bool {
    let at_its_place = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name));
    [
        Some(path.to_path_buf()),
        at_its_place,
        path.canonicalize().ok(),
    ]
    .into_iter()
    .flatten()
    .any(|path| folders.hold(&path))
}

pub(crate) async fn run_script(
    command: &[String],
    task_id: TaskId,
    message: &str,
    output_bytes: usize,
) -> Result<Finished, String> {
    let Some((program, arguments)) = command.split_first() else {
        return Err(Error::NoProgram.to_string());
    };
    let mut started = Command::new(program);
    started
        .args(arguments)
        .current_dir(working_folder())
        .env(TASK_ID_VAR, task_id.to_string());
    let limits = Limits {
        time: TIME,
        output_bytes,
    };
    run(started, Some(format!("{message}\n").into_bytes()), limits)
        .await
        .map_err(|error| format!("the program could not start: {error}"))
}

pub(crate) fn failure(finished: &Finished) -> Option<String> {
    match finished.ended {
        Ended::TimedOut => Some(format!(
            "it did not finish within {} seconds",
            TIME.as_secs()
        )),
        Ended::Exited(status) if status.success() => None,
        Ended::Exited(status) => Some(status.code().map_or_else(
            || "it was ended by the system".to_owned(),
            |code| format!("it ended with exit code {code}"),
        )),
    }
}

pub(crate) fn with_last_line(reason: String, finished: &Finished, folders: &Folders) -> String {
    let errors = finished.stderr.text();
    let last = errors.lines().rev().find(|line| !line.trim().is_empty());
    match last.map(|line| short_public_line(line, &folders.names())) {
        Some(line) if !line.is_empty() => format!("{reason}: {line}"),
        _ => reason,
    }
}
