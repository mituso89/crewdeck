use crewdeck_git::DirtyFile;
use crewdeck_types::{CardId, TaskId};

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub const GH_SIGN_IN_COMMAND: &str = "gh auth login";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("gh was not found on PATH while running `{command}`: {source}")]
    GhMissing {
        command: String,
        #[source]
        source: std::io::Error,
    },
    #[error("gh is not signed in; run `{GH_SIGN_IN_COMMAND}`, then retry. gh said: {stderr}")]
    NotSignedIn { stderr: String },
    #[error("repository has no git remote `{remote}`: {stderr}")]
    NoRemote { remote: String, stderr: String },
    #[error("git push was rejected: {stderr}")]
    PushRejected { stderr: String },
    #[error("failed to run `{command}`: {source}")]
    Process {
        command: String,
        #[source]
        source: std::io::Error,
    },
    #[error("gh `{command}` failed with {status}: {stderr}")]
    Gh {
        command: String,
        status: String,
        stderr: String,
    },
    #[error("git `{command}` failed with {status}: {stderr}")]
    Git {
        command: String,
        status: String,
        stderr: String,
    },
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
