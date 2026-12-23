use std::ffi::OsString;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::{Error, Result};

pub(crate) struct Executed {
    pub(crate) command: String,
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stdout_truncated: bool,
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

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<std::ffi::OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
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

const STDERR_LIMIT: usize = 64 * 1024;
const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);
const PUSH_TIMEOUT: Duration = Duration::from_secs(600);

fn command(dir: &Path, args: &[OsString]) -> tokio::process::Command {
    command_with_env(dir, args, &[])
}

fn command_with_env(
    dir: &Path,
    args: &[OsString],
    environment: &[(&str, &std::ffi::OsStr)],
) -> tokio::process::Command {
    let mut git = tokio::process::Command::new("git");
    for name in REPOSITORY_ENV {
        git.env_remove(name);
    }
    for (name, value) in environment {
        git.env(name, value);
    }
    git.current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    git
}

pub(crate) async fn execute(dir: &Path, args: Vec<OsString>) -> Result<Executed> {
    execute_with_env(dir, args, &[]).await
}

pub(crate) async fn execute_with_env(
    dir: &Path,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
) -> Result<Executed> {
    let command_text = display_command(&args);
    let output = command_with_env(dir, &args, environment)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|source| Error::Process {
            command: command_text.clone(),
            source,
        })?;
    Ok(Executed {
        command: command_text,
        status: output.status,
        stdout: output.stdout,
        stdout_truncated: false,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

pub(crate) async fn execute_limited(
    dir: &Path,
    args: Vec<OsString>,
    stdout_limit: usize,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let mut child = command(dir, &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Process {
            command: command_text.clone(),
            source,
        })?;
    let stdout_pipe = child.stdout.take().ok_or_else(|| Error::Process {
        command: command_text.clone(),
        source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "git stdout was not piped"),
    })?;
    let stderr_pipe = child.stderr.take().ok_or_else(|| Error::Process {
        command: command_text.clone(),
        source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "git stderr was not piped"),
    })?;
    let (stdout_read, stderr_read) = tokio::join!(
        read_capped(stdout_pipe, stdout_limit),
        read_capped(stderr_pipe, STDERR_LIMIT)
    );
    let status = child.wait().await.map_err(|source| Error::Process {
        command: command_text.clone(),
        source,
    })?;
    let (stdout, stdout_truncated) = stdout_read.map_err(|source| Error::Process {
        command: command_text.clone(),
        source,
    })?;
    let (stderr, _) = stderr_read.map_err(|source| Error::Process {
        command: command_text.clone(),
        source,
    })?;
    Ok(Executed {
        command: command_text,
        status,
        stdout,
        stdout_truncated,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

async fn read_capped<R>(mut reader: R, limit: usize) -> std::io::Result<(Vec<u8>, bool)>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut output = Vec::new();
    let mut truncated = false;
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok((output, truncated));
        }
        let remaining = limit.saturating_sub(output.len());
        if remaining >= read {
            output.extend_from_slice(&buffer[..read]);
        } else {
            output.extend_from_slice(&buffer[..remaining]);
            truncated = true;
        }
    }
}

pub(crate) async fn execute_to_file(
    dir: &Path,
    args: Vec<OsString>,
    stdout: std::fs::File,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let mut child = command(dir, &args)
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Process {
            command: command_text.clone(),
            source,
        })?;
    let stderr_pipe = child.stderr.take().ok_or_else(|| Error::Process {
        command: command_text.clone(),
        source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "git stderr was not piped"),
    })?;
    let stderr_read = read_capped(stderr_pipe, STDERR_LIMIT);
    let (stderr_read, status) = tokio::join!(stderr_read, child.wait());
    let status = status.map_err(|source| Error::Process {
        command: command_text.clone(),
        source,
    })?;
    let (stderr, _) = stderr_read.map_err(|source| Error::Process {
        command: command_text.clone(),
        source,
    })?;
    Ok(Executed {
        command: command_text,
        status,
        stdout: Vec::new(),
        stdout_truncated: false,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

pub(crate) async fn run_streamed(
    dir: &Path,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
    mut sink: impl FnMut(&[u8]),
) -> Result<()> {
    let command_text = display_command(&args);
    let failed = |source| Error::Process {
        command: command_text.clone(),
        source,
    };
    let piped = || std::io::Error::new(std::io::ErrorKind::BrokenPipe, "git output was not piped");
    let mut child = command_with_env(dir, &args, environment)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let mut stdout = child.stdout.take().ok_or_else(|| failed(piped()))?;
    let stderr = child.stderr.take().ok_or_else(|| failed(piped()))?;
    let read_stdout = async {
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            match stdout.read(&mut buffer).await? {
                0 => return Ok(()),
                read => sink(&buffer[..read]),
            }
        }
    };
    let (stdout_read, stderr_read) = tokio::join!(read_stdout, read_capped(stderr, STDERR_LIMIT));
    let status = child.wait().await.map_err(failed)?;
    stdout_read.map_err(failed)?;
    let (stderr, _) = stderr_read.map_err(failed)?;
    Executed {
        command: command_text.clone(),
        status,
        stdout: Vec::new(),
        stdout_truncated: false,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
    .require_success()?;
    Ok(())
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

pub(crate) async fn run_network(dir: &Path, args: Vec<OsString>) -> Result<Executed> {
    run_network_within(dir, args, NETWORK_TIMEOUT).await
}

pub(crate) async fn run_push(dir: &Path, args: Vec<OsString>) -> Result<Executed> {
    run_network_within(dir, args, PUSH_TIMEOUT).await
}

async fn run_network_within(
    dir: &Path,
    args: Vec<OsString>,
    timeout: Duration,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let ssh = batch_ssh_command(dir).await?;
    let environment = ssh
        .as_deref()
        .map(|ssh| ("GIT_SSH_COMMAND", std::ffi::OsStr::new(ssh)));
    match tokio::time::timeout(timeout, execute_with_env(dir, args, environment.as_slice())).await {
        Ok(result) => {
            let mut executed = result?;
            executed.stderr = without_url_userinfo(&executed.stderr);
            executed.require_success()
        }
        Err(_) => Err(Error::NetworkTimeout {
            command: command_text,
            seconds: timeout.as_secs(),
        }),
    }
}

fn without_url_userinfo(text: &str) -> String {
    let mut parts = text.split("://");
    let mut cleaned = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let url_end = part
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"'))
            .unwrap_or(part.len());
        let host_start = part[..url_end].rfind('@').map_or(0, |at| at + 1);
        cleaned.push_str("://");
        cleaned.push_str(&part[host_start..]);
    }
    cleaned
}

async fn batch_ssh_command(dir: &Path) -> Result<Option<String>> {
    let configured = if let Some(command) = std::env::var_os("GIT_SSH_COMMAND") {
        command.to_string_lossy().into_owned()
    } else {
        let output = execute(dir, argv!["config", "--get", "core.sshCommand"]).await?;
        if output.status.success() {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        } else if std::env::var_os("GIT_SSH").is_some() {
            return Ok(None);
        } else {
            "ssh".to_owned()
        }
    };
    let is_openssh = configured
        .split_whitespace()
        .next()
        .and_then(|program| Path::new(program).file_stem())
        .is_some_and(|name| name == "ssh");
    Ok(is_openssh.then(|| format!("{configured} -o BatchMode=yes")))
}

fn display_command(args: &[OsString]) -> String {
    std::iter::once("git".to_owned())
        .chain(args.iter().map(|arg| arg.to_string_lossy().into_owned()))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) use argv;
