use std::path::PathBuf;

use crewdeck_types::TaskId;

use crate::DirtyFile;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to run `{command}`: {source}")]
    Process {
        command: String,
        #[source]
        source: std::io::Error,
    },
    #[error("git `{command}` failed with {status}: {stderr}")]
    Git {
        command: String,
        status: String,
        stderr: String,
    },
    #[error(
        "`{command}` did not finish within {seconds} seconds; check the network and the access to origin"
    )]
    NetworkTimeout { command: String, seconds: u64 },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("base branch `{0}` was not found")]
    BaseNotFound(String),
    #[error("a worktree, branch, or marker for task {0} already exists")]
    AlreadyExists(TaskId),
    #[error("review checkout {} already exists", .0.display())]
    ReviewCheckoutExists(PathBuf),
    #[error("review checkout {} is not directly under the crewdeck reviews folder", .0.display())]
    ReviewCheckoutNotOwned(PathBuf),
    #[error("task {task_id} already has work kept at `{reference}`")]
    KeptWorkExists { task_id: TaskId, reference: String },
    #[error("the saved work at `{reference}` is missing; nothing was changed")]
    SavedWorkMissing { reference: String },
    #[error(
        "the saved work at `{reference}` is no longer what Discard kept there; nothing was changed, so inspect that ref with git"
    )]
    SavedWorkChanged { reference: String },
    #[error("worktree for task {0} was not found")]
    NotFound(TaskId),
    #[error(
        "an earlier worktree creation for task {task_id} stopped partway and cannot be cleaned up safely; everything was left untouched: {reason}"
    )]
    PartialCreateUnsafe { task_id: TaskId, reason: String },
    #[error("worktree for task {task_id} is not recognized as crewdeck-owned: {reason}")]
    NotOwned { task_id: TaskId, reason: String },
    #[error(
        "the task folder {} no longer points to its own Git data, so crewdeck did not use Git there; nothing was changed and the work is still in that folder; move the `.git` in it somewhere else, run `git worktree repair` with that folder's path in the project folder, and try again",
        .path.display()
    )]
    GitLinkReplaced { path: PathBuf },
    #[error(
        "the Git setting `{setting}` starts a program from a task folder, so crewdeck did not use Git; nothing was changed; remove or correct that setting in the project folder and try again"
    )]
    ProgramInTaskFolder { setting: String },
    #[error(
        "crewdeck cannot use the Git filter `{filter}` for this task folder: {reason}; so it cannot tell whether {} still has work that is not committed; nothing was changed; ask the crewmate to run `git status` in the task folder, to commit what it lists, and then try again",
        file_list(.files)
    )]
    FilterStopped {
        filter: String,
        reason: String,
        files: Vec<String>,
    },
    #[error(
        "crewdeck cannot use the Git filter `{filter}` for this task folder: {reason}; so it did not bring commit {commit} into the folder, because that writes {}; nothing was changed; bring that commit into the task folder with Git itself, or land the change of the filter first, and then try again",
        file_list(.files)
    )]
    FilterBlocksUpdate {
        filter: String,
        reason: String,
        files: Vec<String>,
        commit: String,
    },
    #[error("worktree for task {task_id} has uncommitted changes")]
    WorktreeDirty {
        task_id: TaskId,
        files: Vec<DirtyFile>,
    },
    #[error(
        "worktree for task {task_id} uses git submodules, which local land does not support yet; nothing was changed, so finish it with git by hand"
    )]
    SubmodulesUnsupported { task_id: TaskId },
    #[error(
        "worktree for task {task_id} contains an embedded git repository at `{path}`, which local land does not support yet; nothing was changed, so finish it with git by hand"
    )]
    EmbeddedRepositoryUnsupported { task_id: TaskId, path: String },
    #[error("cannot land `{branch}` into `{base}`: it is not a fast-forward")]
    NotFastForward { base: String, branch: String },
    #[error(
        "target branch `{base}` moved after it was reviewed: expected {expected}, found {actual}; review the new target before landing"
    )]
    BaseMoved {
        base: String,
        expected: String,
        actual: String,
    },
    #[error("cannot land into `{base}` because its checkout at {} has uncommitted changes", .path.display())]
    BaseCheckoutDirty {
        base: String,
        path: PathBuf,
        files: Vec<DirtyFile>,
    },
    #[error("cannot land into `{base}`: git refused to update its checkout at {}: {reason}", .path.display())]
    BaseCheckoutRefused {
        base: String,
        path: PathBuf,
        reason: String,
    },
    #[error(
        "the fast-forward of {head} into `{base}` completed, but {detail}; inspect `{base}` before retrying"
    )]
    LandVerificationFailed {
        base: String,
        head: String,
        detail: String,
    },
    #[error("task branch head moved after it was reviewed: expected {expected}, found {actual}")]
    HeadMoved { expected: String, actual: String },
    #[error(
        "the task worktree was already removed; the task branch now points at {actual} instead of the reviewed commit {expected} and was left untouched; the reviewed head is recoverable from `{kept}`"
    )]
    PartialCleanupHeadMoved {
        expected: String,
        actual: String,
        kept: String,
    },
    #[error(
        "the task worktree is gone but cleanup did not finish; the work is kept at `{kept}`: {source}"
    )]
    CleanupIncomplete {
        task_id: TaskId,
        kept: String,
        #[source]
        source: Box<Error>,
    },
    #[error("project folder {} does not exist", .0.display())]
    ProjectFolderMissing(PathBuf),
    #[error("project path {} is not a folder", .0.display())]
    ProjectPathNotFolder(PathBuf),
    #[error("folder {} is not inside a git repository", .0.display())]
    NotARepository(PathBuf),
    #[error("{} is a bare git repository; choose a working copy instead", .0.display())]
    BareRepository(PathBuf),
    #[error("git output was malformed: {0}")]
    MalformedOutput(String),
    #[error(
        "the repository has no origin remote; cloud workers need an origin whose repository is connected to your Devin organization"
    )]
    NoOriginRemote,
    #[error(
        "the origin remote `{url}` is not a GitHub repository; cloud workers need a GitHub repository connected to your Devin organization"
    )]
    UnsupportedOrigin { url: String },
    #[error("HEAD is detached")]
    DetachedHead,
}

const LISTED_FILES: usize = 10;

fn file_list(files: &[String]) -> String {
    let listed = files
        .iter()
        .take(LISTED_FILES)
        .map(|file| format!("`{file}`"))
        .collect::<Vec<_>>()
        .join(", ");
    match files.len().saturating_sub(LISTED_FILES) {
        0 => listed,
        more => format!("{listed} and {more} more"),
    }
}
