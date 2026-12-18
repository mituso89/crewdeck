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
}

impl PullRequest {
    #[must_use]
    pub fn is_merge_ready(&self) -> bool {
        self.state == PullRequestState::Open
            && !self.draft
            && self.mergeable == Mergeable::Mergeable
            && self.merge_state == MergeState::Clean
            && self
                .checks
                .iter()
                .all(|check| check.state == CheckState::Passed)
    }

    #[must_use]
    pub fn readiness_problem(&self) -> Option<String> {
        if self.state != PullRequestState::Open {
            return Some(format!("pull request state is {}", self.state.as_str()));
        }
        if self.draft {
            return Some("pull request is a draft".to_owned());
        }
        if self.mergeable != Mergeable::Mergeable {
            return Some(format!(
                "pull request mergeability is {}",
                self.mergeable.as_str()
            ));
        }
        if self.merge_state != MergeState::Clean {
            return Some(format!(
                "pull request merge state is {}",
                self.merge_state.as_str()
            ));
        }
        self.checks
            .iter()
            .find(|check| check.state != CheckState::Passed)
            .map(|check| format!("check {} is {}", check.name, check.state.as_str()))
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
