use crewdeck_forge::short_public_line;
use crewdeck_types::{
    Card, HookCard, HookFailedCheck, HookFinishedTask, HookMessage, HookPullRequest, HookResult,
    HookTask, HookWaitingCard, Project, Task,
};
use jiff::Timestamp;
use url::Url;

use crate::{Error, Result};

const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";

#[derive(Debug, Clone)]
pub struct Subject {
    timestamp: String,
    task: HookTask,
    private_folders: Vec<String>,
}

impl Subject {
    pub fn new(
        project: &Project,
        task: &Task,
        task_folder: Option<&str>,
        at_ms: i64,
    ) -> Result<Self> {
        let private_folders = std::iter::once(project.repo_path.as_str())
            .chain(task_folder)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok(Self {
            timestamp: Timestamp::from_millisecond(at_ms)?
                .strftime(TIME_FORMAT)
                .to_string(),
            task: HookTask {
                project: short_public_line(&project.name, &private_folders),
                task: project.task_key(task.number),
                title: short_public_line(&task.title, &private_folders),
            },
            private_folders,
        })
    }

    #[must_use]
    pub fn task_started(self) -> HookMessage {
        HookMessage::TaskStarted {
            timestamp: self.timestamp,
            data: self.task,
        }
    }

    pub fn card_waiting(self, card: &Card, url: Option<&str>) -> Result<HookMessage> {
        Ok(HookMessage::CardWaiting {
            timestamp: self.timestamp,
            data: HookWaitingCard {
                task: self.task,
                card: HookCard {
                    kind: card.purpose,
                    title: short_public_line(&card.title, &self.private_folders),
                },
                url: optional_web_link(url)?,
            },
        })
    }

    pub fn pull_request_opened(self, url: &str) -> Result<HookMessage> {
        Ok(HookMessage::PullRequestOpened {
            timestamp: self.timestamp,
            data: HookPullRequest {
                task: self.task,
                url: web_link(url)?,
            },
        })
    }

    pub fn check_failed(self, check: &str, url: Option<&str>) -> Result<HookMessage> {
        Ok(HookMessage::CheckFailed {
            timestamp: self.timestamp,
            data: HookFailedCheck {
                task: self.task,
                check: short_public_line(check, &self.private_folders),
                url: optional_web_link(url)?,
            },
        })
    }

    pub fn task_finished(self, result: HookResult, url: Option<&str>) -> Result<HookMessage> {
        Ok(HookMessage::TaskFinished {
            timestamp: self.timestamp,
            data: HookFinishedTask {
                task: self.task,
                result,
                url: optional_web_link(url)?,
            },
        })
    }

    #[must_use]
    pub fn crewmate_stopped(self) -> HookMessage {
        HookMessage::CrewmateStopped {
            timestamp: self.timestamp,
            data: self.task,
        }
    }
}

fn optional_web_link(text: Option<&str>) -> Result<Option<String>> {
    text.filter(|text| !text.trim().is_empty())
        .map(web_link)
        .transpose()
}

fn web_link(text: &str) -> Result<String> {
    let mut url = Url::parse(text)?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(Error::LinkScheme(url.scheme().to_owned()));
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Ok(url.into())
}
