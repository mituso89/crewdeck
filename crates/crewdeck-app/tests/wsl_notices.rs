#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewdeck_app::{Notice, NoticeError, NoticeService, Notices, WindowsProgram, WslNotices};
use crewdeck_types::NotificationProblem;

const PATIENT: Duration = Duration::from_secs(20);
const HANG: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
struct LinuxService {
    answers: bool,
    shown: Arc<Mutex<Vec<Notice>>>,
}

impl NoticeService for LinuxService {
    fn check(&self) -> Option<Result<(), NoticeError>> {
        Some(if self.answers {
            Ok(())
        } else {
            Err(NoticeError::no_service(&"no bus"))
        })
    }

    fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
        self.shown.lock().unwrap().push(notice.clone());
        if self.answers {
            Ok(())
        } else {
            Err(NoticeError::no_service(&"no bus"))
        }
    }
}

impl LinuxService {
    fn answering() -> Self {
        Self {
            answers: true,
            ..Self::default()
        }
    }
}

type Located = Result<WindowsProgram, NoticeError>;

fn clear_failures() -> Vec<(fn() -> Located, NotificationProblem)> {
    vec![
        (
            || {
                Err(NoticeError {
                    problem: NotificationProblem::InteropOff,
                    detail: "interop is off".to_owned(),
                })
            },
            NotificationProblem::InteropOff,
        ),
        (
            || {
                Err(NoticeError {
                    problem: NotificationProblem::WindowsDriveMissing,
                    detail: "no drive".to_owned(),
                })
            },
            NotificationProblem::WindowsDriveMissing,
        ),
        (
            || {
                Ok(WindowsProgram {
                    path: PathBuf::from("/nonexistent/powershell.exe"),
                    args: Vec::new(),
                })
            },
            NotificationProblem::WindowsFailed,
        ),
        (
            || Ok(stand_in("stand_in_exits", Path::new("40"))),
            NotificationProblem::NoWindowsDesktop,
        ),
        (
            || Ok(stand_in("stand_in_exits", Path::new("41"))),
            NotificationProblem::TurnedOffInWindows,
        ),
        (
            || Ok(stand_in("stand_in_exits", Path::new("42"))),
            NotificationProblem::WindowsFailed,
        ),
    ]
}

fn assert_unclear<F>(limit: Duration, locate: F)
where
    F: Fn() -> Located + Send + Sync + 'static,
{
    let linux = LinuxService::answering();
    let notices = WslNotices::with_program(linux.clone(), limit, locate);
    let started = Instant::now();
    assert_eq!(
        problem(notices.check().unwrap()),
        Some(NotificationProblem::WindowsFailed)
    );
    assert_eq!(
        problem(notices.show(&notice("Q"))),
        Some(NotificationProblem::WindowsFailed)
    );
    assert!(started.elapsed() < HANG / 2);
    assert!(linux.shown.lock().unwrap().is_empty());
}

fn stand_in(name: &str, extra: &Path) -> WindowsProgram {
    WindowsProgram {
        path: std::env::current_exe().unwrap(),
        args: ["--ignored", "--exact", name, &extra.to_string_lossy()]
            .map(str::to_owned)
            .to_vec(),
    }
}

fn windows_with(name: &'static str, limit: Duration, extra: PathBuf) -> WslNotices<LinuxService> {
    WslNotices::with_program(LinuxService::default(), limit, move || {
        Ok(stand_in(name, &extra))
    })
}

fn notice(title: &str) -> Notice {
    Notice {
        title: title.to_owned(),
        body: "Decision needed".to_owned(),
    }
}

fn problem(result: Result<(), NoticeError>) -> Option<NotificationProblem> {
    result.err().map(|error| error.problem)
}

#[test]
#[ignore = "runs only as the stand-in for the Windows program"]
fn stand_in_records() {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    std::fs::write(std::env::args().next_back().unwrap(), input).unwrap();
}

#[test]
#[ignore = "runs only as the stand-in for the Windows program"]
fn stand_in_hangs() {
    std::thread::sleep(HANG);
}

