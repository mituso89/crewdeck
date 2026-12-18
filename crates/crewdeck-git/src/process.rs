use std::ffi::OsString;
use std::path::Path;
use std::process::{ExitStatus, Stdio};

use crate::{Error, Result};

pub(crate) struct Executed {
    pub(crate) command: String,
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

impl Executed {
    pub(crate) fn require_success(self) -> Result<Self> {
        if self.status.success() {
            Ok(self)
        } else {
            Err(self.failure())
        }
    }

    pub(crate) fn failure(&self) -> Error {
        Error::Git {
            command: self.command.clone(),
            status: self.status.to_string(),
            stderr: self.stderr.clone(),
        }
    }
}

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

pub(crate) async fn execute(dir: &Path, args: Vec<OsString>) -> Result<Executed> {
    execute_with_env(dir, args, &[]).await
}

pub(crate) async fn execute_with_env(
    dir: &Path,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
) -> Result<Executed> {
    execute_with_input(dir, args, environment, None).await
}

pub(crate) async fn execute_with_input(
    dir: &Path,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
    input: Option<&[u8]>,
) -> Result<Executed> {
    use tokio::io::AsyncWriteExt;

    let command = display_command(&args);
    let mut git = tokio::process::Command::new("git");
    for name in REPOSITORY_ENV {
        git.env_remove(name);
    }
    for (name, value) in environment {
        git.env(name, value);
    }
    git.current_dir(dir)
        .args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = git.spawn().map_err(|source| Error::Process {
        command: command.clone(),
        source,
    })?;
    let output = if let Some(input) = input {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::MalformedOutput("git stdin was not piped".to_owned()))?;
        let writing = async move {
            let mut stdin = stdin;
            let result = stdin.write_all(input).await;
            drop(stdin);
            result
        };
        let (written, waited) = tokio::join!(writing, child.wait_with_output());
        let output = waited.map_err(|source| Error::Process {
            command: command.clone(),
            source,
        })?;
        written.map_err(|source| Error::Process {
            command: command.clone(),
            source,
        })?;
        output
    } else {
        child
            .wait_with_output()
            .await
            .map_err(|source| Error::Process {
                command: command.clone(),
                source,
            })?
    };
    Ok(Executed {
        command,
        status: output.status,
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

pub(crate) async fn run(dir: &Path, args: Vec<OsString>) -> Result<Executed> {
    execute(dir, args).await?.require_success()
}

pub(crate) async fn run_with_env(
    dir: &Path,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
) -> Result<Executed> {
    execute_with_env(dir, args, environment)
        .await?
        .require_success()
}

fn display_command(args: &[OsString]) -> String {
    std::iter::once("git".to_owned())
        .chain(args.iter().map(|arg| arg.to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join(" ")
}

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<std::ffi::OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
}

pub(crate) use argv;
