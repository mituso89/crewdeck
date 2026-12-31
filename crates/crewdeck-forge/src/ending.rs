use crewdeck_types::{CareLevel, PullRequestEnd, RequiredChecks, TaskState as State};

use crate::card::{self, PullRequestRecord};
use crate::host::HostWords;
use crate::{PullRequest, PullRequestState, TaskState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskWork {
    pub(crate) head: String,
    pub(crate) blocked: Option<String>,
    pub(crate) untested: Option<String>,
    pub(crate) checks: RequiredChecks,
    pub(crate) stands_on_target: Option<bool>,
}

pub(crate) enum Standing {
    Open(Box<PullRequest>),
    Ended(Ended),
}

pub(crate) struct Ended {
    pub(crate) end: PullRequestEnd,
    pub(crate) head: String,
    pub(crate) base: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndingKind {
    Merged,
    MergedWithoutNewerCommits,
    MergedAtAnotherCommit,
    MergedWithoutReview,
    Closed,
}

impl EndingKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Merged => "Merged",
            Self::MergedWithoutNewerCommits => "Merged without the newer commits",
            Self::MergedAtAnotherCommit => "Merged at another commit",
            Self::MergedWithoutReview => "Merged without a review",
            Self::Closed => "Closed without merging",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ending {
    pub kind: EndingKind,
    pub url: String,
    pub head: String,
    pub task_head: String,
    pub pressed: bool,
    pub words: HostWords,
}

impl Standing {
    pub(crate) fn new(status: PullRequest) -> Self {
        let end = match status.state {
            PullRequestState::Closed => PullRequestEnd::Closed,
            PullRequestState::Merged => PullRequestEnd::Merged,
            PullRequestState::Open | PullRequestState::Other(_) => {
                return Self::Open(Box::new(status));
            }
        };
        Self::Ended(Ended {
            end,
            head: status.head,
            base: status.base,
        })
    }
}

impl Ended {
    pub(crate) fn known(state: &TaskState) -> Option<Self> {
        let shown = card::latest_merge_card(&state.events).map(|(_, shown)| shown);
        let base = shown
            .as_ref()
            .and_then(|shown| shown.base.clone())
            .unwrap_or_else(|| card::UNKNOWN_BASE.to_owned());
        if let Some(head) = card::recorded_merge(&state.events) {
            return Some(Self {
                end: PullRequestEnd::Merged,
                head: head.to_owned(),
                base,
            });
        }
        let shown = shown?;
        let end = shown.ended?;
        let is_final = end == PullRequestEnd::Merged
            || matches!(
                state.task.state,
                State::Done | State::Failed | State::Cancelled
            );
        is_final.then_some(Self {
            end,
            head: shown.head,
            base,
        })
    }

    pub(crate) fn agreed(state: &TaskState) -> Option<Self> {
        let shown = card::agreed_finish(&state.events, &state.cards)?;
        Some(Self {
            end: shown.ended?,
            head: shown.head,
            base: shown.base?,
        })
    }
}

impl Ending {
    pub(crate) fn new(
        state: &TaskState,
        record: &PullRequestRecord,
        ended: &Ended,
        work: &TaskWork,
        reviewed: bool,
    ) -> Self {
        let is_task_commit = ended.head == work.head;
        let is_own = ended.head == record.head
            || card::has_merged(&state.events, &record.url, &ended.head)
            || (is_task_commit && (reviewed || state.project.care != CareLevel::Default));
        let kind = match ended.end {
            PullRequestEnd::Closed => EndingKind::Closed,
            PullRequestEnd::Merged if is_own && is_task_commit => EndingKind::Merged,
            PullRequestEnd::Merged if is_own => EndingKind::MergedWithoutNewerCommits,
            PullRequestEnd::Merged if is_task_commit => EndingKind::MergedWithoutReview,
            PullRequestEnd::Merged => EndingKind::MergedAtAnotherCommit,
        };
        Self {
            kind,
            url: record.url.clone(),
            head: ended.head.clone(),
            task_head: work.head.clone(),
            pressed: card::pressed_finish(state, ended, &work.head)
                || (kind == EndingKind::Merged && card::pressed_merge(state, &ended.head)),
            words: state.words,
        }
    }

    #[must_use]
    pub fn is_own_merge(&self) -> bool {
        matches!(
            self.kind,
            EndingKind::Merged | EndingKind::MergedWithoutNewerCommits
        )
    }

    #[must_use]
    pub fn label(&self) -> &'static str {
        self.kind.label()
    }

    #[must_use]
    pub fn summary(&self) -> String {
        let Self {
            head,
            task_head,
            words,
            ..
        } = self;
        let HostWords { host, request, .. } = words;
        match self.kind {
            EndingKind::Merged => {
                format!("The {request} is merged on {host} at commit {head}.")
            }
            EndingKind::MergedWithoutNewerCommits => format!(
                "The {request} is merged on {host} at commit {head}. The task on this computer is at commit {task_head}, and its newer commits are not merged."
            ),
            EndingKind::MergedAtAnotherCommit => format!(
                "The {request} was merged on {host} at commit {head}, which is not this task's commit. The task on this computer is at commit {task_head}, and crewdeck did not merge it."
            ),
            EndingKind::MergedWithoutReview => format!(
                "The {request} was merged on {host} at commit {head}. That is this task's commit, but it has no matching review, and crewdeck did not merge it."
            ),
            EndingKind::Closed => format!(
                "The {request} was closed on {host} without merging. The task on this computer is at commit {task_head}."
            ),
        }
    }
}