#[test]
#[ignore = "runs only as the stand-in for the Windows program"]
fn stand_in_exits() {
    let code = std::env::args().next_back().unwrap();
    std::process::exit(code.parse().unwrap());
}

#[test]
fn a_title_reaches_windows_only_as_escaped_standard_input() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("input.xml");
    let windows = windows_with("stand_in_records", PATIENT, record.clone());
    for (title, escaped) in [
        (
            "\"double\" 'single'",
            "&quot;double&quot; &apos;single&apos;",
        ),
        ("`whoami` $(whoami) ; & |", "`whoami` $(whoami) ; &amp; |"),
        ("one\ntwo", "one\ntwo"),
        ("</text><b>&lt;", "&lt;/text&gt;&lt;b&gt;&amp;lt;"),
        (
            "\u{1f680} Chọn cơ sở dữ liệu",
            "\u{1f680} Chọn cơ sở dữ liệu",
        ),
    ] {
        windows.show(&notice(title)).unwrap();
        let input = std::fs::read_to_string(&record).unwrap();
        assert!(input.starts_with("<toast>"), "{input}");
        assert!(
            input.contains(&format!("<text>{escaped}</text>")),
            "{input}"
        );
        assert!(input.contains("<text>Decision needed</text>"), "{input}");
    }
}

#[test]
fn a_check_asks_windows_without_sending_a_notification() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("input.xml");
    let windows = windows_with("stand_in_records", PATIENT, record.clone());
    windows.check().unwrap().unwrap();
    assert_eq!(std::fs::read(&record).unwrap(), b"");
}

#[test]
fn a_notification_shown_in_windows_is_not_sent_to_linux() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("input.xml");
    let linux = LinuxService::answering();
    let extra = record.clone();
    let notices = WslNotices::with_program(linux.clone(), PATIENT, move || {
        Ok(stand_in("stand_in_records", &extra))
    });
    notices.show(&notice("Which one?")).unwrap();
    assert!(
        std::fs::read_to_string(&record)
            .unwrap()
            .contains("Which one?")
    );
    assert!(linux.shown.lock().unwrap().is_empty());
}

#[test]
fn a_notification_that_windows_did_not_show_is_sent_to_linux_once() {
    for (locate, reason) in clear_failures() {
        let linux = LinuxService::answering();
        let notices = WslNotices::with_program(linux.clone(), PATIENT, locate);
        assert_eq!(problem(notices.check().unwrap()), None, "{reason:?}");
        assert!(linux.shown.lock().unwrap().is_empty(), "{reason:?}");
        assert_eq!(problem(notices.show(&notice("Q"))), None, "{reason:?}");
        assert_eq!(*linux.shown.lock().unwrap(), [notice("Q")], "{reason:?}");
    }
}

#[test]
fn the_windows_reason_is_kept_when_linux_fails_too() {
    for (locate, reason) in clear_failures() {
        let notices = WslNotices::with_program(LinuxService::default(), PATIENT, locate);
        assert_eq!(problem(notices.check().unwrap()), Some(reason));
        assert_eq!(problem(notices.show(&notice("Q"))), Some(reason));
    }
}

#[test]
fn an_unexpected_exit_code_is_reported_without_asking_linux() {
    assert_unclear(PATIENT, || Ok(stand_in("stand_in_exits", Path::new("1"))));
}

#[test]
fn a_slow_windows_program_is_given_up_on_without_asking_linux() {
    assert_unclear(Duration::from_millis(300), || {
        Ok(stand_in("stand_in_hangs", Path::new("")))
    });
}

#[test]
fn a_windows_drive_that_does_not_answer_is_given_up_on_without_asking_linux() {
    assert_unclear(Duration::ZERO, || {
        std::thread::sleep(HANG);
        Err(NoticeError::no_service(&"too late"))
    });
}

#[tokio::test]
async fn the_reason_from_windows_is_kept_for_settings() {
    let notices = Notices::new(Arc::new(windows_with(
        "stand_in_exits",
        PATIENT,
        PathBuf::from("40"),
    )));
    notices.check().await;
    assert_eq!(
        notices.problem(),
        Some(NotificationProblem::NoWindowsDesktop)
    );
}
