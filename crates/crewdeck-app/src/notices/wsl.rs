use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use std::{fs, thread};

use crewdeck_types::NotificationProblem;

use super::{Notice, NoticeError, NoticeService};

const KERNEL_RELEASE: &str = "/proc/sys/kernel/osrelease";
const WSL_RUNTIME: &str = "/run/WSL";
const MOUNTS: &str = "/proc/self/mountinfo";
const BINARY_FORMATS: &str = "/proc/sys/fs/binfmt_misc";
const POWERSHELL: &str = "Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
const POWERSHELL_ARGS: [&str; 5] = [
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    include_str!("toast.ps1"),
];

const EXIT_NO_DESKTOP: i32 = 40;
const EXIT_TURNED_OFF: i32 = 41;
const EXIT_NOT_SHOWN: i32 = 42;

const WINDOWS_LIMIT: Duration = Duration::from_secs(20);
const STALL_GRACE: Duration = Duration::from_secs(1);
const TOTAL_LIMIT: Duration = Duration::from_secs(45);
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

enum WindowsFailure {
    NotShown(NoticeError),
    Unclear(NoticeError),
}

type Locate = dyn Fn() -> Result<WindowsProgram, NoticeError> + Send + Sync;

pub struct WslNotices<L> {
    linux: L,
    locate: Arc<Locate>,
    limit: Duration,
}

impl<L: NoticeService> WslNotices<L> {
    #[must_use]
    pub fn new(linux: L) -> Self {
        Self::with_program(linux, WINDOWS_LIMIT, find_powershell)
    }

    #[must_use]
    pub fn with_program<F>(linux: L, limit: Duration, locate: F) -> Self
    where
        F: Fn() -> Result<WindowsProgram, NoticeError> + Send + Sync + 'static,
    {
        Self {
            linux,
            locate: Arc::new(locate),
            limit,
        }
    }

    fn windows_or_linux<F>(&self, input: String, use_linux: F) -> Result<(), NoticeError>
    where
        F: FnOnce(&L) -> bool,
    {
        match self.ask_windows(input) {
            Ok(()) => Ok(()),
            Err(WindowsFailure::NotShown(_)) if use_linux(&self.linux) => Ok(()),
            Err(WindowsFailure::NotShown(error) | WindowsFailure::Unclear(error)) => Err(error),
        }
    }

    fn ask_windows(&self, input: String) -> Result<(), WindowsFailure> {
        let locate = Arc::clone(&self.locate);
        let limit = self.limit;
        let (sender, outcome) = channel();
        thread::Builder::new()
            .name("crewdeck-windows-notice".to_owned())
            .spawn(move || {
                let _ = sender.send(
                    locate()
                        .map_err(WindowsFailure::NotShown)
                        .and_then(|program| run(&program, &input, limit)),
                );
            })
            .map_err(|error| WindowsFailure::NotShown(failed(error.to_string())))?;
        outcome
            .recv_timeout(limit + STALL_GRACE)
            .unwrap_or_else(|_| Err(too_slow(limit)))
    }
}

impl<L: NoticeService> NoticeService for WslNotices<L> {
    fn check(&self) -> Option<Result<(), NoticeError>> {
        Some(self.windows_or_linux(String::new(), |linux| matches!(linux.check(), Some(Ok(())))))
    }

    fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
        self.windows_or_linux(toast_xml(notice), |linux| linux.show(notice).is_ok())
    }

    fn check_limit(&self) -> Duration {
        TOTAL_LIMIT
    }

    fn show_limit(&self) -> Duration {
        TOTAL_LIMIT
    }
}

fn failed(detail: String) -> NoticeError {
    NoticeError {
        problem: NotificationProblem::WindowsFailed,
        detail,
    }
}

fn too_slow(limit: Duration) -> WindowsFailure {
    WindowsFailure::Unclear(failed(format!("Windows did not answer within {limit:?}")))
}

