use crewdeck_git::DirtyFile;
use crewdeck_types::{CardId, KeyLink, KeyRefusal, TaskId};

use crate::host::HostWords;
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
        "the project's origin remote is not a repository on github.com or on a server in Settings > Code hosts, so crewdeck cannot open a pull request for it"
    )]
    NoGitHubOrigin {
        #[source]
        source: crewdeck_git::Error,
    },
    #[error(
        "crewdeck has no access token for {address}; add one in Settings > Code hosts or with crewdeck-cli code-host add"
    )]
    NotConnected { address: String },
    #[error(
        "the project's origin remote is on {address}, which crewdeck does not know; if it is a GitLab server, add it in Settings > Code hosts or with crewdeck-cli code-host add; the origin must use https or SSH, and an SSH origin must use the same host name as the server's web address; `git remote set-url origin` changes it"
    )]
    UnknownHost { address: String },
    #[error(
        "crewdeck cannot see which repository the project's origin remote names on {address}; use the address that Azure DevOps shows under Clone; `git remote set-url origin` changes it"
    )]
    UnreadableAzureOrigin { address: String },
    #[error("{0}")]
    BadAddress(String),
    #[error(transparent)]
    StaysHere(#[from] crewdeck_store::StaysHere),
    #[error("{}", token_refusal(.0))]
    Key(#[from] KeyRefusal),
    #[error(
        "{host} at {address} does not accept the saved access token, for example because it expired; replace it in Settings > Code hosts or with crewdeck-cli code-host add"
    )]
    TokenRefused { host: &'static str, address: String },
    #[error(
        "{host} at {address} did not find this, or the saved access token may not see it; check that the token can use the project"
    )]
    NotFoundOnHost { host: &'static str, address: String },
    #[error(
        "{host} at {address} says that this moved to {to}; change the project's origin remote, or the address in Settings > Code hosts"
    )]
    Redirected {
        host: &'static str,
        address: String,
        to: String,
    },
    #[error("{host} answered with HTTP {status}: {stderr}")]
    HostRefused {
        host: &'static str,
        status: u16,
        stderr: String,
    },
    #[error(
        "{host} took the push but does not show the new branch `{branch}` yet; wait a moment, then try again"
    )]
    BranchNotShown { host: &'static str, branch: String },
    #[error(
        "{}",
        match failure.as_deref() {
            None => format!("{host} did not start the merge; try again"),
            Some("conflicts") => {
                format!("{host} says that the pull request conflicts with its target branch")
            }
            Some(failure) => format!("{host} reports the merge state as {failure}"),
        }
    )]
    MergeNotStarted {
        host: &'static str,
        failure: Option<String>,
    },
    #[error(
        "{host} has no user `{assignee}`, who should be assigned to the first pull request; change the assignee in Settings > Projects > Second target"
    )]
    AssigneeUnknown {
        host: &'static str,
        assignee: String,
    },
    #[error(
        "the first {request} already goes into `{target}`, so there is no second one; choose another branch in Settings > Projects > Second target"
    )]
    SameTarget {
        request: &'static str,
        target: String,
    },
    #[error("the answer of {host} was malformed: {detail}")]
    MalformedAnswer { host: &'static str, detail: String },
    #[error("{host} could not be reached; check the network. The error was: {stderr}")]
    Offline { host: &'static str, stderr: String },
    #[error("{host} did not answer in time")]
    TimedOut { host: &'static str },
    #[error("{host}'s rate limit was reached; wait before trying again. {by} said: {stderr}")]
    RateLimited {
        host: &'static str,
        by: &'static str,
        stderr: String,
    },
    #[error("your {host} account is not allowed to do this. {by} said: {stderr}")]
    NotPermitted {
        host: &'static str,
        by: &'static str,
        stderr: String,
    },
    #[error("{host} refused the push: {stderr}")]
    PushRejected { host: &'static str, stderr: String },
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
    #[error("ticket {ticket} is not in the Azure DevOps project {project}")]
    TicketElsewhere { ticket: u64, project: String },
    #[error("{0}")]
    TicketRefused(String),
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

fn token_refusal(refusal: &KeyRefusal) -> String {
    let add_again =
        "add it again in Settings > Code hosts > Replace token or with crewdeck-cli code-host add";
    match refusal {
        KeyRefusal::Missing(KeyLink { service, name }) => {
            format!("the key {name} for {service} is missing; {add_again}")
        }
        KeyRefusal::ValueMissing(KeyLink { service, name }) => format!(
            "the key {name} for {service} is missing from this computer's key store; {add_again}"
        ),
        KeyRefusal::Unreadable { .. } => format!("{refusal}; if this does not pass, {add_again}"),
    }
}

const GITHUB: &str = HostWords::GITHUB.host;

impl Error {
    pub(crate) fn needs_the_user(&self) -> bool {
        matches!(
            self,
            Self::GhMissing { .. }
                | Self::NotSignedIn { .. }
                | Self::NotPermitted { .. }
                | Self::NoGitHubOrigin { .. }
                | Self::NotConnected { .. }
                | Self::UnknownHost { .. }
                | Self::UnreadableAzureOrigin { .. }
                | Self::Key(_)
                | Self::TokenRefused { .. }
                | Self::NotFoundOnHost { .. }
                | Self::Redirected { .. }
        )
    }

    pub(crate) fn from_gh(action: &str, stderr: &str) -> Self {
        let lower = stderr.to_ascii_lowercase();
        let has = |marks: &[&str]| marks.iter().any(|mark| lower.contains(mark));
        let stderr = command_message(stderr);
        if has(&["rate limit"]) {
            return Self::RateLimited {
                host: GITHUB,
                by: "gh",
                stderr,
            };
        }
        if is_offline(&lower) {
            return Self::Offline {
                host: GITHUB,
                stderr,
            };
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
            return Self::NotPermitted {
                host: GITHUB,
                by: "gh",
                stderr,
            };
        }
        Self::Gh {
            action: action.to_owned(),
            stderr,
        }
    }

    pub(crate) fn from_origin(error: crewdeck_git::Error) -> Self {
        Self::from_origin_on(error, HostWords::GITHUB)
    }

    pub(crate) fn from_origin_on(error: crewdeck_git::Error, words: HostWords) -> Self {
        let host = words.host;
        match &error {
            crewdeck_git::Error::NetworkTimeout { .. } => Self::TimedOut { host },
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
                    Self::Offline { host, stderr }
                } else if [
                    "403",
                    "permission to",
                    "permission denied",
                    "could not read username",
                ]
                .iter()
                .any(|mark| lower.contains(mark))
                {
                    Self::NotPermitted {
                        host,
                        by: if words == HostWords::GITHUB {
                            "gh"
                        } else {
                            "Git"
                        },
                        stderr,
                    }
                } else if reads_only {
                    Self::Worktree(error)
                } else {
                    Self::PushRejected { host, stderr }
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

    pub(crate) fn says_target_just_moved(&self) -> bool {
        matches!(self, Self::Gh { stderr, .. } if says_base_moved(&stderr.to_ascii_lowercase()))
    }

    pub(crate) fn proves_merge_was_not_applied(&self) -> bool {
        match self {
            Self::GhMissing { .. } | Self::GhNotStarted { .. } => true,
            Self::Gh { stderr, .. } | Self::NotPermitted { stderr, .. } => is_known_refusal(stderr),
            _ => false,
        }
    }
}

fn says_base_moved(lower: &str) -> bool {
    lower.contains("base branch was modified")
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
            || says_base_moved(&lower)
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
