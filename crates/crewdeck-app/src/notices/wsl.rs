use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{
    LocateWindowsProgram, WindowsError, WindowsProgram, ask_windows, find_powershell,
};
use crewdeck_types::NotificationProblem;

use super::{Notice, NoticeError, NoticeService};

const SCRIPT: &str = include_str!("toast.ps1");

const EXIT_NO_DESKTOP: i32 = 40;
const EXIT_TURNED_OFF: i32 = 41;
const EXIT_NOT_SHOWN: i32 = 42;

const WINDOWS_LIMIT: Duration = Duration::from_secs(20);
const TOTAL_LIMIT: Duration = Duration::from_secs(45);

enum WindowsFailure {
    NotShown(NoticeError),
    Unclear(NoticeError),
}

pub struct WslNotices<L> {
    linux: L,
    locate: Arc<LocateWindowsProgram>,
    limit: Duration,
}

impl<L: NoticeService> WslNotices<L> {
    #[must_use]
    pub fn new(linux: L) -> Self {
        Self::with_program(linux, WINDOWS_LIMIT, || find_powershell(SCRIPT))
    }

    #[must_use]
    pub fn with_program<F>(linux: L, limit: Duration, locate: F) -> Self
    where
        F: Fn() -> Result<WindowsProgram, WindowsError> + Send + Sync + 'static,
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
        let answer = ask_windows(&self.locate, input.into_bytes(), self.limit)
            .map_err(|error| windows_failure(&error))?;
        read_exit(answer.status)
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

fn windows_failure(error: &WindowsError) -> WindowsFailure {
    let problem = match error {
        WindowsError::InteropOff => NotificationProblem::InteropOff,
        WindowsError::DriveMissing => NotificationProblem::WindowsDriveMissing,
        WindowsError::NotStarted(_) | WindowsError::Unclear(_) => {
            NotificationProblem::WindowsFailed
        }
    };
    let notice = NoticeError {
        problem,
        detail: error.to_string(),
    };
    match error {
        WindowsError::Unclear(_) => WindowsFailure::Unclear(notice),
        _ => WindowsFailure::NotShown(notice),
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
        _ => {
            return Err(WindowsFailure::Unclear(NoticeError {
                problem: NotificationProblem::WindowsFailed,
                detail,
            }));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
