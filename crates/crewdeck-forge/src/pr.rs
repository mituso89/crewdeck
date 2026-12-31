use crewdeck_types::PullRequestNeed;

use crate::host::HostWords;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) text: String,
    pub(crate) need: Option<PullRequestNeed>,
}

impl Problem {
    pub(crate) fn waiting(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            need: None,
        }
    }

    pub(crate) fn needs(need: PullRequestNeed, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            need: Some(need),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
    pub head: String,
    pub branch: String,
    pub base: String,
    pub cross_repository: bool,
    pub merge_failed: bool,
    pub checks: Vec<CheckResult>,
    pub readiness: MergeReadiness,
    pub words: HostWords,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReadiness {
    pub draft: bool,
    pub merges_by_itself: bool,
    pub needs_queue: bool,
    pub conflicts: bool,
    pub may_merge: bool,
    pub squash_allowed: bool,
    pub review: ReviewDecision,
    pub answer: MergeAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeAnswer {
    Ready,
    Undecided,
    Behind,
    Blocked,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    Conflict,
    Behind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDecision {
    Settled,
    Required,
    ChangesRequested,
}

impl PullRequest {
    #[must_use]
    pub fn is_merge_ready(&self) -> bool {
        self.readiness_problem().is_none()
    }

    pub(crate) fn is_undecided(&self) -> bool {
        self.state == PullRequestState::Open && self.readiness.answer == MergeAnswer::Undecided
    }

    pub(crate) fn refusal(&self) -> Option<Refusal> {
        let ready = &self.readiness;
        if self.state != PullRequestState::Open
            || ready.draft
            || ready.merges_by_itself
            || ready.needs_queue
            || ready.answer == MergeAnswer::Undecided
        {
            None
        } else if ready.conflicts {
            Some(Refusal::Conflict)
        } else {
            (ready.answer == MergeAnswer::Behind).then_some(Refusal::Behind)
        }
    }

    pub(crate) fn failed_merge(&self) -> Option<String> {
        self.merge_failed
            .then(|| self.readiness_problem())
            .flatten()
    }

    pub(crate) fn check_lines(&self) -> Vec<String> {
        let mut lines = self
            .checks
            .iter()
            .map(|check| format!("{}: {}", check.name, check.state.as_str()))
            .collect::<Vec<_>>();
        lines.sort();
        lines
    }

    #[must_use]
    pub fn readiness_problem(&self) -> Option<String> {
        self.problem().map(|problem| problem.text)
    }

    pub(crate) fn problem(&self) -> Option<Problem> {
        let HostWords { host, request, .. } = self.words;
        match &self.state {
            PullRequestState::Open => {}
            PullRequestState::Closed => {
                return Some(Problem::needs(
                    PullRequestNeed::Closed,
                    format!(
                        "The {request} was closed on {host} without merging. Reopen it there to merge it."
                    ),
                ));
            }
            PullRequestState::Merged => {
                return Some(Problem::needs(
                    PullRequestNeed::Finish,
                    format!("The {request} was already merged on {host}."),
                ));
            }
            PullRequestState::Other(state) => {
                return Some(Problem::needs(
                    PullRequestNeed::Attention,
                    format!("{host} reports the {request} as {state}."),
                ));
            }
        }
        if self.readiness.draft {
            return Some(Problem::needs(
                PullRequestNeed::Attention,
                format!("The {request} is a draft. Mark it ready for review on {host}."),
            ));
        }
        if self.readiness.merges_by_itself {
            return Some(Problem::waiting(format!(
                "{host} is already set to merge this {request} by itself, so crewdeck will not merge it."
            )));
        }
        if self.readiness.needs_queue {
            return Some(Problem::needs(
                PullRequestNeed::Attention,
                format!(
                    "{} uses a merge queue. crewdeck does not add {request}s to a queue; merge it on {host}.",
                    self.base
                ),
            ));
        }
        if self.readiness.conflicts {
            return Some(Problem::needs(
                PullRequestNeed::Conflict,
                format!("The {request} conflicts with {}.", self.base),
            ));
        }
        if !self.readiness.may_merge {
            return Some(Problem::needs(
                PullRequestNeed::Attention,
                format!("Your {host} account is not allowed to merge in this repository."),
            ));
        }
        if !self.readiness.squash_allowed {
            return Some(Problem::needs(
                PullRequestNeed::Attention,
                format!(
                    "The repository does not allow squash merging, which is the only way crewdeck merges. Merge it on {host}."
                ),
            ));
        }
        self.check_problem()
            .or_else(|| self.review_problem())
            .or_else(|| self.answer_problem())
    }

    fn check_problem(&self) -> Option<Problem> {
        let unknown = format!("{} does not say if these checks passed", self.words.host);
        for (state, need, lead) in [
            (
                CheckState::Failed,
                Some(PullRequestNeed::FailedCheck),
                "These checks failed",
            ),
            (CheckState::Pending, None, "These checks are still running"),
            (
                CheckState::Unknown,
                Some(PullRequestNeed::Attention),
                unknown.as_str(),
            ),
        ] {
            let names = self
                .checks
                .iter()
                .filter(|check| check.state == state)
                .map(|check| check.name.as_str())
                .collect::<Vec<_>>();
            if !names.is_empty() {
                return Some(Problem {
                    text: format!("{lead}: {}.", names.join(", ")),
                    need,
                });
            }
        }
        None
    }

    fn review_problem(&self) -> Option<Problem> {
        let host = self.words.host;
        let text = match self.readiness.review {
            ReviewDecision::Settled => return None,
            ReviewDecision::Required => {
                format!("The repository needs an approving review on {host} first.")
            }
            ReviewDecision::ChangesRequested => format!("A reviewer on {host} asked for changes."),
        };
        Some(Problem::needs(PullRequestNeed::Review, text))
    }

    fn answer_problem(&self) -> Option<Problem> {
        let host = self.words.host;
        let text = match &self.readiness.answer {
            MergeAnswer::Ready => return None,
            MergeAnswer::Undecided => {
                return Some(Problem::waiting(format!(
                    "{host} is still working out if this can be merged."
                )));
            }
            MergeAnswer::Behind => format!(
                "The repository wants the branch brought up to date with {} first.",
                self.base
            ),
            MergeAnswer::Blocked => format!("The repository's rules on {host} block this merge."),
            MergeAnswer::Other(state) => format!("{host} reports the merge state as {state}."),
        };
        Some(Problem::needs(PullRequestNeed::Attention, text))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub name: String,
    pub state: CheckState,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    Pending,
    Unknown,
}

impl CheckState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
    Other(String),
}

impl PullRequestState {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
            Self::Other(value) => value,
        }
    }
}
