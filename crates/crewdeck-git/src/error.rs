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
    #[error(
        "fetching the files that this partial clone does not have yet took longer than {minutes} minutes, so crewdeck stopped it; no work was removed; check the network and the access to origin, and try again"
    )]
    MissingFilesTimeout { minutes: u64 },
    #[error(
        "crewdeck is closing, so it stopped fetching the files that this partial clone does not have yet; no work was removed; try again after the next start"
    )]
    MissingFilesStopped,
    #[error("{address} could not be cloned: {reason}")]
    NotCloned { address: String, reason: String },
    #[error("the folder {} is already used; write the path of a new folder", .0.display())]
    CloneFolderUsed(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error(
        "this folder does not have the commits that the work of this task starts from; get the newest commits there first, for example with `git fetch`, or choose the folder that has them"
    )]
    CopiedWorkDoesNotFit,
    #[error("the folder {} already exists and is not empty", .0.display())]
    CloneFolderInUse(PathBuf),
    #[error("base branch `{0}` was not found")]
    BaseNotFound(String),
    #[error("a worktree, branch, or marker for task {0} already exists")]
    AlreadyExists(TaskId),
    #[error("a check runs in this folder right now; try again when it has ended")]
    CheckFolderInUse,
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
        "the task folder {} no longer points to its own Git data, so crewdeck did not use Git there and left the folder as it is; if an earlier removal of the folder stopped partway, some files in it are already gone; move the `.git` in it somewhere else if there is one, run `git worktree repair` in the project folder, and try again",
        .path.display()
    )]
    GitLinkReplaced { path: PathBuf },
    #[error("could not remove the folder {} completely, so some files in it can already be gone: {source}", .path.display())]
    FolderNotRemoved {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "the folder {} is recorded as the place where the target branch is checked out, but that folder or the `.git` in it was replaced, or another branch is checked out there now, so crewdeck did not land; your branches were not changed; look at that folder: if a link stands in its place or in the place of its `.git`, move the link somewhere else and run `git worktree repair` in the project folder; if the folder is gone and you do not need it, run `git worktree prune` in the project folder instead; then try again",
        .path.display()
    )]
    CheckoutLinkReplaced { path: PathBuf },
    #[error(
        "the Git setting `{setting}` names something in {}, where the target branch is checked out, so crewdeck did not use Git there; nothing was changed; remove or correct that setting in the project folder and try again",
        .path.display()
    )]
    ProgramInCheckout { setting: String, path: PathBuf },
    #[error(
        "the folder {}, where the target branch is checked out, has its own Git setting `{setting}`, which crewdeck does not accept there; nothing was changed; if you do not need the setting, {remedy}, and try again",
        .path.display()
    )]
    CheckoutSettingRefused {
        setting: String,
        path: PathBuf,
        remedy: String,
    },
    #[error(
        "the Git setting `{setting}` names something in a task folder, so crewdeck did not use Git; nothing was changed; remove or correct that setting in the project folder and try again"
    )]
    ProgramInTaskFolder { setting: String },
    #[error(
        "the task folder {} has its own Git setting `{setting}`, which crewdeck does not accept there; nothing was changed and the work is still in that folder; if you do not need the setting, {remedy}, and try again",
        .path.display()
    )]
    TaskSettingRefused {
        setting: String,
        path: PathBuf,
        remedy: String,
    },
    #[error(
        "some Git data of this task is missing on this computer, and crewdeck does not fetch it from inside a task folder; no work was removed; follow \"If Git data is missing\" in the guide (Git says: {detail})"
    )]
    GitDataMissing { detail: String },
    #[error(
        "this project uses a Git filter crewdeck will not run; finish this task by hand (the filter is `{filter}`; {work})"
    )]
    FilterNotRun { filter: String, work: String },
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
    #[error(
        "joining finished tasks into one commit needs Git 2.41 or newer; update Git, or land the tasks one at a time"
    )]
    JoiningUnsupported,
    #[error(
        "a second target needs Git 2.41 or newer; update Git, or turn off the second target in Settings > Projects"
    )]
    SecondTargetUnsupported,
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
    #[error(
        "origin fetches from {repo} but also uses another address, for example a separate push URL, so a moved task could end up in another repository; make `git remote get-url origin` and `git remote get-url --push --all origin` name the same repository, then try again"
    )]
    OriginPushesElsewhere { repo: String },
    #[error("the target branch `{base}` is not on origin; push it first")]
    BaseNotOnOrigin { base: String },
    #[error(
        "the target branch `{base}` on this computer has commits that are not on origin, and the task branch is built on them; push `{base}` first"
    )]
    BaseAheadOfOrigin { base: String },
    #[error(
        "the task branch `{branch}` on origin has commits that this computer does not have; crewdeck never force pushes, so nothing was pushed"
    )]
    TaskBranchDiverged { branch: String },
    #[error(
        "the branch `{branch}` on origin has commits that crewdeck did not push, so nothing was pushed; crewdeck makes that branch itself for the second target, so move those commits somewhere else and delete the branch on origin, then try again"
    )]
    SecondBranchChanged { branch: String },
    #[error(
        "the work was built on newer commits of `{base}` than this computer has; pull `{base}` here first, then try again"
    )]
    BaseBehindMovedTask { base: String },
    #[error(
        "the work lands on `{base}`, which is not a local branch on this computer; create it first, for example with `git branch {base} origin/{base}`, then try again"
    )]
    MovedTaskBaseMissing { base: String },
    #[error("the moved task on origin cannot be read: {reason}")]
    MovedTaskUnreadable { reason: String },
    #[error("HEAD is detached")]
    DetachedHead,
}

impl Error {
    #[must_use]
    pub fn moved_head(&self) -> Option<&str> {
        match self {
            Self::HeadMoved { actual, .. } | Self::PartialCleanupHeadMoved { actual, .. } => {
                Some(actual)
            }
            _ => None,
        }
    }
}
