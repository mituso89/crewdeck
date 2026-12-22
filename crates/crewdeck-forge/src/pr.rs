#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
    pub draft: bool,
    pub mergeable: Mergeable,
    pub merge_state: MergeState,
    pub head: String,
    pub branch: String,
    pub base: String,
    pub cross_repository: bool,
    pub checks: Vec<CheckResult>,
    pub rules: MergeRules,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRules {
    pub queued: bool,
    pub auto_merge: bool,
    pub merge_queue: bool,
    pub can_write: bool,
    pub squash_allowed: bool,
    pub review: ReviewDecision,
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
        self.state == PullRequestState::Open
            && (self.mergeable == Mergeable::Unknown || self.merge_state == MergeState::Unknown)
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
        match &self.state {
            PullRequestState::Open => {}
            PullRequestState::Closed => {
                return Some(
                    "The pull request was closed on GitHub without merging. Reopen it there to merge it."
                        .to_owned(),
                );
            }
            PullRequestState::Merged => {
                return Some("The pull request was already merged on GitHub.".to_owned());
            }
            PullRequestState::Other(state) => {
                return Some(format!("GitHub reports the pull request as {state}."));
            }
        }
        if self.draft {
            return Some(
                "The pull request is a draft. Mark it ready for review on GitHub.".to_owned(),
            );
        }
        if self.rules.queued || self.rules.auto_merge {
            return Some(
                "GitHub is already set to merge this pull request by itself, so crewdeck will not merge it."
                    .to_owned(),
            );
        }
        if self.rules.merge_queue {
            return Some(format!(
                "{} uses a merge queue. crewdeck does not add pull requests to a queue; merge it on GitHub.",
                self.base
            ));
        }
        if self.mergeable == Mergeable::Conflicting || self.merge_state == MergeState::Dirty {
            return Some(format!("The pull request conflicts with {}.", self.base));
        }
        if !self.rules.can_write {
            return Some(
                "Your GitHub account is not allowed to merge in this repository.".to_owned(),
            );
        }
        if !self.rules.squash_allowed {
            return Some(
                "The repository does not allow squash merging, which is the only way crewdeck merges. Merge it on GitHub."
                    .to_owned(),
            );
        }
        self.check_problem()
            .or_else(|| self.review_problem())
            .or_else(|| self.merge_state_problem())
    }

    fn check_problem(&self) -> Option<String> {
        for state in [CheckState::Failed, CheckState::Pending, CheckState::Unknown] {
            let names = self
                .checks
                .iter()
                .filter(|check| check.state == state)
                .map(|check| check.name.as_str())
                .collect::<Vec<_>>();
            if !names.is_empty() {
                let lead = match state {
                    CheckState::Failed => "These checks failed",
                    CheckState::Pending => "These checks are still running",
                    CheckState::Unknown | CheckState::Passed => {
                        "GitHub does not say if these checks passed"
                    }
                };
                return Some(format!("{lead}: {}.", names.join(", ")));
            }
        }
        None
    }

    fn review_problem(&self) -> Option<String> {
        match self.rules.review {
            ReviewDecision::Settled => None,
            ReviewDecision::Required => {
                Some("The repository needs an approving review on GitHub first.".to_owned())
            }
            ReviewDecision::ChangesRequested => {
                Some("A reviewer on GitHub asked for changes.".to_owned())
            }
        }
    }

    fn merge_state_problem(&self) -> Option<String> {
        if self.is_undecided() {
            return Some("GitHub is still working out if this can be merged.".to_owned());
        }
        match &self.merge_state {
            MergeState::Clean if self.mergeable == Mergeable::Mergeable => None,
            MergeState::Behind => Some(format!(
                "The repository wants the branch brought up to date with {} first.",
                self.base
            )),
            MergeState::Blocked => {
                Some("The repository's rules on GitHub block this merge.".to_owned())
            }
            state => Some(format!(
                "GitHub reports the merge state as {}.",
                state.as_str()
            )),
        }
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

    pub(crate) fn parse(value: &str) -> Self {
        match value.to_ascii_uppercase().as_str() {
            "OPEN" => Self::Open,
            "CLOSED" => Self::Closed,
            "MERGED" => Self::Merged,
            _ => Self::Other(value.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mergeable {
    Mergeable,
    Conflicting,
    Unknown,
    Other(String),
}

impl Mergeable {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Mergeable => "mergeable",
            Self::Conflicting => "conflicting",
            Self::Unknown => "unknown",
            Self::Other(value) => value,
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value.to_ascii_uppercase().as_str() {
            "MERGEABLE" => Self::Mergeable,
            "CONFLICTING" => Self::Conflicting,
            "UNKNOWN" => Self::Unknown,
            _ => Self::Other(value.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeState {
    Behind,
    Blocked,
    Clean,
    Dirty,
    Draft,
    HasHooks,
    Unknown,
    Unstable,
    Other(String),
}

impl MergeState {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Behind => "behind",
            Self::Blocked => "blocked",
            Self::Clean => "clean",
            Self::Dirty => "dirty",
            Self::Draft => "draft",
            Self::HasHooks => "has hooks",
            Self::Unknown => "unknown",
            Self::Unstable => "unstable",
            Self::Other(value) => value,
        }
    }

    pub(crate) fn parse(value: &str) -> Self {
        match value.to_ascii_uppercase().as_str() {
            "BEHIND" => Self::Behind,
            "BLOCKED" => Self::Blocked,
            "CLEAN" => Self::Clean,
            "DIRTY" => Self::Dirty,
            "DRAFT" => Self::Draft,
            "HAS_HOOKS" => Self::HasHooks,
            "UNKNOWN" => Self::Unknown,
            "UNSTABLE" => Self::Unstable,
            _ => Self::Other(value.to_owned()),
        }
    }
}
