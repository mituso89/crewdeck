use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use crewdeck_types::clean_program_env;
use tokio::io::AsyncWriteExt;

pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

const GH_ENV: [&str; 5] = ["GH_DEBUG", "DEBUG", "GH_REPO", "GH_HOST", "GH_FORCE_TTY"];

const REPOSITORY_ENV: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

pub(crate) struct Executed {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

pub(crate) async fn execute(
    dir: &Path,
    args: &[OsString],
    search_path: Option<&OsStr>,
    timeout: Duration,
    environment: Vec<(String, OsString)>,
    input: Option<Vec<u8>>,
) -> std::io::Result<Executed> {
    let mut process = match search_path {
        Some(path) => {
            let mut process = tokio::process::Command::new(resolve("gh", path)?);
            process.env("PATH", path);
            process
        }
        None => tokio::process::Command::new("gh"),
    };
    clean_program_env(process.as_std_mut());
    for name in REPOSITORY_ENV.iter().chain(&GH_ENV) {
        process.env_remove(name);
    }
    process.env("GIT_TERMINAL_PROMPT", "0");
    process.env("LC_ALL", "C");
    process.env("GH_PROMPT_DISABLED", "1");
    process.env("GH_NO_UPDATE_NOTIFIER", "1");
    process.env("NO_COLOR", "1");
    process.envs(environment);
    let mut child = process
        .current_dir(dir)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take();
    let write = async {
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            let _ = stdin.write_all(&input).await;
        }
    };
    let running = async { tokio::join!(child.wait_with_output(), write).0 };
    let output = tokio::time::timeout(timeout, running)
        .await
        .map_err(|elapsed| std::io::Error::new(std::io::ErrorKind::TimedOut, elapsed))??;
    Ok(Executed {
        status: output.status,
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn resolve(program: &str, search_path: &OsStr) -> std::io::Result<PathBuf> {
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(search_path)
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{program} was not found on the search path"),
            )
        })
}

pub(crate) fn stdout_line(output: &Executed) -> crate::Result<String> {
    let text = std::str::from_utf8(&output.stdout).map_err(|error| {
        crate::Error::MalformedOutput(format!("command output was not UTF-8: {error}"))
    })?;
    let without_lf = text.strip_suffix('\n').unwrap_or(text);
    Ok(without_lf
        .strip_suffix('\r')
        .unwrap_or(without_lf)
        .to_owned())
}

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<std::ffi::OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
}

pub(crate) use argv;
