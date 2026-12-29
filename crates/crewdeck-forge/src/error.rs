use crewdeck_git::DirtyFile;
use crewdeck_types::{CardId, TaskId};

use crate::text::command_message;

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub const GH_SIGN_IN_COMMAND: &str = "gh auth login";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the GitHub command line program `gh` was not found; install it from https://cli.github.com, then run `{GH_SIGN_IN_COMMAND}`"
    )]
    GhMissing {
        #[source]
        source: std::io::Error,
    },
    #[error(
        "gh is not signed in to GitHub; run `{GH_SIGN_IN_COMMAND}` in a terminal. gh said: {stderr}"
    )]
    NotSignedIn { stderr: String },
    #[error(
        "the project's origin remote is not a repository on github.com, so crewdeck cannot open a pull request for it"
    )]
    NoGitHubOrigin {
        #[source]
        source: crewdeck_git::Error,
    },
    #[error("GitHub could not be reached; check the network. The error was: {stderr}")]
    Offline { stderr: String },
    #[error("GitHub did not answer in time")]
    TimedOut,
    #[error("GitHub's rate limit was reached; wait before trying again. gh said: {stderr}")]
    RateLimited { stderr: String },
    #[error("your GitHub account is not allowed to do this. gh said: {stderr}")]
    NotPermitted { stderr: String },
    #[error("GitHub refused the push: {stderr}")]
    PushRejected { stderr: String },
    #[error("crewdeck did not start gh: {source}")]
    GhNotStarted {
        #[source]
        source: crewdeck_git::Error,
    },
    #[error("gh could not be run: {source}")]
    Process {
        #[source]
        source: std::io::Error,
    },
    #[error("`gh {action}` failed: {stderr}")]
    Gh { action: String, stderr: String },
    #[error(transparent)]
    Store(#[from] crewdeck_store::Error),
    #[error(transparent)]
    Worktree(#[from] crewdeck_git::Error),
    #[error("gh output was malformed: {0}")]
    MalformedOutput(String),
    #[error(
        "worktree for task {task_id} has uncommitted changes; commit or discard them before opening a pull request: {}",
        dirty_paths(files)
    )]
    WorktreeDirty {
        task_id: TaskId,
        files: Vec<DirtyFile>,
    },
    #[error("branch `{branch}` of task {task_id} has no commits ahead of `{base}`")]
    NoCommitsAheadOfBase {
        task_id: TaskId,
        branch: String,
        base: String,
    },
    #[error("task {0} has no recorded pull request")]
    NoPullRequest(TaskId),
    #[error("card {0} is not a pull request merge card")]
    NotMergeCard(CardId),
    #[error("merge card {0} has not been answered")]
    MergeCardUnanswered(CardId),
    #[error("merge card {card_id} has unexpected answer `{answer}`")]
    UnexpectedAnswer { card_id: CardId, answer: String },
    #[error("{0}")]
    MoveRefused(String),
    #[error(
        "the task changed after you looked at what is sent, so nothing was sent; look at it again and press Move once more"
    )]
    MoveChanged,
    #[error(
        "crewdeck could not find out whether GitHub got the task, so it stays locked here; press Move again when GitHub can be reached. The error was: {0}"
    )]
    MoveUnclear(Box<Error>),
    #[error("the card or the GitHub account changed since you looked; check the preview again")]
    SharePreviewChanged,
    #[error(
        "GitHub did not confirm the link, so it may exist ({source}); remove the link of this card, then share it again"
    )]
    ShareUnclear {
        #[source]
        source: Box<Error>,
    },
    #[error(
        "crewdeck could not save the link ({source}) and GitHub did not confirm that the copy is deleted ({removal}), so the secret gist {gist_id} may still exist; remove the link of this card, or delete the gist on GitHub"
    )]
    ShareNotSaved {
        gist_id: String,
        #[source]
        source: crewdeck_store::Error,
        removal: Box<Error>,
    },
    #[error(
        "this link belongs to the GitHub account `{owner}`, but gh now uses `{current}`; run `gh auth switch --user {owner}` in a terminal, then try again"
    )]
    ShareOwnedByAnother { owner: String, current: String },
    #[error("a blocking store read failed to join")]
    Join(#[from] tokio::task::JoinError),
}