fn run(program: &WindowsProgram, input: &str, limit: Duration) -> Result<(), WindowsFailure> {
    let deadline = Instant::now() + limit;
    let mut child = Command::new(&program.path)
        .args(&program.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            WindowsFailure::NotShown(failed(format!("{}: {error}", program.path.display())))
        })?;
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(input.as_bytes()));
    let Some(status) = wait_until(&mut child, deadline)? else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(too_slow(limit));
    };
    read_exit(status)?;
    written.map_err(|error| {
        WindowsFailure::Unclear(failed(format!(
            "the notification could not be passed on: {error}"
        )))
    })
}

fn wait_until(child: &mut Child, deadline: Instant) -> Result<Option<ExitStatus>, WindowsFailure> {
    loop {
        let status = child
            .try_wait()
            .map_err(|error| WindowsFailure::Unclear(failed(error.to_string())))?;
        if status.is_some() || Instant::now() >= deadline {
            return Ok(status);
        }
        thread::sleep(EXIT_POLL);
    }
}

fn read_exit(status: ExitStatus) -> Result<(), WindowsFailure> {
    if status.success() {
        return Ok(());
    }
    let detail = format!("the Windows program ended with {status}");
    let problem = match status.code() {
        Some(EXIT_NO_DESKTOP) => NotificationProblem::NoWindowsDesktop,
        Some(EXIT_TURNED_OFF) => NotificationProblem::TurnedOffInWindows,
        Some(EXIT_NOT_SHOWN) => NotificationProblem::WindowsFailed,
        _ => return Err(WindowsFailure::Unclear(failed(detail))),
    };
    Err(WindowsFailure::NotShown(NoticeError { problem, detail }))
}

fn toast_xml(notice: &Notice) -> String {
    format!(
        concat!(
            r#"<toast><visual><binding template="ToastGeneric">"#,
            r#"<text>{}</text><text>{}</text><text placement="attribution">crewdeck</text>"#,
            r#"</binding></visual><audio silent="true"/></toast>"#,
        ),
        escape_xml(&notice.title),
        escape_xml(&notice.body),
    )
}

fn escape_xml(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' | '\n' | '\r' => escaped.push(character),
            '\u{fffe}' | '\u{ffff}' => {}
            _ if character < ' ' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

fn find_powershell() -> Result<WindowsProgram, NoticeError> {
    if !interop_is_on(Path::new(BINARY_FORMATS)) {
        return Err(NoticeError {
            problem: NotificationProblem::InteropOff,
            detail: "WSL is set not to start Windows programs".to_owned(),
        });
    }
    let mounts = fs::read_to_string(MOUNTS).map_err(|error| failed(error.to_string()))?;
    let path = windows_drives(&mounts)
        .into_iter()
        .map(|drive| drive.join(POWERSHELL))
        .find(|path| path.is_file())
        .ok_or_else(|| NoticeError {
            problem: NotificationProblem::WindowsDriveMissing,
            detail: "no mounted Windows drive holds Windows PowerShell".to_owned(),
        })?;
    Ok(WindowsProgram {
        path,
        args: POWERSHELL_ARGS.map(str::to_owned).to_vec(),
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
    fn an_untrusted_title_stays_plain_text_in_the_toast() {
        let xml = toast_xml(&Notice {
            title: "HA-1: \"q\" 'a' `b` $(calc) </text><x>&amp;\u{0}\u{1b}\u{ffff} \u{1f680} Tiếng Việt\nnext"
                .to_owned(),
            body: "Decision needed".to_owned(),
        });
        assert_eq!(
            xml,
            concat!(
                "<toast><visual><binding template=\"ToastGeneric\"><text>",
                "HA-1: &quot;q&quot; &apos;a&apos; `b` $(calc) &lt;/text&gt;&lt;x&gt;&amp;amp; ",
                "\u{1f680} Tiếng Việt\nnext</text><text>Decision needed</text>",
                "<text placement=\"attribution\">crewdeck</text></binding></visual>",
                "<audio silent=\"true\"/></toast>",
            )
        );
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
