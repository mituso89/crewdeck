#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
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
        Ok(())
    }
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
fn a_linux_service_that_answers_is_used_instead_of_windows() {
    let linux = LinuxService {
        answers: true,
        ..LinuxService::default()
    };
    let located = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&located);
    let notices = WslNotices::with_program(linux.clone(), PATIENT, move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(NoticeError::no_service(&"not expected"))
    });
    notices.check().unwrap().unwrap();
    notices.show(&notice("Which one?")).unwrap();
    assert_eq!(*linux.shown.lock().unwrap(), [notice("Which one?")]);
    assert_eq!(located.load(Ordering::SeqCst), 0);
}

#[test]
fn the_answer_of_the_windows_program_names_the_problem() {
    for (code, expected) in [
        ("40", NotificationProblem::NoWindowsDesktop),
        ("41", NotificationProblem::TurnedOffInWindows),
        ("42", NotificationProblem::WindowsFailed),
        ("1", NotificationProblem::WindowsFailed),
    ] {
        let windows = windows_with("stand_in_exits", PATIENT, PathBuf::from(code));
        assert_eq!(problem(windows.check().unwrap()), Some(expected), "{code}");
        assert_eq!(
            problem(windows.show(&notice("Q"))),
            Some(expected),
            "{code}"
        );
    }
}

#[test]
fn a_windows_program_that_cannot_start_is_reported() {
    let windows = WslNotices::with_program(LinuxService::default(), PATIENT, || {
        Ok(WindowsProgram {
            path: PathBuf::from("/nonexistent/powershell.exe"),
            args: Vec::new(),
        })
    });
    assert_eq!(
        problem(windows.show(&notice("Q"))),
        Some(NotificationProblem::WindowsFailed)
    );
}

#[test]
fn a_slow_windows_program_is_given_up_on() {
    let windows = windows_with("stand_in_hangs", Duration::from_millis(300), PathBuf::new());
    let started = Instant::now();
    assert_eq!(
        problem(windows.show(&notice("Q"))),
        Some(NotificationProblem::WindowsTooSlow)
    );
    assert!(started.elapsed() < HANG / 4);
}

#[test]
fn a_windows_drive_that_does_not_answer_is_given_up_on() {
    let windows = WslNotices::with_program(LinuxService::default(), Duration::ZERO, || {
        std::thread::sleep(HANG);
        Err(NoticeError::no_service(&"too late"))
    });
    let started = Instant::now();
    assert_eq!(
        problem(windows.check().unwrap()),
        Some(NotificationProblem::WindowsTooSlow)
    );
    assert!(started.elapsed() < HANG / 4);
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
