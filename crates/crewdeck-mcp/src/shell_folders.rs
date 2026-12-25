use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use axum::Extension;
use axum::body::Bytes;
use axum::http::StatusCode;
use serde::Deserialize;

use crate::Caller;

const REPORTS_MAX: usize = 64;

#[derive(Debug, Default)]
pub struct ShellFolders {
    reports: Mutex<VecDeque<Report>>,
}

#[derive(Debug)]
struct Report {
    call_id: String,
    folder: Option<PathBuf>,
}

impl ShellFolders {
    pub fn report(&self, call_id: String, folder: PathBuf) {
        let mut reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = reports.iter_mut().find(|known| known.call_id == call_id) {
            if known.folder.as_ref() != Some(&folder) {
                known.folder = None;
            }
            return;
        }
        if reports.len() == REPORTS_MAX {
            reports.pop_front();
        }
        reports.push_back(Report {
            call_id,
            folder: Some(folder),
        });
    }

    pub fn take(&self, call_id: &str) -> Option<PathBuf> {
        let mut reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        let index = reports.iter().position(|known| known.call_id == call_id)?;
        reports.remove(index)?.folder
    }
}

#[derive(Deserialize)]
struct ToolUse {
    hook_event_name: String,
    tool_name: String,
    tool_use_id: String,
    cwd: PathBuf,
}

pub(crate) async fn receive(Extension(caller): Extension<Caller>, body: Bytes) -> StatusCode {
    let Ok(tool_use) = serde_json::from_slice::<ToolUse>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    if tool_use.hook_event_name != "PreToolUse"
        || tool_use.tool_name != "Bash"
        || tool_use.tool_use_id.is_empty()
        || !tool_use.cwd.is_absolute()
    {
        return StatusCode::BAD_REQUEST;
    }
    caller
        .shell_folders
        .report(tool_use.tool_use_id, tool_use.cwd);
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{REPORTS_MAX, ShellFolders};

    #[test]
    fn a_report_is_used_once() {
        let folders = ShellFolders::default();
        folders.report("call".to_owned(), PathBuf::from("/work"));
        folders.report("call".to_owned(), PathBuf::from("/work"));
        assert_eq!(folders.take("other"), None);
        assert_eq!(folders.take("call"), Some(PathBuf::from("/work")));
        assert_eq!(folders.take("call"), None);
    }

    #[test]
    fn two_different_reports_for_one_call_count_as_none() {
        let folders = ShellFolders::default();
        for folder in ["/work", "/work/ui", "/work"] {
            folders.report("call".to_owned(), PathBuf::from(folder));
        }
        assert_eq!(folders.take("call"), None);
    }

    #[test]
    fn old_reports_make_room_for_new_ones() {
        let folders = ShellFolders::default();
        for index in 0..=REPORTS_MAX {
            folders.report(format!("call-{index}"), PathBuf::from("/work"));
        }
        assert_eq!(folders.take("call-0"), None);
        assert!(folders.take("call-1").is_some());
        assert!(folders.take(&format!("call-{REPORTS_MAX}")).is_some());
    }
}
