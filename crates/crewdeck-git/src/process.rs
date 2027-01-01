use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use crewdeck_types::clean_program_env;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;

use crate::checked::CheckedSettings;
use crate::filters::FilterSettings;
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

    pub(crate) fn missing_data(&self) -> Option<String> {
        const REPORTS: [&str; 10] = [
            "bad ref ",
            "Could not read ",
            "unable to read tree",
            "unable to read sha1",
            "missing blob object",
            "missing tree object",
            "bad object",
            "bad tree object",
            "lazy fetching disabled",
            "from promisor remote",
        ];
        self.stderr
            .lines()
            .find(|line| REPORTS.iter().any(|report| line.contains(report)))
            .map(str::to_owned)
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

const REPOSITORY_ENV: [&str; 16] = [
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
    "GIT_OPTIONAL_LOCKS",
];

const STDERR_LIMIT: usize = 64 * 1024;
pub(crate) const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);
pub(crate) const MISSING_FILES_TIMEOUT: Duration = Duration::from_mins(30);

pub(crate) struct HeldFolder {
    pub(crate) path: PathBuf,
    handle: Option<File>,
}

impl HeldFolder {
    #[cfg(target_os = "linux")]
    pub(crate) fn open(folder: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;

        let handle = File::open(folder.join("."))?;
        let held = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
        let path = if held.is_dir() {
            held
        } else {
            folder.to_path_buf()
        };
        Ok(Self {
            path,
            handle: Some(handle),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn open(folder: &Path) -> std::io::Result<Self> {
        std::fs::metadata(folder.join("."))?;
        Ok(Self {
            path: folder.to_path_buf(),
            handle: None,
        })
    }
}

pub(crate) struct Place {
    dir: PathBuf,
    _handle: Option<File>,
    environment: Vec<(String, OsString)>,
    ends_as_a_group: bool,
    pub(crate) refused_filters: Vec<String>,
    _lfs_folder: Option<TempDir>,
    _settings: Option<CheckedSettings>,
}

impl Place {
    pub(crate) fn trusted(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            _handle: None,
            environment: Vec::new(),
            ends_as_a_group: false,
            refused_filters: Vec::new(),
            _lfs_folder: None,
            _settings: None,
        }
    }

    pub(crate) fn linked(folder: HeldFolder, git_dir: PathBuf, common: PathBuf) -> Self {
        let mut environment = vec![("GIT_WORK_TREE".to_owned(), ".".into())];
        if git_dir != common {
            environment.push(("GIT_COMMON_DIR".to_owned(), common.into_os_string()));
        }
        environment.push(("GIT_DIR".to_owned(), git_dir.into_os_string()));
        Self {
            dir: folder.path,
            _handle: folder.handle,
            environment,
            ends_as_a_group: false,
            refused_filters: Vec::new(),
            _lfs_folder: None,
            _settings: None,
        }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn git_dir(&self) -> PathBuf {
        self.environment
            .iter()
            .find(|(name, _)| name == "GIT_DIR")
            .map_or_else(|| self.dir.join(".git"), |(_, value)| value.into())
    }

    pub(crate) fn common_dir(&self) -> PathBuf {
        self.environment
            .iter()
            .find(|(name, _)| name == "GIT_COMMON_DIR")
            .map_or_else(|| self.git_dir(), |(_, value)| value.into())
    }

    pub(crate) fn with_checked_settings(mut self, settings: CheckedSettings) -> Self {
        self.environment
            .retain(|(name, _)| name != "GIT_COMMON_DIR");
        self.environment.extend(settings.environment());
        self._settings = Some(settings);
        self
    }

    pub(crate) fn ended_as_a_group(mut self) -> Self {
        self.ends_as_a_group = true;
        self
    }

    pub(crate) fn offline(mut self) -> Self {
        self.environment.extend([
            ("GIT_ALLOW_PROTOCOL".to_owned(), "none".into()),
            ("GIT_NO_LAZY_FETCH".to_owned(), "1".into()),
        ]);
        self
    }

    pub(crate) fn only_with(mut self, protocol: &str) -> Self {
        self.environment
            .push(("GIT_ALLOW_PROTOCOL".to_owned(), protocol.into()));
        self
    }

    pub(crate) fn is_offline(&self) -> bool {
        self.environment
            .iter()
            .any(|(name, _)| name == "GIT_NO_LAZY_FETCH")
    }

    pub(crate) fn into_environment(self) -> Vec<(String, OsString)> {
        self.environment
    }

    pub(crate) fn with_filters(self, filters: FilterSettings) -> Self {
        Self {
            refused_filters: filters.refused,
            _lfs_folder: filters.lfs_folder,
            ..self.with_settings(filters.settings)
        }
    }

    pub(crate) fn with_settings(mut self, settings: Vec<(String, String)>) -> Self {
        self.environment.push((
            "GIT_CONFIG_COUNT".to_owned(),
            settings.len().to_string().into(),
        ));
        for (index, (key, value)) in settings.into_iter().enumerate() {
            self.environment
                .push((format!("GIT_CONFIG_KEY_{index}"), key.into()));
            self.environment
                .push((format!("GIT_CONFIG_VALUE_{index}"), value.into()));
        }
        self
    }
}

fn command(place: &Place, args: &[OsString]) -> tokio::process::Command {
    command_with_env(place, args, &[])
}

fn command_with_env(
    place: &Place,
    args: &[OsString],
    environment: &[(&str, &std::ffi::OsStr)],
) -> tokio::process::Command {
    let mut git = tokio::process::Command::new("git");
    clean_program_env(git.as_std_mut());
    for name in REPOSITORY_ENV {
        git.env_remove(name);
    }
    if let Some(path) = absolute_search_path(std::env::var_os("PATH")) {
        git.env("PATH", path);
    }
    git.envs(place.environment.iter().map(|(name, value)| (name, value)));
    for (name, value) in environment {
        git.env(name, value);
    }
    git.current_dir(&place.dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    git
}

pub(crate) async fn program_folders() -> Result<Vec<PathBuf>> {
    static FOLDERS: tokio::sync::OnceCell<Vec<PathBuf>> = tokio::sync::OnceCell::const_new();
    FOLDERS
        .get_or_try_init(|| async {
            let place = Place::trusted(&std::env::temp_dir());
            let output = execute(&place, argv!["--exec-path"], &[])
                .await?
                .require_success()?;
            let own = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim_end());
            let beside = own
                .ancestors()
                .nth(2)
                .filter(|_| cfg!(windows))
                .map(|root| root.join("bin"));
            Ok(std::iter::once(own).chain(beside).collect())
        })
        .await
        .cloned()
}

fn absolute_search_path(path: Option<OsString>) -> Option<OsString> {
    let path = path?;
    let entries = std::env::split_paths(&path).collect::<Vec<_>>();
    if entries.iter().all(|entry| entry.is_absolute()) {
        return None;
    }
    std::env::join_paths(entries.into_iter().filter(|entry| entry.is_absolute())).ok()
}

pub(crate) async fn execute(
    place: &Place,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
) -> Result<Executed> {
    execute_with_input(place, args, environment, Stdio::null()).await
}

pub(crate) async fn execute_with_input(
    place: &Place,
    args: Vec<OsString>,
    environment: &[(&str, &std::ffi::OsStr)],
    input: Stdio,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let mut git = command_with_env(place, &args, environment);
    git.stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = if place.ends_as_a_group {
        Box::pin(group_output(git)).await
    } else {
        git.output().await
    }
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

async fn group_output(mut git: tokio::process::Command) -> std::io::Result<std::process::Output> {
    #[cfg(unix)]
    git.process_group(0);
    let mut leader = GroupLeader(git.spawn()?);
    let piped = || std::io::Error::new(std::io::ErrorKind::BrokenPipe, "git output was not piped");
    let stdout = leader.0.stdout.take().ok_or_else(piped)?;
    let stderr = leader.0.stderr.take().ok_or_else(piped)?;
    let (stdout, stderr) = tokio::try_join!(
        read_capped(stdout, usize::MAX),
        read_capped(stderr, STDERR_LIMIT)
    )?;
    Ok(std::process::Output {
        status: leader.0.wait().await?,
        stdout: stdout.0,
        stderr: stderr.0,
    })
}

struct GroupLeader(tokio::process::Child);

#[cfg(unix)]
impl Drop for GroupLeader {
    fn drop(&mut self) {
        let running = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw);
        if let Some(leader) = running {
            let _ = rustix::process::kill_process_group(leader, rustix::process::Signal::KILL);
        }
    }
}

pub(crate) async fn execute_limited(
    place: &Place,
    args: Vec<OsString>,
    stdout_limit: usize,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let mut child = command(place, &args)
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
    let mut buffer = vec![0_u8; 8192];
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
    place: &Place,
    args: Vec<OsString>,
    stdout: File,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let mut child = command(place, &args)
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
    place: &Place,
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
    let mut child = command_with_env(place, &args, environment)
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

pub(crate) async fn run_network(
    place: &Place,
    args: Vec<OsString>,
    limit: Option<Duration>,
) -> Result<Executed> {
    let command_text = display_command(&args);
    let ssh = batch_ssh_command(place).await?;
    let environment = ssh
        .as_deref()
        .map(|ssh| ("GIT_SSH_COMMAND", std::ffi::OsStr::new(ssh)));
    let running = execute(place, args, environment.as_slice());
    let mut executed = match limit {
        None => running.await?,
        Some(limit) => tokio::time::timeout(limit, running)
            .await
            .map_err(|_elapsed| Error::NetworkTimeout {
                command: command_text,
                seconds: limit.as_secs(),
            })??,
    };
    executed.stderr = without_url_userinfo(&executed.stderr);
    executed.require_success()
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

async fn batch_ssh_command(place: &Place) -> Result<Option<String>> {
    let configured = if let Some(command) = std::env::var_os("GIT_SSH_COMMAND") {
        command.to_string_lossy().into_owned()
    } else {
        let output = execute(place, argv!["config", "--get", "core.sshCommand"], &[]).await?;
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::absolute_search_path;

    #[test]
    fn only_absolute_folders_stay_on_the_search_path() {
        let first = std::env::temp_dir();
        let last = first.join("tools");
        let join = |entries: &[&Path]| std::env::join_paths(entries).expect("join");

        assert_eq!(
            absolute_search_path(Some(join(&[
                &first,
                Path::new("node_modules/.bin"),
                Path::new(""),
                &last,
            ]))),
            Some(join(&[&first, &last]))
        );
        assert_eq!(absolute_search_path(Some(join(&[&first, &last]))), None);
        assert_eq!(absolute_search_path(None), None);
    }
}