fn dirty_paths(files: &[DirtyFile]) -> String {
    files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Error {
    pub(crate) fn from_gh(action: &str, stderr: &str) -> Self {
        let lower = stderr.to_ascii_lowercase();
        let has = |marks: &[&str]| marks.iter().any(|mark| lower.contains(mark));
        let stderr = command_message(stderr);
        if has(&["rate limit"]) {
            return Self::RateLimited { stderr };
        }
        if is_offline(&lower) {
            return Self::Offline { stderr };
        }
        if has(&[
            "not logged",
            "authentication",
            "bad credentials",
            "no oauth token",
            "gh auth login",
            "http 401",
        ]) {
            return Self::NotSignedIn { stderr };
        }
        if has(&[
            "http 403",
            "must have push access",
            "resource not accessible",
            "does not have the correct permissions",
            "must have admin",
        ]) {
            return Self::NotPermitted { stderr };
        }
        Self::Gh {
            action: action.to_owned(),
            stderr,
        }
    }

    pub(crate) fn from_origin(error: crewdeck_git::Error) -> Self {
        match &error {
            crewdeck_git::Error::NetworkTimeout { .. } => Self::TimedOut,
            crewdeck_git::Error::Git {
                command, stderr, ..
            } if ["git push", "git fetch", "git ls-remote"]
                .iter()
                .any(|named| command.starts_with(named)) =>
            {
                let lower = stderr.to_ascii_lowercase();
                let reads_only = command.starts_with("git ls-remote");
                let stderr = command_message(stderr);
                if is_offline(&lower) {
                    Self::Offline { stderr }
                } else if [
                    "403",
                    "permission to",
                    "permission denied",
                    "could not read username",
                ]
                .iter()
                .any(|mark| lower.contains(mark))
                {
                    Self::NotPermitted { stderr }
                } else if reads_only {
                    Self::Worktree(error)
                } else {
                    Self::PushRejected { stderr }
                }
            }
            _ => Self::Worktree(error),
        }
    }

    pub(crate) fn is_not_found(&self) -> bool {
        matches!(self, Self::Gh { stderr, .. } if stderr.contains("(HTTP 404)"))
    }

    pub(crate) fn proves_nothing_was_shared(&self) -> bool {
        match self {
            Self::GhMissing { .. }
            | Self::NotSignedIn { .. }
            | Self::NotPermitted { .. }
            | Self::RateLimited { .. } => true,
            Self::Gh { stderr, .. } => stderr.contains("(HTTP 4"),
            _ => false,
        }
    }

    pub(crate) fn proves_merge_was_not_applied(&self) -> bool {
        match self {
            Self::GhMissing { .. } | Self::GhNotStarted { .. } => true,
            Self::Gh { stderr, .. } | Self::NotPermitted { stderr } => is_known_refusal(stderr),
            _ => false,
        }
    }
}

fn is_known_refusal(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let has = |marks: &[&str]| marks.iter().any(|mark| lower.contains(mark));
    let unclear = has(&[
        "something went wrong",
        "internal server error",
        "already in progress",
        "timeout",
        "timed out",
        "http 401",
        "http 422",
        "http 5",
    ]);
    let required_check = lower.contains("required status check")
        && has(&["expected", "failing", "failed", "pending", "in progress"]);
    !unclear
        && (required_check
            || has(&[
                "is not mergeable",
                "head branch was modified",
                "approving review is required",
                "approving reviews are required",
                "does not have the correct permissions",
                "must have push access",
                "must have admin",
                "resource not accessible",
            ]))
}

fn is_offline(lower: &str) -> bool {
    [
        "error connecting to",
        "dial tcp",
        "no such host",
        "could not resolve host",
        "connection refused",
        "connection reset",
        "connection timed out",
        "i/o timeout",
        "network is unreachable",
        "tls handshake",
        "context deadline exceeded",
        "unexpected eof",
        "http 502",
        "http 503",
        "http 504",
    ]
    .iter()
    .any(|mark| lower.contains(mark))
}
