use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use crewdeck_types::clean_program_env;

const KERNEL_RELEASE: &str = "/proc/sys/kernel/osrelease";
const WSL_RUNTIME: &str = "/run/WSL";
const MOUNTS: &str = "/proc/self/mountinfo";
const BINARY_FORMATS: &str = "/proc/sys/fs/binfmt_misc";
const POWERSHELL: &str = "Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
const POWERSHELL_ARGS: [&str; 4] = ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"];

const STALL_GRACE: Duration = Duration::from_secs(1);
const EXIT_POLL: Duration = Duration::from_millis(20);

#[must_use]
pub fn inside_wsl() -> bool {
    fs::read_to_string(KERNEL_RELEASE).is_ok_and(|release| is_wsl_kernel(&release))
        || Path::new(WSL_RUNTIME).is_dir()
}

fn is_wsl_kernel(release: &str) -> bool {
    release.to_ascii_lowercase().contains("microsoft")
}

#[derive(Debug, Clone)]
pub struct WindowsProgram {
    pub path: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum WindowsError {
    #[error("WSL is set not to start Windows programs")]
    InteropOff,
    #[error("no mounted Windows drive holds Windows PowerShell")]
    DriveMissing,
    #[error("{0}")]
    NotStarted(String),
    #[error("{0}")]
    Unclear(String),
}

pub struct WindowsAnswer {
    pub status: ExitStatus,
    pub output: Vec<u8>,
}

pub type LocateWindowsProgram = dyn Fn() -> Result<WindowsProgram, WindowsError> + Send + Sync;

pub fn ask_windows(
    locate: &Arc<LocateWindowsProgram>,
    input: Vec<u8>,
    limit: Duration,
) -> Result<WindowsAnswer, WindowsError> {
    let locate = Arc::clone(locate);
    let (sender, outcome) = channel();
    thread::Builder::new()
        .name("crewdeck-windows".to_owned())
        .spawn(move || {
            let _ = sender.send(locate().and_then(|program| run(&program, &input, limit)));
        })
        .map_err(|error| WindowsError::NotStarted(error.to_string()))?;
    outcome
        .recv_timeout(limit + STALL_GRACE)
        .unwrap_or_else(|_| Err(too_slow(limit)))
}

fn too_slow(limit: Duration) -> WindowsError {
    WindowsError::Unclear(format!("Windows did not answer within {limit:?}"))
}

fn run(
    program: &WindowsProgram,
    input: &[u8],
    limit: Duration,
) -> Result<WindowsAnswer, WindowsError> {
    let deadline = Instant::now() + limit;
    let mut command = Command::new(&program.path);
    clean_program_env(&mut command);
    let mut child = command
        .args(&program.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            WindowsError::NotStarted(format!("{}: {error}", program.path.display()))
        })?;
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(input));
    let Some(status) = wait_until(&mut child, deadline)? else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(too_slow(limit));
    };
    let mut output = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_end(&mut output)
            .map_err(|error| WindowsError::Unclear(error.to_string()))?;
    }
    if status.success() {
        written.map_err(|error| {
            WindowsError::Unclear(format!("the request could not be passed on: {error}"))
        })?;
    }
    Ok(WindowsAnswer { status, output })
}

fn wait_until(child: &mut Child, deadline: Instant) -> Result<Option<ExitStatus>, WindowsError> {
    loop {
        let status = child
            .try_wait()
            .map_err(|error| WindowsError::Unclear(error.to_string()))?;
        if status.is_some() || Instant::now() >= deadline {
            return Ok(status);
        }
        thread::sleep(EXIT_POLL);
    }
}

pub fn find_powershell(script: &str) -> Result<WindowsProgram, WindowsError> {
    if !interop_is_on(Path::new(BINARY_FORMATS)) {
        return Err(WindowsError::InteropOff);
    }
    let mounts =
        fs::read_to_string(MOUNTS).map_err(|error| WindowsError::NotStarted(error.to_string()))?;
    let path = windows_drives(&mounts)
        .into_iter()
        .map(|drive| drive.join(POWERSHELL))
        .find(|path| path.is_file())
        .ok_or(WindowsError::DriveMissing)?;
    Ok(WindowsProgram {
        path,
        args: POWERSHELL_ARGS
            .into_iter()
            .chain([script])
            .map(str::to_owned)
            .collect(),
    })
}

fn interop_is_on(formats: &Path) -> bool {
    let Ok(status) = fs::read_to_string(formats.join("status")) else {
        return true;
    };
    if !status.starts_with("enabled") {
        return false;
    }
    let Ok(entries) = fs::read_dir(formats) else {
        return true;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("WSLInterop")
            && fs::read_to_string(entry.path()).is_ok_and(|text| text.starts_with("enabled"))
    })
}

fn windows_drives(mounts: &str) -> Vec<PathBuf> {
    let mut drives: Vec<(String, PathBuf)> = mounts.lines().filter_map(windows_drive).collect();
    drives.sort_by_key(|(source, _)| !source.to_ascii_uppercase().starts_with("C:"));
    drives.into_iter().map(|(_, target)| target).collect()
}

fn windows_drive(mount: &str) -> Option<(String, PathBuf)> {
    let (place, origin) = mount.split_once(" - ")?;
    let target = unescape_mount(place.split(' ').nth(4)?);
    let mut origin = origin.split(' ');
    let kind = origin.next()?;
    let source = unescape_mount(origin.next()?);
    let is_drive = match kind {
        "9p" | "drvfs" => {
            let mut letters = source.chars();
            letters.next().is_some_and(|c| c.is_ascii_alphabetic()) && letters.next() == Some(':')
        }
        "virtiofs" => source.starts_with("drvfs"),
        _ => false,
    };
    is_drive.then(|| (source, PathBuf::from(target)))
}

fn unescape_mount(field: &str) -> String {
    [
        ("\\040", " "),
        ("\\011", "\t"),
        ("\\012", "\n"),
        ("\\134", "\\"),
    ]
    .into_iter()
    .fold(field.to_owned(), |text, (code, plain)| {
        text.replace(code, plain)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const C_DRIVE: &str = r"170 146 0:96 / /mnt/c rw,noatime - 9p C:\134 rw,aname=drvfs;path=C:\";

    #[test]
    fn only_a_microsoft_kernel_is_wsl() {
        for (release, wsl) in [
            ("6.18.58.1-microsoft-standard-WSL2\n", true),
            ("4.4.0-19041-Microsoft\n", true),
            ("6.17.0-14-generic\n", false),
        ] {
            assert_eq!(is_wsl_kernel(release), wsl, "{release}");
        }
    }

    #[test]
    fn the_windows_drive_is_found_wherever_it_is_mounted() {
        let mounts = [
            "30 1 8:16 / / rw - ext4 /dev/sdb rw",
            "31 1 0:9 / /usr/lib/wsl/drivers ro - 9p drivers ro",
            r"32 1 0:97 / /mnt/x rw - 9p X:\134 rw",
            r"33 1 0:96 / /my\040disks/c rw shared:4 - 9p C:\134 rw",
            "34 1 0:98 / /mnt/v rw - virtiofs drvfsD rw",
        ]
        .join("\n");
        assert_eq!(
            windows_drives(&mounts),
            ["/my disks/c", "/mnt/x", "/mnt/v"].map(PathBuf::from)
        );
        assert_eq!(windows_drives(C_DRIVE), [PathBuf::from("/mnt/c")]);
    }

    #[test]
    fn a_wsl_without_windows_drives_has_none() {
        assert!(windows_drives("30 1 8:16 / / rw - ext4 /dev/sdb rw").is_empty());
    }

    #[test]
    fn interop_follows_the_registered_binary_format() {
        let dir = tempfile::tempdir().unwrap();
        assert!(interop_is_on(dir.path()));
        fs::write(dir.path().join("status"), "enabled\n").unwrap();
        assert!(!interop_is_on(dir.path()));
        let format = dir.path().join("WSLInterop-late");
        fs::write(&format, "enabled\ninterpreter /init\n").unwrap();
        assert!(interop_is_on(dir.path()));
        fs::write(&format, "disabled\n").unwrap();
        assert!(!interop_is_on(dir.path()));
        fs::write(&format, "enabled\n").unwrap();
        fs::write(dir.path().join("status"), "disabled\n").unwrap();
        assert!(!interop_is_on(dir.path()));
    }
}
