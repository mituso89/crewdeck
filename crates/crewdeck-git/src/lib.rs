mod batch;
mod carried;
mod change;
mod check_folder;
mod checked;
mod clone;
mod copied;
mod error;
mod fetches;
mod file_diff;
mod filters;
mod guard;
mod moved;
mod origin;
mod process;
mod repo_text;
mod second_renames;
mod second_target;
mod settings;
mod task_branch;

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, PoisonError};

use crewdeck_types::{CommitIntoTarget, ProjectId, SavedStart, TaskId};
use filters::{WorkIn, in_task_folder};
use process::{Place, argv};
pub use task_branch::{HELD_REF_FOLDER, shared_name};
use task_branch::{branch_ref, is_task_branch};
use tokio::sync::{Mutex, OwnedMutexGuard};

pub use batch::{Combined, Commit, JoinOutcome, Joining};
pub use change::{ChangedFile, FileVersion, LineCounts};
pub use check_folder::CheckFolder;
pub use checked::{end_checked_calls, remove_unused_settings};
pub use clone::CloneAddress;
pub use copied::{CopiedCommits, RestoredWork, WorkMark, clone_repository};
pub use crewdeck_types::{
    ENV_TEMPLATE_NAMES, is_env_file_name, is_package_credential_file_name, is_private_key_file_name,
};
pub use error::{Error, Result};
use fetches::RunningFetch;
pub use fetches::{
    allow_fetching_missing_files, end_fetching_missing_files, stop_fetching_missing_files,
};
pub use file_diff::DiffLimits;
pub use moved::{
    ArrivedTask, Claim, Delivery, MovedContent, MovingCommit, MovingWork, WrittenMove,
};
pub use origin::{OriginAddress, OriginScheme};
pub use second_target::{
    Delivered, SecondCommit, SecondCommitMade, SecondFix, SecondTarget, SecondWork,
};

const TASK_MARKER_PREFIX: &str = "refs/crewdeck/tasks/";
const KEPT_PREFIX: &str = "refs/crewdeck/kept/";
const REMOVING_PREFIX: &str = "refs/crewdeck/removing/";
const REMOTE_HEADS_PREFIX: &str = "refs/crewdeck/origin/";
const INCOMING_PREFIX: &str = "refs/crewdeck/incoming/";
const MAX_PATH_LENGTH: usize = 32 * 1024;
const KEPT_AUTHOR: &str = "crewdeck";
const KEPT_EMAIL: &str = "crewdeck@localhost";
const SNAPSHOT_MESSAGE: &str =
    "crewdeck: tracked changes and new non-ignored files kept at discard";
const JOIN_MESSAGE: &str = "crewdeck: earlier kept work joined with the new head";
pub const REVIEW_DIFF_INLINE_CAP: usize = 200 * 1024;
const REVIEW_LOG_CAPTURE_LIMIT: usize = 256 * 1024;
const REVIEW_NUMSTAT_CAPTURE_LIMIT: usize = 1024 * 1024;
const REVIEW_FILE_COUNT_LIMIT: usize = 10_000;

type RepoLocks = LazyLock<std::sync::Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>>;

static REPO_WRITES: RepoLocks = LazyLock::new(Default::default);
static REPO_FETCHES: RepoLocks = LazyLock::new(Default::default);
static NEXT_INCOMING: AtomicU64 = AtomicU64::new(0);

pub async fn repo_root(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        return Err(Error::ProjectFolderMissing(path.to_path_buf()));
    }
    if !path.is_dir() {
        return Err(Error::ProjectPathNotFolder(path.to_path_buf()));
    }
    let place = Place::trusted(path);
    let bare = match process::execute(&place, argv!["rev-parse", "--is-bare-repository"], &[]).await
    {
        Ok(output) => output,
        Err(error) => return Err(error),
    };
    if !bare.status.success() {
        return Err(Error::NotARepository(path.to_path_buf()));
    }
    if String::from_utf8_lossy(&bare.stdout).trim() == "true" {
        return Err(Error::BareRepository(path.to_path_buf()));
    }
    let output = match process::execute(&place, argv!["rev-parse", "--show-toplevel"], &[]).await {
        Ok(output) if output.status.success() => output,
        Ok(_) => return Err(Error::NotARepository(path.to_path_buf())),
        Err(error) => return Err(error),
    };
    let root = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if root.is_empty() {
        return Err(Error::MalformedOutput(
            "git rev-parse --show-toplevel returned an empty path".to_owned(),
        ));
    }
    Ok(PathBuf::from(root))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigSources {
    pub loaded: Vec<PathBuf>,
    pub named: Vec<PathBuf>,
}

pub async fn config_sources(dir: &Path, environment: &[(&str, &OsStr)]) -> Result<ConfigSources> {
    let place = Place::trusted(dir);
    let listed = process::execute(
        &place,
        argv!["config", "--list", "--show-origin", "--show-scope", "-z"],
        environment,
    )
    .await?
    .require_success()?;
    let fields = listed.stdout.split(|byte| *byte == 0).collect::<Vec<_>>();
    let mut loaded = fields
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(|[_, origin, _]| origin.strip_prefix(b"file:"))
        .map(|origin| dir.join(git_path(origin)))
        .collect::<Vec<_>>();
    loaded.sort_unstable();
    loaded.dedup();
    let mut named = Vec::new();
    for key in ["core.excludesFile", "core.attributesFile"] {
        let output = process::execute(
            &place,
            argv!["config", "-z", "--type=path", "--get", key],
            environment,
        )
        .await?;
        if output.status.code() == Some(1) {
            continue;
        }
        let output = output.require_success()?;
        let value = output.stdout.strip_suffix(b"\0").unwrap_or(&output.stdout);
        if !value.is_empty() {
            named.push(dir.join(git_path(value)));
        }
    }
    Ok(ConfigSources { loaded, named })
}

#[must_use]
pub fn is_secret_file_name(path: &Path) -> bool {
    is_guarded_file_name(path) || is_private_key_file_name(path)
}

fn is_guarded_file_name(path: &Path) -> bool {
    is_env_file_name(path) || is_package_credential_file_name(path)
}

pub fn has_stream_suffix(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().contains(':'))
}

const SENSITIVE_FILE_SCAN_ENTRY_BUDGET: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveFileScan {
    pub files: Vec<PathBuf>,
    pub truncated: bool,
}

pub async fn sensitive_files(dir: &Path) -> Result<SensitiveFileScan> {
    let mut pending = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    let mut entries_seen = 0usize;
    let mut truncated = false;
    'walk: while let Some(next) = pending.pop() {
        let mut entries = tokio::fs::read_dir(&next).await?;
        while let Some(entry) = entries.next_entry().await? {
            entries_seen += 1;
            let path = entry.path();
            if is_guarded_file_name(&path) {
                files.push(path.clone());
            }
            if entry.file_type().await?.is_dir() {
                pending.push(path);
            }
            if entries_seen >= SENSITIVE_FILE_SCAN_ENTRY_BUDGET {
                truncated = true;
                break 'walk;
            }
        }
    }
    files.sort();
    Ok(SensitiveFileScan { files, truncated })
}

#[derive(Debug, Clone)]
pub struct Git {
    repo: PathBuf,
    worktrees: PathBuf,
    checkout: Option<guard::Checkout>,
}

impl Git {
    #[must_use]
    pub fn new(repo: impl Into<PathBuf>, worktrees: impl Into<PathBuf>) -> Self {
        Self {
            repo: repo.into(),
            worktrees: worktrees.into(),
            checkout: None,
        }
    }

    #[must_use]
    pub fn repo(&self) -> &Path {
        &self.repo
    }

    #[must_use]
    pub fn worktrees(&self) -> &Path {
        &self.worktrees
    }

    pub async fn create_worktree(
        &self,
        task_id: TaskId,
        base: impl AsRef<str>,
    ) -> Result<TaskWorktree> {
        let _writing = self.lock_writes().await?;
        let base = shared_name(base.as_ref().to_owned());
        let base = base.as_str();
        self.validate_base(base).await?;
        let start = self
            .rev_parse(&self.repo, &self.base_ref(base).await?)
            .await?;
        if !is_task_branch(base) {
            return self.create_worktree_at(task_id, base, start, None).await;
        }
        let not_fetched = self.fetch_if_possible(&start).await?;
        self.refuse_filters_of(&[&start])
            .await
            .work_in(|| format!("the work is still in the branch {base}"))?;
        self.create_worktree_at(task_id, base, start, None)
            .await
            .map_err(|error| cause_of_missing_data(error, not_fetched))
    }

    pub async fn create_worktree_from_saved(
        &self,
        task_id: TaskId,
        saved: &SavedStart,
    ) -> Result<TaskWorktree> {
        let _writing = self.lock_writes().await?;
        self.validate_base(&saved.base).await?;
        let start = self
            .saved_work(saved.from_task_id, &saved.head, Some(&saved.start))
            .await?;
        let base_commit = self
            .rev_parse(&self.repo, &self.base_ref(&saved.base).await?)
            .await?;
        let not_fetched = self.fetch_if_possible(&start).await?;
        self.refuse_filters_of(&[&base_commit, &start])
            .await
            .work_in(|| {
                format!(
                    "the saved work of task {} is still at {}",
                    saved.from_task_id,
                    Self::kept_ref(saved.from_task_id)
                )
            })?;
        self.create_worktree_at(task_id, &saved.base, base_commit, Some(start))
            .await
            .map_err(|error| cause_of_missing_data(error, not_fetched))
    }

    pub async fn saved_work(
        &self,
        task_id: TaskId,
        head: &str,
        saved_head: Option<&str>,
    ) -> Result<String> {
        let reference = Self::kept_ref(task_id);
        let Some(kept) = self.commit_of(&reference).await? else {
            return Err(Error::SavedWorkMissing { reference });
        };
        let saved = match saved_head {
            Some(saved) => self
                .contains_commit(&kept, saved)
                .await?
                .then(|| saved.to_owned()),
            None => self.saved_on(&kept, head).await?,
        };
        saved.ok_or(Error::SavedWorkChanged { reference })
    }

    async fn contains_commit(&self, kept: &str, commit: &str) -> Result<bool> {
        let output = self
            .run(
                &self.repo,
                argv![
                    "rev-list",
                    "--no-walk",
                    "--ignore-missing",
                    commit.to_owned()
                ],
            )
            .await?;
        if output.stdout.is_empty() {
            return Ok(false);
        }
        self.is_ancestor(&self.repo, commit, kept).await
    }

    async fn saved_at(&self, reference: &str, head: &str) -> Result<Option<String>> {
        match self.commit_of(reference).await? {
            Some(commit) => self.saved_on(&commit, head).await,
            None => Ok(None),
        }
    }

    async fn saved_on(&self, kept: &str, head: &str) -> Result<Option<String>> {
        if kept == head {
            return Ok(Some(head.to_owned()));
        }
        let (parents, subject) = self.parents_and_subject(kept).await?;
        let (saved, parents, subject) = match parents.as_slice() {
            [_, joined] if subject == JOIN_MESSAGE => {
                if joined == head {
                    return Ok(Some(head.to_owned()));
                }
                let (parents, subject) = self.parents_and_subject(joined).await?;
                (joined.clone(), parents, subject)
            }
            _ => (kept.to_owned(), parents, subject),
        };
        Ok((parents == [head] && subject == SNAPSHOT_MESSAGE).then_some(saved))
    }

    async fn parents_and_subject(&self, commit: &str) -> Result<(Vec<String>, String)> {
        let output = self
            .run(
                &self.repo,
                argv!["show", "-s", "--format=%P%x00%s", commit.to_owned()],
            )
            .await?;
        let line = stdout_line(output)?;
        let (parents, subject) = line.split_once('\0').ok_or_else(|| {
            Error::MalformedOutput(format!("git show gave no parents for commit {commit}"))
        })?;
        Ok((
            parents.split_whitespace().map(str::to_owned).collect(),
            subject.to_owned(),
        ))
    }

    async fn create_worktree_at(
        &self,
        task_id: TaskId,
        base: &str,
        base_commit: String,
        saved_commit: Option<String>,
    ) -> Result<TaskWorktree> {
        let base = base.to_owned();
        let path = self.worktree_path(task_id);
        let branch = Self::local_branch_name(task_id);
        if self.open_locked(task_id).await.is_ok() {
            return Err(Error::AlreadyExists(task_id));
        }
        if let Some(record) = self.creation_record(task_id).await? {
            self.recover_partial_create(task_id, &record).await?;
        }
        if path.exists()
            || self.task_branch_exists(task_id).await?
            || self.marker_exists(task_id).await?
        {
            return Err(Error::AlreadyExists(task_id));
        }
        let kept = Self::kept_ref(task_id);
        if self.ref_exists(&kept).await? {
            return Err(Error::KeptWorkExists {
                task_id,
                reference: kept,
            });
        }
        std::fs::create_dir_all(&self.worktrees)?;
        let record = WorktreeCreationRecord {
            path: comparable_path(&path).to_string_lossy().into_owned(),
            branch: branch.clone(),
            base_commit,
            saved_commit,
        };
        let fetch = if is_task_branch(&base) {
            None
        } else {
            self.stoppable_fetch().await?
        };
        self.write_creation_record(task_id, &record).await?;
        let added = self
            .add_worktree(task_id, &path, &base, &record, fetch.as_ref())
            .await;
        if let Err(err) = added {
            let is_removed = matches!(err, Error::MissingFilesStopped)
                && self
                    .remove_stopped_create(task_id, &path, &branch)
                    .await
                    .is_ok();
            self.cleanup_failed_create(&path, &branch, task_id).await;
            if is_removed {
                self.clear_creation_record(task_id).await?;
            }
            return Err(err);
        }
        self.clear_creation_record(task_id).await?;
        Ok(TaskWorktree {
            task_id,
            path,
            branch: Self::branch_name(task_id),
            base,
        })
    }

    pub async fn create_review_checkout(&self, name: &str, head: &str) -> Result<PathBuf> {
        let _writing = self.lock_writes().await?;
        self.run(
            &self.repo,
            argv!["rev-parse", "--verify", format!("{head}^{{commit}}")],
        )
        .await?;
        if !valid_review_checkout_name(name) {
            return Err(Error::Invalid(
                "review checkout name must be one path component".to_owned(),
            ));
        }
        let path = self.reviews_dir().join(name);
        if path.exists() {
            return Err(Error::ReviewCheckoutExists(path));
        }
        self.fetch_missing_files_of(&[head]).await?;
        std::fs::create_dir_all(self.reviews_dir())?;
        self.run(
            &self.repo,
            argv![
                "worktree",
                "add",
                "--no-checkout",
                "--detach",
                path.clone(),
                head.to_owned(),
            ],
        )
        .await?;
        let checkout = argv!["checkout", "-f", "--detach", head.to_owned()];
        if let Err(error) = self.run_without_filters(&path, checkout).await {
            let _ = self
                .execute(
                    &self.repo,
                    argv!["worktree", "remove", "--force", path.clone()],
                )
                .await;
            return Err(error);
        }
        Ok(path)
    }

    pub fn review_diff_path(&self, name: &str) -> Result<PathBuf> {
        if !valid_review_checkout_name(name) {
            return Err(Error::Invalid(
                "review diff name must be one path component".to_owned(),
            ));
        }
        Ok(self.reviews_dir().join(format!("{name}.diff")))
    }

    pub fn review_diff_guard(&self, name: &str) -> Result<ReviewDiffGuard> {
        Ok(ReviewDiffGuard::new(self.review_diff_path(name)?))
    }

    pub async fn remove_review_checkout(&self, path: &Path) -> Result<()> {
        let reviews = self.reviews_dir();
        let Some(name) = path.file_name() else {
            return Err(Error::ReviewCheckoutNotOwned(path.to_path_buf()));
        };
        if path.parent() != Some(reviews.as_path()) {
            return Err(Error::ReviewCheckoutNotOwned(path.to_path_buf()));
        }
        let _writing = self.lock_writes().await?;
        if self.task_path(path) != Some(comparable_path(path)) {
            return Err(Error::ReviewCheckoutNotOwned(path.to_path_buf()));
        }
        if path.exists() {
            if path.join(".git").exists() {
                self.remove_task_folder(path).await?;
            } else {
                remove_folder(path).await?;
                self.run(
                    &self.repo,
                    argv!["worktree", "remove", "--force", path.to_path_buf()],
                )
                .await?;
            }
        }
        let diff = reviews.join(format!("{}.diff", name.to_string_lossy()));
        match std::fs::remove_file(&diff) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::Io(error)),
        }
    }

    pub async fn current_branch(&self) -> Result<String> {
        let output = self
            .execute(
                &self.repo,
                argv!["symbolic-ref", "--quiet", "--short", "HEAD"],
            )
            .await?;
        if output.status.success() {
            return stdout_line(output).map(shared_name);
        }
        if output.status.code() == Some(1) {
            return Err(Error::DetachedHead);
        }
        Err(output.failure())
    }

    pub async fn open_worktree(&self, task_id: TaskId) -> Result<TaskWorktree> {
        let path = self.worktree_path(task_id);
        ensure_worktree_path_is_not_symlink(task_id, &path)?;
        if !path.is_dir() {
            return Err(Error::NotFound(task_id));
        }
        self.carry_if_needed(task_id).await?;
        self.open_carried(task_id, path).await
    }

    async fn carry_if_needed(&self, task_id: TaskId) -> Result<()> {
        let local_branch = Self::local_branch_name(task_id);
        if self
            .configured_base_if_present(&local_branch)
            .await?
            .is_none()
        {
            let _writing = self.lock_writes().await?;
            Box::pin(self.carry_over(task_id)).await?;
        }
        Ok(())
    }

    async fn open_locked(&self, task_id: TaskId) -> Result<TaskWorktree> {
        let path = self.worktree_path(task_id);
        ensure_worktree_path_is_not_symlink(task_id, &path)?;
        if !path.is_dir() {
            return Err(Error::NotFound(task_id));
        }
        Box::pin(self.carry_over(task_id)).await?;
        self.open_carried(task_id, path).await
    }

    async fn open_carried(&self, task_id: TaskId, path: PathBuf) -> Result<TaskWorktree> {
        let base = self
            .configured_base(&Self::local_branch_name(task_id), task_id)
            .await?;
        let worktree = TaskWorktree {
            task_id,
            path,
            branch: Self::branch_name(task_id),
            base,
        };
        self.verify(&worktree).await?;
        self.clear_creation_record(task_id).await?;
        Ok(worktree)
    }

    pub async fn inspect(&self, worktree: &TaskWorktree) -> Result<Inspection> {
        self.verify(worktree).await?;
        self.validate_base(&worktree.base).await?;
        self.inspect_verified(worktree).await
    }

    pub async fn review_material(
        &self,
        dir: &Path,
        base: &str,
        head: &str,
        name: &str,
    ) -> Result<ReviewMaterial> {
        let diff_path = self.review_diff_path(name)?;
        if let Some(parent) = diff_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let result = self
            .review_material_inner(dir, base, head, diff_path.clone())
            .await;
        if result.is_err() {
            let _ = std::fs::remove_file(&diff_path);
        }
        result
    }

    async fn review_material_inner(
        &self,
        dir: &Path,
        base: &str,
        head: &str,
        diff_path: PathBuf,
    ) -> Result<ReviewMaterial> {
        let diff_range = format!("{base}...{head}");
        let log_range = format!("{base}..{head}");
        self.write_review_diff(
            dir,
            &[base, head],
            argv![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                diff_range.clone(),
            ],
            &diff_path,
        )
        .await?;
        let log_output = self
            .review_output_limited(
                dir,
                argv![
                    "log",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--format=medium",
                    log_range,
                ],
                REVIEW_LOG_CAPTURE_LIMIT,
            )
            .await?;
        let files_output = self
            .review_output_limited(
                dir,
                argv![
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--numstat",
                    "-z",
                    diff_range,
                ],
                REVIEW_NUMSTAT_CAPTURE_LIMIT,
            )
            .await?;
        let (files, files_count_truncated) =
            parse_review_numstat(&files_output.stdout, REVIEW_FILE_COUNT_LIMIT)?;
        let (diff, diff_truncated) = read_diff_prefix(&diff_path)?;
        Ok(ReviewMaterial {
            diff,
            diff_path,
            diff_truncated,
            log: String::from_utf8_lossy(&log_output.stdout).into_owned(),
            log_truncated: log_output.stdout_truncated,
            files,
            files_truncated: files_output.stdout_truncated || files_count_truncated,
        })
    }

    async fn write_review_diff(
        &self,
        dir: &Path,
        commits: &[&str],
        args: Vec<OsString>,
        path: &Path,
    ) -> Result<()> {
        let file = std::fs::File::create(path)?;
        self.fetch_missing_files_of(commits).await?;
        self.execute_to_file(dir, review_command(args), file)
            .await?
            .require_success()?;
        Ok(())
    }

    async fn review_output_limited(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        limit: usize,
    ) -> Result<process::Executed> {
        self.execute_limited(dir, review_command(args), limit)
            .await?
            .require_success()
    }

    pub async fn land(&self, worktree: &TaskWorktree) -> Result<LandReport> {
        let _writing = self.lock_writes().await?;
        self.verify(worktree).await?;
        self.validate_base(&worktree.base).await?;
        let head = self.rev_parse(&worktree.path, "HEAD").await?;
        let base_head = self
            .rev_parse(&self.repo, &self.base_ref(&worktree.base).await?)
            .await?;
        self.land_verified(worktree, &head, &base_head)
            .await
            .work_in(|| in_task_folder(worktree.task_id, &worktree.path))
    }

    pub async fn land_at(
        &self,
        worktree: &TaskWorktree,
        head: &str,
        base_head: &str,
    ) -> Result<LandReport> {
        let _writing = self.lock_writes().await?;
        self.verify(worktree).await?;
        self.validate_base(&worktree.base).await?;
        let actual = self.rev_parse(&worktree.path, "HEAD").await?;
        if actual != head {
            return Err(Error::HeadMoved {
                expected: head.to_owned(),
                actual,
            });
        }
        self.land_verified(worktree, head, base_head)
            .await
            .work_in(|| in_task_folder(worktree.task_id, &worktree.path))
    }

    async fn land_verified(
        &self,
        worktree: &TaskWorktree,
        head: &str,
        pinned_base_head: &str,
    ) -> Result<LandReport> {
        self.ensure_no_submodules(worktree).await?;
        self.refuse_filters_in(&worktree.path, &[head]).await?;
        let base_ref = self.base_ref(&worktree.base).await?;
        let base_before = self.rev_parse(&self.repo, &base_ref).await?;
        if self.is_ancestor(&worktree.path, head, &base_ref).await? {
            return Ok(LandReport {
                base: worktree.base.clone(),
                branch: worktree.branch.clone(),
                base_before: base_before.clone(),
                base_after: base_before,
                already_landed: true,
            });
        }
        if base_before != pinned_base_head {
            return Err(Error::BaseMoved {
                base: worktree.base.clone(),
                expected: pinned_base_head.to_owned(),
                actual: base_before,
            });
        }
        if !self.is_ancestor(&worktree.path, &base_ref, head).await? {
            return Err(Error::NotFastForward {
                base: worktree.base.clone(),
                branch: worktree.branch.clone(),
            });
        }
        if let Some(recorded) = self.base_checkout(&base_ref).await? {
            let (there, checkout) = self.checked_out_at(&recorded, &base_ref).await?;
            if checkout != self.repo {
                self.fetch_missing_files_between(&base_ref, &[head]).await?;
            }
            there.refuse_filters_updating(&checkout, head).await?;
            let changed_files = there.tracked_changes(&checkout).await?;
            if !changed_files.is_empty() {
                return Err(Error::BaseCheckoutDirty {
                    base: worktree.base.clone(),
                    path: checkout,
                    files: changed_files,
                });
            }
            self.ensure_base_at(&worktree.base, &base_ref, pinned_base_head)
                .await?;
            there.ensure_on_branch(&checkout, &base_ref).await?;
            let merged = there
                .execute(
                    &checkout,
                    argv![
                        "merge",
                        "--no-overwrite-ignore",
                        "--ff-only",
                        head.to_owned()
                    ],
                )
                .await?;
            if !merged.status.success() {
                if let Some(moved) = self
                    .base_move_since(&worktree.base, &base_ref, pinned_base_head)
                    .await
                {
                    return Err(moved);
                }
                let reason = merged.stderr.trim().to_owned();
                if is_base_checkout_refusal(&reason) {
                    return Err(Error::BaseCheckoutRefused {
                        base: worktree.base.clone(),
                        path: checkout,
                        reason,
                    });
                }
                return Err(merged.failure());
            }
        } else {
            let updated = self
                .execute(
                    &self.repo,
                    argv![
                        "update-ref",
                        base_ref.clone(),
                        head.to_owned(),
                        pinned_base_head.to_owned(),
                    ],
                )
                .await?;
            if !updated.status.success() {
                if let Some(moved) = self
                    .base_move_since(&worktree.base, &base_ref, pinned_base_head)
                    .await
                {
                    return Err(moved);
                }
                return Err(updated.failure());
            }
        }
        let verification = async {
            let base_after = self.commit_of(&base_ref).await?;
            let contained = match base_after.as_deref() {
                Some(base_after) => self.is_ancestor(&self.repo, head, base_after).await?,
                None => false,
            };
            Ok::<(Option<String>, bool), Error>((base_after, contained))
        }
        .await;
        let base_after = match verification {
            Ok((Some(base_after), true)) => base_after,
            Ok((Some(actual), false)) => {
                return Err(Error::LandVerificationFailed {
                    base: worktree.base.clone(),
                    head: head.to_owned(),
                    detail: format!(
                        "the target branch now points at {actual}, which does not contain the reviewed commit"
                    ),
                });
            }
            Ok((None, _)) => {
                return Err(Error::LandVerificationFailed {
                    base: worktree.base.clone(),
                    head: head.to_owned(),
                    detail: "the target branch is missing now".to_owned(),
                });
            }
            Err(error) => {
                return Err(Error::LandVerificationFailed {
                    base: worktree.base.clone(),
                    head: head.to_owned(),
                    detail: format!("checking the target branch failed: {error}"),
                });
            }
        };
        Ok(LandReport {
            base: worktree.base.clone(),
            branch: worktree.branch.clone(),
            base_before,
            base_after,
            already_landed: false,
        })
    }

    pub async fn change_summary(
        &self,
        worktree: &TaskWorktree,
        base_head: &str,
        head: &str,
    ) -> Result<ChangeSummary> {
        self.verify(worktree).await?;
        let changed = self.changed_files(base_head, head).await?;
        let sum = |of: fn(&LineCounts) -> u64| {
            changed
                .iter()
                .filter_map(|file| file.counts.as_ref().map(of))
                .fold(0, u64::saturating_add)
        };
        let (insertions, deletions) = (sum(|counts| counts.added), sum(|counts| counts.removed));
        let files = changed.into_iter().map(|file| file.path).collect();
        let log = self
            .guarded([base_head, head])
            .await?
            .run(argv![
                "log",
                "--format=%s",
                "-z",
                format!("{base_head}..{head}")
            ])
            .await?;
        let mut subjects = log
            .stdout
            .split(|byte| *byte == 0)
            .map(|field| String::from_utf8_lossy(field).into_owned())
            .collect::<Vec<_>>();
        if subjects.last().is_some_and(String::is_empty) {
            subjects.pop();
        }
        Ok(ChangeSummary {
            files,
            insertions,
            deletions,
            subjects,
        })
    }

    pub async fn discard(
        &self,
        worktree: &TaskWorktree,
        uncommitted: DiscardUncommitted,
    ) -> Result<DiscardReport> {
        let _writing = self.lock_writes().await?;
        let artifacts = self
            .verify_cleanup_ownership(worktree, Some(&worktree.base))
            .await?;
        let Some(head) = self.cleanup_head(worktree, artifacts).await? else {
            return Err(Error::NotFound(worktree.task_id));
        };
        self.discard_verified(worktree, &head, uncommitted, artifacts)
            .await
    }

    pub async fn validate_discard(&self, task_id: TaskId, head: &str) -> Result<()> {
        let _writing = self.lock_writes().await?;
        self.verify_discard_task(task_id, head).await?;
        Ok(())
    }

    pub async fn discard_task(
        &self,
        task_id: TaskId,
        head: &str,
        uncommitted: DiscardUncommitted,
    ) -> Result<DiscardReport> {
        let _writing = self.lock_writes().await?;
        let (worktree, artifacts) = self.verify_discard_task(task_id, head).await?;
        self.discard_verified(&worktree, head, uncommitted, artifacts)
            .await
    }

    async fn verify_discard_task(
        &self,
        task_id: TaskId,
        head: &str,
    ) -> Result<(TaskWorktree, TaskArtifacts)> {
        Box::pin(self.carry_over(task_id)).await?;
        let base = self
            .configured_base_if_present(&Self::local_branch_name(task_id))
            .await?
            .unwrap_or_default();
        let worktree = TaskWorktree {
            task_id,
            path: self.worktree_path(task_id),
            branch: Self::branch_name(task_id),
            base,
        };
        let artifacts = self.verify_cleanup_ownership(&worktree, None).await?;
        self.verify_pinned_cleanup_head(&worktree, artifacts, head)
            .await?;
        if artifacts.worktree_exists {
            self.refuse_filters_in(&worktree.path, &[head]).await?;
        }
        Ok((worktree, artifacts))
    }

    async fn cleanup_head(
        &self,
        worktree: &TaskWorktree,
        artifacts: TaskArtifacts,
    ) -> Result<Option<String>> {
        if artifacts.worktree_exists {
            return Ok(Some(self.rev_parse(&worktree.path, "HEAD").await?));
        }
        if artifacts.branch_exists {
            return Ok(Some(
                self.rev_parse(&self.repo, &worktree.local_ref()).await?,
            ));
        }
        Ok(None)
    }

    async fn verify_pinned_cleanup_head(
        &self,
        worktree: &TaskWorktree,
        artifacts: TaskArtifacts,
        head: &str,
    ) -> Result<()> {
        let actual = self
            .cleanup_head(worktree, artifacts)
            .await?
            .unwrap_or_else(|| head.to_owned());
        if actual == head {
            return Ok(());
        }
        if !artifacts.worktree_exists {
            let kept = Self::kept_ref(worktree.task_id);
            if let Some(kept_head) = self.commit_of(&kept).await?
                && self.is_ancestor(&self.repo, head, &kept_head).await?
            {
                return Err(Error::PartialCleanupHeadMoved {
                    expected: head.to_owned(),
                    actual,
                    kept,
                });
            }
        }
        Err(Error::HeadMoved {
            expected: head.to_owned(),
            actual,
        })
    }

    async fn discard_verified(
        &self,
        worktree: &TaskWorktree,
        head: &str,
        uncommitted: DiscardUncommitted,
        artifacts: TaskArtifacts,
    ) -> Result<DiscardReport> {
        let dirty_files = if artifacts.worktree_exists {
            self.refuse_filters_in(&worktree.path, &[head]).await?;
            self.dirty_files(&worktree.path).await?
        } else {
            Vec::new()
        };
        if !dirty_files.is_empty() && uncommitted == DiscardUncommitted::No {
            return Err(Error::WorktreeDirty {
                task_id: worktree.task_id,
                files: dirty_files,
            });
        }
        let removing = Self::removing_ref(worktree.task_id);
        let mut earlier = self.saved_at(&removing, head).await?;
        if earlier.is_none() && !artifacts.worktree_exists {
            earlier = self
                .saved_at(&Self::kept_ref(worktree.task_id), head)
                .await?;
        }
        let saved_head = match earlier {
            Some(saved)
                if !artifacts.worktree_exists
                    || (uncommitted == DiscardUncommitted::Yes
                        && self.saved_difference(&worktree.path, &saved).await?
                            != SavedDifference::Content) =>
            {
                saved
            }
            _ if dirty_files.is_empty() => head.to_owned(),
            _ => self.snapshot(worktree, head).await?,
        };
        let kept = self.keep_head(worktree.task_id, &saved_head).await?;
        if artifacts.worktree_exists {
            if uncommitted == DiscardUncommitted::Yes {
                self.run(
                    &self.repo,
                    argv!["update-ref", removing.clone(), saved_head.clone()],
                )
                .await?;
                crewdeck_types::crash_point("git.discard.before-remove");
            }
            let is_saved = uncommitted == DiscardUncommitted::Yes
                && self.saved_difference(&worktree.path, &saved_head).await?
                    != SavedDifference::Content;
            if !is_saved {
                let files = self.dirty_files(&worktree.path).await?;
                if uncommitted == DiscardUncommitted::Yes || !files.is_empty() {
                    return Err(Error::WorktreeDirty {
                        task_id: worktree.task_id,
                        files,
                    });
                }
            }
            if let Err(error) = self.remove_task_folder(&worktree.path).await {
                if uncommitted == DiscardUncommitted::Yes
                    && let Ok(SavedDifference::Nothing) =
                        self.saved_difference(&worktree.path, &saved_head).await
                {
                    self.run(&self.repo, argv!["update-ref", "-d", removing])
                        .await?;
                }
                return Err(error);
            }
        }
        if let Err(source) = self.remove_task_artifacts(worktree, head, artifacts).await {
            return Err(Error::CleanupIncomplete {
                task_id: worktree.task_id,
                kept: kept.reference.clone(),
                source: Box::new(source),
            });
        }
        Ok(DiscardReport {
            task_id: worktree.task_id,
            removed_path: worktree.path.clone(),
            kept,
            saved_head,
            base: (!worktree.base.is_empty()).then(|| worktree.base.clone()),
        })
    }

    async fn remove_task_artifacts(
        &self,
        worktree: &TaskWorktree,
        head: &str,
        artifacts: TaskArtifacts,
    ) -> Result<()> {
        if artifacts.branch_exists {
            self.run(
                &self.repo,
                argv!["update-ref", "-d", worktree.local_ref(), head.to_owned(),],
            )
            .await?;
        }
        if artifacts.marker_exists {
            self.run(
                &self.repo,
                argv!["symbolic-ref", "-d", Self::marker_ref(worktree.task_id)],
            )
            .await?;
        }
        if artifacts.base_recorded {
            self.remove_base_record(&worktree.local_branch()).await?;
        }
        self.remove_ref_folders(worktree.task_id).await?;
        self.run(
            &self.repo,
            argv!["update-ref", "-d", Self::removing_ref(worktree.task_id)],
        )
        .await?;
        self.clear_creation_record(worktree.task_id).await?;
        Ok(())
    }

    pub async fn keep(&self, task_id: TaskId, head: &str) -> Result<KeptRef> {
        let _writing = self.lock_writes().await?;
        self.keep_head(task_id, head).await
    }

    async fn lock_writes(&self) -> Result<OwnedMutexGuard<()>> {
        self.lock_repo(&REPO_WRITES).await
    }

    async fn lock_repo(&self, locks: &RepoLocks) -> Result<OwnedMutexGuard<()>> {
        let common = self
            .run(&self.repo, argv!["rev-parse", "--git-common-dir"])
            .await?;
        let key = std::fs::canonicalize(self.repo.join(stdout_line(common)?))?;
        let lock = Arc::clone(
            locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(key)
                .or_default(),
        );
        Ok(lock.lock_owned().await)
    }

    async fn creation_record(&self, task_id: TaskId) -> Result<Option<WorktreeCreationRecord>> {
        let output = self
            .execute(
                &self.repo,
                argv!["config", "--get", Self::creation_key(task_id)],
            )
            .await?;
        if output.status.success() {
            let text = stdout_line(output)?;
            let record = serde_json::from_str(&text).map_err(|error| {
                Error::MalformedOutput(format!(
                    "the worktree creation record for task {task_id} is invalid: {error}"
                ))
            })?;
            return Ok(Some(record));
        }
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        Err(output.failure())
    }

    async fn write_creation_record(
        &self,
        task_id: TaskId,
        record: &WorktreeCreationRecord,
    ) -> Result<()> {
        let encoded = serde_json::to_string(record).map_err(|error| {
            Error::MalformedOutput(format!(
                "the worktree creation record for task {task_id} could not be encoded: {error}"
            ))
        })?;
        self.run(
            &self.repo,
            argv!["config", Self::creation_key(task_id), encoded],
        )
        .await?;
        Ok(())
    }

    async fn clear_creation_record(&self, task_id: TaskId) -> Result<()> {
        let recorded = self
            .execute(
                &self.repo,
                argv!["config", "--get", Self::creation_key(task_id)],
            )
            .await?;
        if recorded.status.code() == Some(1) {
            return Ok(());
        }
        if !recorded.status.success() {
            return Err(recorded.failure());
        }
        let output = self
            .execute(
                &self.repo,
                argv!["config", "--unset", Self::creation_key(task_id)],
            )
            .await?;
        if output.status.success() || output.status.code() == Some(5) {
            return Ok(());
        }
        Err(output.failure())
    }

    async fn recover_partial_create(
        &self,
        task_id: TaskId,
        record: &WorktreeCreationRecord,
    ) -> Result<()> {
        let path = self.worktree_path(task_id);
        let branch = record.branch.clone();
        if comparable_path(Path::new(&record.path)) != comparable_path(&path)
            || ![Self::local_branch_name(task_id), Self::branch_name(task_id)].contains(&branch)
        {
            return Err(Error::PartialCreateUnsafe {
                task_id,
                reason: "the recorded path or branch does not match this task".to_owned(),
            });
        }
        ensure_worktree_path_is_not_symlink(task_id, &path)?;
        let mut started_at = None;
        if self.branch_exists(&branch).await? {
            let head = self.rev_parse(&self.repo, &branch_ref(&branch)).await?;
            if !record.started_at(&head) {
                return Err(Error::PartialCreateUnsafe {
                    task_id,
                    reason: "the task branch has commits beyond the recorded base".to_owned(),
                });
            }
            started_at = Some(head);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                let empty = std::fs::read_dir(&path)?.next().is_none();
                if empty {
                    std::fs::remove_dir(&path)?;
                } else {
                    if let Err(
                        error @ (Error::FilterNotRun { .. } | Error::TaskSettingRefused { .. }),
                    ) = self.refuse_filters_in(&path, &[]).await
                    {
                        return Err(error);
                    }
                    if !holds_only_its_git_link(&path)?
                        && !self.untouched_checkout(&path, &branch, record).await
                    {
                        return Err(Error::PartialCreateUnsafe {
                            task_id,
                            reason: "the worktree has changes beyond the recorded checkout"
                                .to_owned(),
                        });
                    }
                    if let Err(error) = self.remove_task_folder(&path).await {
                        return Err(Error::PartialCreateUnsafe {
                            task_id,
                            reason: format!("git could not remove the partial worktree: {error}"),
                        });
                    }
                }
            }
            Ok(_) => {
                return Err(Error::PartialCreateUnsafe {
                    task_id,
                    reason: "the worktree path is not a directory".to_owned(),
                });
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(head) = started_at {
            self.run(
                &self.repo,
                argv!["update-ref", "-d", branch_ref(&branch), head,],
            )
            .await?;
        }
        if self.marker_exists(task_id).await? {
            self.run(
                &self.repo,
                argv!["symbolic-ref", "-d", Self::marker_ref(task_id)],
            )
            .await?;
        }
        if self.configured_base_if_present(&branch).await?.is_some() {
            self.remove_base_record(&branch).await?;
        }
        self.clear_creation_record(task_id).await?;
        Ok(())
    }

    async fn untouched_checkout(
        &self,
        path: &Path,
        branch: &str,
        record: &WorktreeCreationRecord,
    ) -> bool {
        let Ok(checked_out) = self
            .execute(path, argv!["symbolic-ref", "-q", "--short", "HEAD"])
            .await
        else {
            return false;
        };
        if !checked_out.status.success() {
            return false;
        }
        match stdout_line(checked_out) {
            Ok(checked_out) if checked_out == branch => {}
            _ => return false,
        }
        let Ok(head) = self.execute(path, argv!["rev-parse", "HEAD"]).await else {
            return false;
        };
        if !head.status.success() {
            return false;
        }
        match stdout_line(head) {
            Ok(head) if record.started_at(&head) => {}
            _ => return false,
        }
        let Ok(dirty_files) = self.dirty_files(path).await else {
            return false;
        };
        if !dirty_files.is_empty() {
            return false;
        }
        match self.has_ignored_files(path).await {
            Ok(ignored) => !ignored,
            Err(_) => false,
        }
    }

    async fn add_worktree(
        &self,
        task_id: TaskId,
        path: &Path,
        base: &str,
        record: &WorktreeCreationRecord,
        fetch: Option<&RunningFetch>,
    ) -> Result<()> {
        let branch = record.branch.as_str();
        let mut add = argv![
            "worktree",
            "add",
            "-b",
            branch.to_owned(),
            path.to_path_buf(),
            record.base_commit.clone(),
        ];
        if is_task_branch(base) {
            add.insert(2, "--no-checkout".into());
            self.run(&self.repo, add).await?;
            self.run(path, argv!["reset", "--quiet", "--hard"]).await?;
        } else {
            self.add_with_project_hooks(add, fetch).await?;
        }
        if let Some(saved) = &record.saved_commit {
            self.run(path, argv!["reset", "--quiet", "--hard", saved.clone()])
                .await?;
        }
        crewdeck_types::crash_point("git.worktree.before-marker");
        self.run(
            &self.repo,
            argv![
                "symbolic-ref",
                Self::marker_ref(task_id),
                branch_ref(branch),
            ],
        )
        .await?;
        self.run(
            &self.repo,
            argv!["config", Self::base_key(branch), base.to_owned()],
        )
        .await?;
        Ok(())
    }

    async fn cleanup_failed_create(&self, path: &Path, branch: &str, task_id: TaskId) {
        if ensure_worktree_path_is_not_symlink(task_id, path).is_ok() {
            let _ = self
                .execute(
                    &self.repo,
                    argv!["worktree", "remove", "--force", path.to_path_buf()],
                )
                .await;
        }
        let _ = self
            .execute(&self.repo, argv!["update-ref", "-d", branch_ref(branch)])
            .await;
        let _ = self
            .execute(
                &self.repo,
                argv!["symbolic-ref", "-d", Self::marker_ref(task_id)],
            )
            .await;
        let _ = self.remove_base_record(branch).await;
    }

    async fn remove_base_record(&self, branch: &str) -> Result<()> {
        self.run(
            &self.repo,
            argv!["config", "--remove-section", format!("branch.{branch}")],
        )
        .await?;
        Ok(())
    }

    async fn verify(&self, worktree: &TaskWorktree) -> Result<()> {
        let expected_path = self.worktree_path(worktree.task_id);
        let expected_branch = Self::branch_name(worktree.task_id);
        if worktree.path != expected_path || worktree.branch != expected_branch {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the path or branch does not match the task id".to_owned(),
            });
        }
        ensure_worktree_path_is_not_symlink(worktree.task_id, &worktree.path)?;
        if !worktree.path.is_dir() {
            return Err(Error::NotFound(worktree.task_id));
        }
        let marker = self
            .execute(
                &self.repo,
                argv!["symbolic-ref", "-q", Self::marker_ref(worktree.task_id)],
            )
            .await?;
        if !marker.status.success() {
            if marker.status.code() != Some(1) {
                return Err(marker.failure());
            }
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the branch marker is missing".to_owned(),
            });
        }
        if stdout_line(marker)? != worktree.local_ref() {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the branch marker points elsewhere".to_owned(),
            });
        }
        let local_branch = worktree.local_branch();
        if !self.branch_exists(&local_branch).await? {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the task branch is missing".to_owned(),
            });
        }
        self.verify_checked_out(worktree).await?;
        let configured = self
            .configured_base(&local_branch, worktree.task_id)
            .await?;
        if configured != worktree.base {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the recorded base does not match the caller".to_owned(),
            });
        }
        Ok(())
    }

    async fn verify_checked_out(&self, worktree: &TaskWorktree) -> Result<()> {
        let checked_out = self
            .execute(
                &worktree.path,
                argv!["symbolic-ref", "-q", "--short", "HEAD"],
            )
            .await?;
        if !checked_out.status.success() {
            if checked_out.status.code() != Some(1) {
                return Err(checked_out.failure());
            }
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the worktree is detached".to_owned(),
            });
        }
        if stdout_line(checked_out)? != worktree.local_branch() {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the worktree is on another branch".to_owned(),
            });
        }
        Ok(())
    }

    async fn verify_cleanup_ownership(
        &self,
        worktree: &TaskWorktree,
        expected_base: Option<&str>,
    ) -> Result<TaskArtifacts> {
        let expected_path = self.worktree_path(worktree.task_id);
        let expected_branch = Self::branch_name(worktree.task_id);
        if worktree.path != expected_path || worktree.branch != expected_branch {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the path or branch does not match the task id".to_owned(),
            });
        }
        ensure_worktree_path_is_not_symlink(worktree.task_id, &worktree.path)?;
        if std::fs::symlink_metadata(&worktree.path).is_ok() && !worktree.path.is_dir() {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the worktree path is not a directory".to_owned(),
            });
        }
        let worktree_exists = worktree.path.is_dir();
        let local_branch = worktree.local_branch();
        let branch_exists = self.branch_exists(&local_branch).await?;
        let marker_ref = Self::marker_ref(worktree.task_id);
        let marker = self
            .execute(&self.repo, argv!["symbolic-ref", "-q", marker_ref.clone()])
            .await?;
        let marker_exists = if marker.status.success() {
            if stdout_line(marker)? != worktree.local_ref() {
                return Err(Error::NotOwned {
                    task_id: worktree.task_id,
                    reason: "the branch marker points elsewhere".to_owned(),
                });
            }
            true
        } else if marker.status.code() == Some(1) {
            if self.ref_exists(&marker_ref).await? {
                return Err(Error::NotOwned {
                    task_id: worktree.task_id,
                    reason: "the branch marker is not symbolic".to_owned(),
                });
            }
            false
        } else {
            return Err(marker.failure());
        };
        let configured = self.configured_base_if_present(&local_branch).await?;
        if let (Some(expected), Some(configured)) = (expected_base, configured.as_deref())
            && configured != expected
        {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the recorded base does not match the caller".to_owned(),
            });
        }
        let base_recorded = configured.is_some();
        if !marker_exists && !base_recorded && (worktree_exists || branch_exists) {
            return Err(Error::NotOwned {
                task_id: worktree.task_id,
                reason: "the branch marker and recorded base are missing".to_owned(),
            });
        }
        if worktree_exists {
            self.verify_checked_out(worktree).await?;
            self.ensure_no_submodules(worktree).await?;
        }
        Ok(TaskArtifacts {
            worktree_exists,
            branch_exists,
            marker_exists,
            base_recorded,
        })
    }

    async fn inspect_verified(&self, worktree: &TaskWorktree) -> Result<Inspection> {
        self.ensure_no_submodules(worktree).await?;
        let head = self.rev_parse(&worktree.path, "HEAD").await?;
        self.refuse_filters_in(&worktree.path, &[&head]).await?;
        let dirty_files = self.dirty_files(&worktree.path).await?;
        let base_ref = self.base_ref(&worktree.base).await?;
        let base_head = self.rev_parse(&self.repo, &base_ref).await?;
        let ahead_output = self
            .run(
                &worktree.path,
                argv!["rev-list", "--count", format!("{base_head}..{head}")],
            )
            .await?;
        let ahead_text = stdout_line(ahead_output)?;
        let ahead_of_base = ahead_text.parse::<usize>().map_err(|e| {
            Error::MalformedOutput(format!("invalid ahead count `{ahead_text}`: {e}"))
        })?;
        let landed = self.is_ancestor(&worktree.path, &head, &base_head).await?;
        let can_fast_forward = self.is_ancestor(&worktree.path, &base_head, &head).await?;
        Ok(Inspection {
            task_id: worktree.task_id,
            path: worktree.path.clone(),
            branch: worktree.branch.clone(),
            base: worktree.base.clone(),
            head,
            base_head,
            dirty_files,
            ahead_of_base,
            landed,
            can_fast_forward,
        })
    }

    async fn ensure_no_submodules(&self, worktree: &TaskWorktree) -> Result<()> {
        let has_submodules = self.index_has_submodules(&worktree.path, &[]).await?;
        let modules = self.submodule_modules(&worktree.path).await?;
        if has_submodules
            || self.gitmodules_declares_submodule(&worktree.path).await?
            || self
                .referenced_submodule_cache(&worktree.path, &modules)
                .await?
        {
            return Err(Error::SubmodulesUnsupported {
                task_id: worktree.task_id,
            });
        }
        if let Some(path) = self.embedded_repository(&worktree.path).await? {
            return Err(Error::EmbeddedRepositoryUnsupported {
                task_id: worktree.task_id,
                path,
            });
        }
        Ok(())
    }

    async fn index_has_submodules(
        &self,
        dir: &Path,
        environment: &[(&str, &OsStr)],
    ) -> Result<bool> {
        let entries = self
            .run_with_env(dir, argv!["ls-files", "--stage", "-z"], environment)
            .await?;
        Ok(entries
            .stdout
            .split(|byte| *byte == 0)
            .any(|entry| entry.starts_with(b"160000 ")))
    }

    async fn submodule_modules(&self, root: &Path) -> Result<PathBuf> {
        let root = std::fs::canonicalize(root)?;
        let modules = stdout_line(
            self.run(&root, argv!["rev-parse", "--git-path", "modules"])
                .await?,
        )?;
        Ok(resolve_git_path(&root, &modules))
    }

    async fn gitmodules_declares_submodule(&self, root: &Path) -> Result<bool> {
        let output = self
            .execute(
                root,
                argv![
                    "config",
                    "--file",
                    ".gitmodules",
                    "--get-regexp",
                    "^submodule[.]"
                ],
            )
            .await?;
        if output.status.success() {
            Ok(true)
        } else if output.status.code() == Some(1) {
            Ok(false)
        } else {
            Err(output.failure())
        }
    }

    async fn referenced_submodule_cache(&self, root: &Path, modules: &Path) -> Result<bool> {
        let root = std::fs::canonicalize(root)?;
        let mut module_repositories = Vec::new();
        collect_module_repositories(modules, &mut module_repositories)?;
        for module in module_repositories {
            if self.module_referenced_by(&root, &module).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn module_referenced_by(&self, root: &Path, module: &Path) -> Result<bool> {
        let output = self
            .execute(
                root,
                argv![
                    "config",
                    "--file",
                    module.join("config"),
                    "--get",
                    "core.worktree"
                ],
            )
            .await?;
        let configured = if output.status.success() {
            stdout_line(output)?
        } else if output.status.code() == Some(1) {
            return Ok(false);
        } else {
            return Err(output.failure());
        };
        let worktree = resolve_git_path(module, &configured);
        let worktree = match std::fs::canonicalize(&worktree) {
            Ok(worktree) => worktree,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        };
        if !worktree.starts_with(root) {
            return Ok(false);
        }
        match std::fs::symlink_metadata(worktree.join(".git")) {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        }
        let Some(gitdir) = guard::linked_git_dir(&worktree)? else {
            return Ok(false);
        };
        let gitdir = std::fs::canonicalize(gitdir)?;
        Ok(gitdir == std::fs::canonicalize(module)?)
    }

    async fn embedded_repository(&self, root: &Path) -> Result<Option<String>> {
        let entries = self
            .run(
                root,
                argv![
                    "ls-files",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "-z"
                ],
            )
            .await?;
        for candidate in repository_candidates(&entries.stdout) {
            match std::fs::symlink_metadata(root.join(&candidate).join(".git")) {
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            }
            return Ok(Some(candidate.to_string_lossy().into_owned()));
        }
        Ok(None)
    }

    async fn remove_task_folder(&self, path: &Path) -> Result<()> {
        self.remove_verified_folder(path, false).await
    }

    async fn remove_verified_folder(&self, path: &Path, also_locked: bool) -> Result<()> {
        let git_dir = self.verified_place(path)?.git_dir();
        if cfg!(unix) && (also_locked || !git_dir.join("locked").exists()) {
            remove_folder(path).await?;
            return remove_folder(&git_dir).await;
        }
        let mut remove = argv!["worktree", "remove", "--force"];
        if also_locked {
            remove.push("--force".into());
        }
        remove.push(path.into());
        self.run(&self.repo, remove).await?;
        Ok(())
    }

    async fn remove_stopped_create(
        &self,
        task_id: TaskId,
        path: &Path,
        branch: &str,
    ) -> Result<()> {
        ensure_worktree_path_is_not_symlink(task_id, path)?;
        if !path.exists() {
            return Ok(());
        }
        let checked_out = self
            .run(path, argv!["symbolic-ref", "-q", "--short", "HEAD"])
            .await?;
        if stdout_line(checked_out)? != branch {
            return Err(Error::NotOwned {
                task_id,
                reason: "another branch is checked out in the worktree".to_owned(),
            });
        }
        self.remove_verified_folder(path, true).await
    }

    async fn dirty_files(&self, path: &Path) -> Result<Vec<DirtyFile>> {
        self.status(path, "--untracked-files=all").await
    }

    pub async fn has_ignored_files(&self, path: &Path) -> Result<bool> {
        let output = self
            .run(
                path,
                argv![
                    "status",
                    "--ignored",
                    "--porcelain=v1",
                    "--untracked-files=all",
                    "-z"
                ],
            )
            .await?;
        Ok(parse_dirty_files(&output.stdout)?
            .into_iter()
            .any(|file| file.index_status == '!' && file.worktree_status == '!'))
    }

    async fn tracked_changes(&self, path: &Path) -> Result<Vec<DirtyFile>> {
        self.status(path, "--untracked-files=no").await
    }

    async fn status(&self, path: &Path, untracked: &str) -> Result<Vec<DirtyFile>> {
        let output = self
            .run(
                path,
                argv!["status", "--porcelain=v1", untracked.to_owned(), "-z"],
            )
            .await?;
        parse_dirty_files(&output.stdout)
    }

    async fn copied_index(&self, path: &Path, copy: &Path) -> Result<()> {
        let index = stdout_line(
            self.run(path, argv!["rev-parse", "--git-path", "index"])
                .await?,
        )?;
        let index = resolve_git_path(path, &index);
        if index.exists() {
            let written = std::fs::metadata(&index)?.modified()?;
            std::fs::copy(&index, copy)?;
            std::fs::File::options()
                .write(true)
                .open(copy)?
                .set_modified(written)?;
        }
        Ok(())
    }

    async fn snapshot(&self, worktree: &TaskWorktree, head: &str) -> Result<String> {
        let path = &worktree.path;
        let temporary = tempfile::Builder::new()
            .prefix("crewdeck-index-")
            .tempdir()?;
        let temporary_index = temporary.path().join("index");
        self.copied_index(path, &temporary_index).await?;
        let environment = [("GIT_INDEX_FILE", temporary_index.as_os_str())];
        if self.index_has_submodules(path, &environment).await? {
            return Err(Error::SubmodulesUnsupported {
                task_id: worktree.task_id,
            });
        }
        self.run_with_env(path, argv!["add", "--all"], &environment)
            .await?;
        let tree = stdout_line(
            self.run_with_env(path, argv!["write-tree"], &environment)
                .await?,
        )?;
        self.commit_tree(path, tree, &[head], SNAPSHOT_MESSAGE)
            .await
    }

    async fn saved_difference(&self, path: &Path, saved: &str) -> Result<SavedDifference> {
        let temporary = tempfile::Builder::new()
            .prefix("crewdeck-index-")
            .tempdir()?;
        let index = temporary.path().join("index");
        let Some(misses_ignore_files) = self.read_saved(path, saved, &index).await? else {
            return Ok(SavedDifference::Content);
        };
        let status = self
            .run_with_env(
                path,
                argv![
                    "status",
                    "--porcelain=v1",
                    "--untracked-files=all",
                    "--no-renames",
                    "-z"
                ],
                &[("GIT_INDEX_FILE", index.as_os_str())],
            )
            .await?;
        let mut states: Vec<char> = parse_dirty_files(&status.stdout)?
            .iter()
            .map(|file| file.worktree_status)
            .collect();
        states.retain(|state| *state != ' ');
        if states.iter().any(|state| !matches!(state, 'D' | 'M')) {
            return Ok(SavedDifference::Content);
        }
        if states.contains(&'M') {
            return self.saved_difference_as_in_task(path, saved).await;
        }
        if misses_ignore_files || !states.is_empty() {
            return Ok(SavedDifference::MissingFiles);
        }
        Ok(SavedDifference::Nothing)
    }

    async fn saved_difference_as_in_task(
        &self,
        path: &Path,
        saved: &str,
    ) -> Result<SavedDifference> {
        let temporary = tempfile::Builder::new()
            .prefix("crewdeck-index-")
            .tempdir()?;
        let index = temporary.path().join("index");
        self.copied_index(path, &index).await?;
        let Some(misses_ignore_files) = self.read_saved(path, saved, &index).await? else {
            return Ok(SavedDifference::Content);
        };
        let environment = [("GIT_INDEX_FILE", index.as_os_str())];
        self.run_with_env(path, argv!["add", "--all"], &environment)
            .await?;
        let changes = self
            .run_with_env(
                path,
                argv![
                    "diff-index",
                    "--cached",
                    "--name-status",
                    "--no-renames",
                    "-z",
                    saved.to_owned(),
                    "--",
                ],
                &environment,
            )
            .await?;
        let mut states = changes.stdout.split(|byte| *byte == 0).step_by(2);
        if states.any(|state| !matches!(state, b"" | b"D")) {
            return Ok(SavedDifference::Content);
        }
        if misses_ignore_files || !changes.stdout.is_empty() {
            return Ok(SavedDifference::MissingFiles);
        }
        Ok(SavedDifference::Nothing)
    }

    async fn read_saved(&self, path: &Path, saved: &str, index: &Path) -> Result<Option<bool>> {
        let environment = [("GIT_INDEX_FILE", index.as_os_str())];
        self.run_with_env(
            path,
            argv!["read-tree", "--reset", saved.to_owned()],
            &environment,
        )
        .await?;
        if self.index_has_submodules(path, &environment).await? {
            return Ok(None);
        }
        let missing_ignore_files = self
            .run_with_env(
                path,
                argv!["ls-files", "--deleted", "-z", "--", ":(glob)**/.gitignore"],
                &environment,
            )
            .await?;
        let mut use_saved_ignore_files = argv!["update-index", "--skip-worktree", "--"];
        use_saved_ignore_files.extend(
            missing_ignore_files
                .stdout
                .split(|byte| *byte == 0)
                .filter(|field| !field.is_empty())
                .map(|field| git_path(field).into_os_string()),
        );
        self.run_with_env(path, use_saved_ignore_files, &environment)
            .await?;
        Ok(Some(!missing_ignore_files.stdout.is_empty()))
    }

    async fn commit_tree(
        &self,
        dir: &Path,
        tree: String,
        parents: &[&str],
        message: &str,
    ) -> Result<String> {
        let mut args = argv![
            "-c",
            format!("user.name={KEPT_AUTHOR}"),
            "-c",
            format!("user.email={KEPT_EMAIL}"),
            "commit-tree",
            "--no-gpg-sign",
        ];
        for parent in parents {
            args.push("-p".into());
            args.push((*parent).into());
        }
        args.push("-m".into());
        args.push(message.into());
        args.push(tree.into());
        stdout_line(self.run(dir, args).await?)
    }

    async fn keep_head(&self, task_id: TaskId, head: &str) -> Result<KeptRef> {
        let reference = Self::kept_ref(task_id);
        let Some(old) = self.commit_of(&reference).await? else {
            self.run(
                &self.repo,
                argv!["update-ref", reference.clone(), head.to_owned()],
            )
            .await?;
            return Ok(KeptRef {
                reference,
                head: head.to_owned(),
            });
        };
        if self.is_ancestor(&self.repo, head, &old).await? {
            return Ok(KeptRef {
                reference,
                head: old,
            });
        }
        let kept = if self.is_ancestor(&self.repo, &old, head).await? {
            head.to_owned()
        } else {
            self.commit_tree(
                &self.repo,
                format!("{head}^{{tree}}"),
                &[&old, head],
                JOIN_MESSAGE,
            )
            .await?
        };
        self.run(
            &self.repo,
            argv!["update-ref", reference.clone(), kept.clone(), old],
        )
        .await?;
        Ok(KeptRef {
            reference,
            head: kept,
        })
    }

    pub async fn base_head(&self, base: &str) -> Result<Option<String>> {
        self.validate_base_name(base).await?;
        self.commit_of(&self.base_ref(base).await?).await
    }

    pub async fn remote_repo_id(&self) -> Result<String> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", "remote.origin.url"])
            .await?;
        if !output.status.success() {
            return Err(Error::NoOriginRemote);
        }
        let url = stdout_line(output)?;
        parse_devin_repo_id(&url).ok_or_else(|| Error::UnsupportedOrigin {
            url: without_credentials(&url),
        })
    }

    pub async fn require_base_head(&self, base: &str) -> Result<String> {
        self.validate_base(base).await?;
        self.rev_parse(&self.repo, &self.base_ref(base).await?)
            .await
    }

    pub async fn commit_on_remote(&self, commit: &str) -> Result<bool> {
        let _fetching = self.fetch_remote_heads().await?;
        self.on_fetched_heads(commit).await
    }

    pub async fn remote_start(&self, worktree: &TaskWorktree) -> Result<RemoteStart> {
        let _fetching = self.fetch_remote_heads().await?;
        let commit = self.rev_parse(&worktree.path, "HEAD").await?;
        let commit_on_remote = self.on_fetched_heads(&commit).await?;
        let remote_branch = format!("{REMOTE_HEADS_PREFIX}{}", worktree.branch);
        let branch = match self.commit_of(&remote_branch).await? {
            None => RemoteBranch::Missing,
            Some(remote)
                if self.is_ancestor(&self.repo, &commit, &remote).await?
                    || self.is_ancestor(&self.repo, &remote, &commit).await? =>
            {
                RemoteBranch::Continues
            }
            Some(_) => RemoteBranch::Diverged,
        };
        Ok(RemoteStart {
            commit,
            commit_on_remote,
            branch,
        })
    }

    pub async fn push_task_branch(&self, worktree: &TaskWorktree, head: &str) -> Result<()> {
        self.verify(worktree).await?;
        if worktree.base == worktree.branch {
            return Err(Error::Invalid(format!(
                "task branch `{}` is also its target branch",
                worktree.branch
            )));
        }
        let actual = self.rev_parse(&worktree.path, "HEAD").await?;
        if actual != head {
            return Err(Error::HeadMoved {
                expected: head.to_owned(),
                actual,
            });
        }
        let _fetching = self.fetch_remote_heads().await?;
        let remote_base = self
            .commit_of(&format!("{REMOTE_HEADS_PREFIX}{}", worktree.base))
            .await?
            .ok_or_else(|| Error::BaseNotOnOrigin {
                base: worktree.base.clone(),
            })?;
        if !self.starts_on(&worktree.base, head, &remote_base).await? {
            return Err(Error::BaseAheadOfOrigin {
                base: worktree.base.clone(),
            });
        }
        let remote_branch = format!("{REMOTE_HEADS_PREFIX}{}", worktree.branch);
        if let Some(remote) = self.commit_of(&remote_branch).await? {
            if remote == head {
                return Ok(());
            }
            if !self.is_ancestor(&self.repo, &remote, head).await? {
                return Err(Error::TaskBranchDiverged {
                    branch: worktree.branch.clone(),
                });
            }
        }
        self.run_transfer(argv![
            "push",
            "--quiet",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "origin",
            format!("{head}:{}", branch_ref(&worktree.branch)),
        ])
        .await?;
        Ok(())
    }

    pub async fn change_start_on_origin(
        &self,
        base: &str,
        head: &str,
        refresh: bool,
    ) -> Result<Option<String>> {
        if self.commit_of(head).await?.is_none() {
            return Ok(None);
        }
        let reference = format!("{REMOTE_HEADS_PREFIX}{base}");
        let mut target = self.commit_of(&reference).await?;
        if target.is_none() && refresh {
            let _fetching = self.fetch_remote_heads().await?;
            target = self.commit_of(&reference).await?;
        }
        let Some(target) = target else {
            return Ok(None);
        };
        let output = self
            .execute(&self.repo, argv!["merge-base", target, head.to_owned()])
            .await?;
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        Ok(Some(stdout_line(output.require_success()?)?))
    }

    pub async fn target_on_origin(&self, base: &str) -> Result<String> {
        let reference = branch_ref(base);
        let output = self
            .run_network(argv!["ls-remote", "--quiet", "origin", reference.clone()])
            .await?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, name)| *name == reference)
            .map(|(commit, _)| commit.to_owned())
            .ok_or_else(|| Error::BaseNotOnOrigin {
                base: base.to_owned(),
            })
    }

    pub async fn target_from_origin(&self, base: &str) -> Result<String> {
        let target = self.target_on_origin(base).await?;
        if self.commit_of(&target).await?.is_none() {
            let _fetching = self.fetch_remote_heads().await?;
            if self.commit_of(&target).await?.is_none() {
                return Err(Error::Invalid(format!(
                    "`{base}` moved on origin while crewdeck read it"
                )));
            }
        }
        Ok(target)
    }

    async fn starts_on(&self, base: &str, head: &str, remote_base: &str) -> Result<bool> {
        let base_ref = self.base_ref(base).await?;
        let output = self
            .run(
                &self.repo,
                argv![
                    "rev-list",
                    "--max-count=1",
                    base_ref.clone(),
                    format!("^{remote_base}"),
                    "--",
                ],
            )
            .await?;
        if output.stdout.is_empty() {
            return Ok(true);
        }
        let fork = stdout_line(
            self.run(&self.repo, argv!["merge-base", base_ref, head.to_owned()])
                .await?,
        )?;
        self.is_ancestor(&self.repo, &fork, remote_base).await
    }

    async fn fetch_remote_heads(&self) -> Result<OwnedMutexGuard<()>> {
        let fetching = self.lock_repo(&REPO_FETCHES).await?;
        self.run_network(argv![
            "fetch",
            "--quiet",
            "--prune",
            "--no-tags",
            "--no-write-fetch-head",
            "--refmap=",
            "origin",
            format!("+refs/heads/*:{REMOTE_HEADS_PREFIX}*"),
        ])
        .await?;
        Ok(fetching)
    }

    async fn on_fetched_heads(&self, commit: &str) -> Result<bool> {
        let output = self
            .run(
                &self.repo,
                argv![
                    "for-each-ref",
                    "--count=1",
                    format!("--contains={commit}"),
                    "--format=%(refname)",
                    REMOTE_HEADS_PREFIX,
                ],
            )
            .await?;
        Ok(!output.stdout.is_empty())
    }

    pub async fn move_unstarted_worktree(
        &self,
        worktree: &TaskWorktree,
        base: &str,
    ) -> Result<TaskWorktree> {
        let _writing = self.lock_writes().await?;
        let base = shared_name(base.to_owned());
        let base = base.as_str();
        self.verify(worktree).await?;
        let base_head = self.require_base_head(base).await?;
        let head = self.rev_parse(&worktree.path, "HEAD").await?;
        if head != base_head {
            self.fetch_missing_files_of(&[&base_head]).await?;
            self.refuse_filters_in(&worktree.path, &[&head, &base_head])
                .await?;
            let files = self.dirty_files(&worktree.path).await?;
            if !files.is_empty() {
                if worktree.base == base {
                    return Ok(worktree.clone());
                }
                return Err(Error::WorktreeDirty {
                    task_id: worktree.task_id,
                    files,
                });
            }
            if !self.base_contains(&worktree.base, &head).await? {
                self.keep_head(worktree.task_id, &head).await?;
            }
            self.run(
                &worktree.path,
                argv!["reset", "--quiet", "--keep", base_head],
            )
            .await?;
        }
        if worktree.base != base {
            self.run(
                &self.repo,
                argv![
                    "config",
                    Self::base_key(&worktree.local_branch()),
                    base.to_owned()
                ],
            )
            .await?;
        }
        Ok(TaskWorktree {
            base: base.to_owned(),
            ..worktree.clone()
        })
    }

    pub async fn fetch_task_branch(&self, worktree: &TaskWorktree) -> Result<Option<String>> {
        let branch = branch_ref(&worktree.branch);
        let remote = self
            .run_network(argv!["ls-remote", "origin", branch.clone()])
            .await?;
        if remote.stdout.is_empty() {
            return Ok(None);
        }
        let incoming = format!(
            "{INCOMING_PREFIX}{}-{}",
            worktree.task_id,
            NEXT_INCOMING.fetch_add(1, Ordering::Relaxed)
        );
        self.run_network(argv![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--refmap=",
            "origin",
            format!("+{branch}:{incoming}"),
        ])
        .await?;
        let fetched = self.rev_parse(&self.repo, &incoming).await?;
        self.run(&self.repo, argv!["update-ref", "-d", incoming])
            .await?;
        Ok(Some(fetched))
    }

    pub async fn apply_task_branch(
        &self,
        worktree: &TaskWorktree,
        fetched: &str,
        requested_bases: &[String],
    ) -> Result<SyncOutcome> {
        let _writing = self.lock_writes().await?;
        self.apply_verified(worktree, fetched, requested_bases)
            .await
            .work_in(|| {
                format!(
                    "the new cloud work of task {} is only on origin, in the branch {}; its earlier work is still in its task folder {}",
                    worktree.task_id,
                    worktree.branch,
                    worktree.path.display()
                )
            })
    }

    async fn apply_verified(
        &self,
        worktree: &TaskWorktree,
        fetched: &str,
        requested_bases: &[String],
    ) -> Result<SyncOutcome> {
        self.verify(worktree).await?;
        let head = self.rev_parse(&worktree.path, "HEAD").await?;
        if fetched == head {
            return Ok(SyncOutcome::Unchanged);
        }
        if self.is_ancestor(&worktree.path, &head, fetched).await? {
            self.fetch_missing_files_of(&[fetched]).await?;
            self.refuse_filters_in(&worktree.path, &[&head, fetched])
                .await?;
            self.run(
                &worktree.path,
                argv!["merge", "--ff-only", fetched.to_owned()],
            )
            .await?;
            return Ok(SyncOutcome::Updated {
                head: fetched.to_owned(),
            });
        }
        if self.is_ancestor(&worktree.path, fetched, &head).await? {
            return Ok(SyncOutcome::Unchanged);
        }
        let mut rebased = false;
        for base in requested_bases {
            if !self.is_ancestor(&self.repo, base, &head).await?
                && self.is_ancestor(&self.repo, base, fetched).await?
            {
                rebased = true;
                break;
            }
        }
        if !rebased {
            return Ok(SyncOutcome::Diverged { local: head });
        }
        self.fetch_missing_files_of(&[fetched]).await?;
        self.refuse_filters_in(&worktree.path, &[&head, fetched])
            .await?;
        let files = self.dirty_files(&worktree.path).await?;
        if !files.is_empty() {
            return Err(Error::WorktreeDirty {
                task_id: worktree.task_id,
                files,
            });
        }
        let kept = self.keep_head(worktree.task_id, &head).await?;
        self.run(
            &worktree.path,
            argv!["reset", "--quiet", "--keep", fetched.to_owned()],
        )
        .await?;
        Ok(SyncOutcome::Rebased {
            head: fetched.to_owned(),
            kept_ref: kept.reference,
        })
    }

    pub async fn base_contains(&self, base: &str, head: &str) -> Result<bool> {
        self.validate_base_name(base).await?;
        if !(4..=64).contains(&head.len()) || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::Invalid(
                "head must be a hexadecimal commit id".to_owned(),
            ));
        }
        match self.commit_of(&self.base_ref(base).await?).await? {
            Some(base_head) => self.is_ancestor(&self.repo, head, &base_head).await,
            None => Ok(false),
        }
    }

    async fn validate_base(&self, base: &str) -> Result<()> {
        self.validate_base_name(base).await?;
        if self.commit_of(&self.base_ref(base).await?).await?.is_none() {
            return Err(Error::BaseNotFound(base.to_owned()));
        }
        Ok(())
    }

    async fn validate_base_name(&self, base: &str) -> Result<()> {
        if base.is_empty() || base.starts_with('-') || base.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "base must be a local branch name without control characters".to_owned(),
            ));
        }
        if base.starts_with("refs/") {
            return Err(Error::Invalid(
                "base must be a short local branch name, not a full ref".to_owned(),
            ));
        }
        let reference = branch_ref(base);
        let format = self
            .execute(&self.repo, argv!["check-ref-format", reference.clone()])
            .await?;
        if !format.status.success() {
            return Err(Error::Invalid(format!(
                "base `{base}` is not a valid git branch name"
            )));
        }
        Ok(())
    }

    async fn commit_of(&self, reference: &str) -> Result<Option<String>> {
        let output = self
            .execute(
                &self.repo,
                argv![
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    format!("{reference}^{{commit}}"),
                ],
            )
            .await?;
        if output.status.success() {
            Ok(Some(stdout_line(output)?))
        } else if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err(output.failure())
        }
    }

    async fn configured_base(&self, branch: &str, task_id: TaskId) -> Result<String> {
        self.configured_base_if_present(branch)
            .await?
            .ok_or_else(|| Error::NotOwned {
                task_id,
                reason: "the recorded base is missing".to_owned(),
            })
    }

    async fn configured_base_if_present(&self, branch: &str) -> Result<Option<String>> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", Self::base_key(branch)])
            .await?;
        if output.status.success() {
            return Ok(Some(stdout_line(output)?));
        }
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        Err(output.failure())
    }

    async fn base_move_since(&self, base: &str, base_ref: &str, expected: &str) -> Option<Error> {
        match self.commit_of(base_ref).await {
            Ok(Some(actual)) if actual == expected => None,
            Ok(Some(actual)) => Some(Error::BaseMoved {
                base: base.to_owned(),
                expected: expected.to_owned(),
                actual,
            }),
            Ok(None) => Some(Error::BaseMoved {
                base: base.to_owned(),
                expected: expected.to_owned(),
                actual: "<missing>".to_owned(),
            }),
            Err(_) => None,
        }
    }

    async fn ensure_base_at(&self, base: &str, base_ref: &str, expected: &str) -> Result<()> {
        let actual = self.rev_parse(&self.repo, base_ref).await?;
        if actual == expected {
            return Ok(());
        }
        Err(Error::BaseMoved {
            base: base.to_owned(),
            expected: expected.to_owned(),
            actual,
        })
    }

    async fn base_checkout(&self, base_ref: &str) -> Result<Option<PathBuf>> {
        let output = self
            .run(&self.repo, argv!["worktree", "list", "--porcelain", "-z"])
            .await?;
        Ok(parse_worktrees(&output.stdout)?
            .into_iter()
            .find_map(|(path, branch)| (branch.as_deref() == Some(base_ref)).then_some(path)))
    }

    async fn is_ancestor(&self, dir: &Path, older: &str, newer: &str) -> Result<bool> {
        let output = self
            .execute(
                dir,
                argv![
                    "merge-base",
                    "--is-ancestor",
                    older.to_owned(),
                    newer.to_owned(),
                ],
            )
            .await?;
        if output.status.success() {
            Ok(true)
        } else if output.status.code() == Some(1) {
            Ok(false)
        } else {
            Err(output.failure())
        }
    }

    async fn rev_parse(&self, dir: &Path, revision: &str) -> Result<String> {
        stdout_line(
            self.run(dir, argv!["rev-parse", revision.to_owned()])
                .await?,
        )
    }

    async fn branch_exists(&self, branch: &str) -> Result<bool> {
        self.ref_exists(&branch_ref(branch)).await
    }

    async fn ref_exists(&self, reference: &str) -> Result<bool> {
        let output = self
            .execute(
                &self.repo,
                argv!["show-ref", "--verify", "--quiet", reference.to_owned()],
            )
            .await?;
        if output.status.success() {
            Ok(true)
        } else if output.status.code() == Some(1) {
            Ok(false)
        } else {
            Err(output.failure())
        }
    }

    async fn marker_exists(&self, task_id: TaskId) -> Result<bool> {
        let marker = Self::marker_ref(task_id);
        let symbolic = self
            .execute(&self.repo, argv!["symbolic-ref", "-q", marker.clone()])
            .await?;
        if symbolic.status.success() {
            return Ok(true);
        }
        if symbolic.status.code() != Some(1) {
            return Err(symbolic.failure());
        }
        self.ref_exists(&marker).await
    }

    fn worktree_path(&self, task_id: TaskId) -> PathBuf {
        self.worktrees.join(task_id.to_string())
    }

    fn reviews_dir(&self) -> PathBuf {
        self.worktrees.join("reviews")
    }

    fn marker_ref(task_id: TaskId) -> String {
        format!("{TASK_MARKER_PREFIX}{task_id}")
    }

    #[must_use]
    pub fn kept_ref(task_id: TaskId) -> String {
        format!("{KEPT_PREFIX}{task_id}")
    }

    fn removing_ref(task_id: TaskId) -> String {
        format!("{REMOVING_PREFIX}{task_id}")
    }

    fn base_key(branch: &str) -> String {
        format!("branch.{branch}.crewdeck-base")
    }

    fn creation_key(task_id: TaskId) -> String {
        format!("crewdeck.task-{task_id}.creating")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct WorktreeCreationRecord {
    path: String,
    branch: String,
    base_commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_commit: Option<String>,
}

impl WorktreeCreationRecord {
    fn started_at(&self, commit: &str) -> bool {
        self.base_commit == commit || self.saved_commit.as_deref() == Some(commit)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SavedDifference {
    Nothing,
    MissingFiles,
    Content,
}

#[derive(Debug, Clone, Copy)]
struct TaskArtifacts {
    worktree_exists: bool,
    branch_exists: bool,
    marker_exists: bool,
    base_recorded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWorktree {
    pub task_id: TaskId,
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

impl TaskWorktree {
    #[must_use]
    pub fn local_branch(&self) -> String {
        Git::local_branch_name(self.task_id)
    }

    fn local_ref(&self) -> String {
        branch_ref(&self.local_branch())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub task_id: TaskId,
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
    pub head: String,
    pub base_head: String,
    pub dirty_files: Vec<DirtyFile>,
    pub ahead_of_base: usize,
    pub landed: bool,
    pub can_fast_forward: bool,
}

impl Inspection {
    #[must_use]
    pub fn change(&self, project_id: ProjectId) -> CommitIntoTarget {
        CommitIntoTarget {
            project_id,
            base: self.base.clone(),
            base_head: self.base_head.clone(),
            head: self.head.clone(),
        }
    }
}

#[derive(Debug)]
pub struct ReviewDiffGuard {
    path: PathBuf,
    armed: bool,
}

impl ReviewDiffGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for ReviewDiffGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewMaterial {
    pub diff: String,
    pub diff_path: PathBuf,
    pub diff_truncated: bool,
    pub log: String,
    pub log_truncated: bool,
    pub files: Vec<ReviewFileStat>,
    pub files_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFileStat {
    pub path: String,
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyFile {
    pub path: String,
    pub original_path: Option<String>,
    pub index_status: char,
    pub worktree_status: char,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSummary {
    pub files: Vec<String>,
    pub insertions: u64,
    pub deletions: u64,
    pub subjects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandReport {
    pub base: String,
    pub branch: String,
    pub base_before: String,
    pub base_after: String,
    pub already_landed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Updated { head: String },
    Rebased { head: String, kept_ref: String },
    Unchanged,
    Diverged { local: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStart {
    pub commit: String,
    pub commit_on_remote: bool,
    pub branch: RemoteBranch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteBranch {
    Missing,
    Continues,
    Diverged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardUncommitted {
    No,
    Yes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardReport {
    pub task_id: TaskId,
    pub removed_path: PathBuf,
    pub kept: KeptRef,
    pub saved_head: String,
    pub base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptRef {
    pub reference: String,
    pub head: String,
}

fn resolve_git_path(root: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn collect_module_repositories(path: &Path, repositories: &mut Vec<PathBuf>) -> Result<()> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if path.join("HEAD").is_file() && path.join("config").is_file() {
            repositories.push(path);
        } else {
            collect_module_repositories(&path, repositories)?;
        }
    }
    Ok(())
}

fn comparable_path(path: &Path) -> PathBuf {
    if path.as_os_str().len() > MAX_PATH_LENGTH {
        return path.to_path_buf();
    }
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(current) {
            let mut comparable = canonical;
            for component in missing.iter().rev() {
                comparable.push(component);
            }
            return comparable;
        }
        let Some(parent) = current.parent() else {
            return path.to_path_buf();
        };
        let Some(name) = current.file_name() else {
            return path.to_path_buf();
        };
        missing.push(name.to_os_string());
        current = parent;
    }
}

fn cause_of_missing_data(error: Error, not_fetched: Option<Error>) -> Error {
    match error {
        Error::GitDataMissing { .. } => not_fetched.unwrap_or(error),
        error => error,
    }
}

async fn remove_folder(path: &Path) -> Result<()> {
    tokio::fs::remove_dir_all(path)
        .await
        .map_err(|source| Error::FolderNotRemoved {
            path: path.to_path_buf(),
            source,
        })
}

fn holds_only_its_git_link(folder: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        if entry?.file_name() != ".git" {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ensure_worktree_path_is_not_symlink(task_id: TaskId, path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::NotOwned {
            task_id,
            reason: "the worktree path is a symbolic link".to_owned(),
        }),
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn is_base_checkout_refusal(stderr: &str) -> bool {
    stderr.contains("would be overwritten by merge")
        || stderr.contains("would be removed by merge")
        || stderr.contains("would lose untracked files")
}

fn review_command(args: Vec<OsString>) -> Vec<OsString> {
    let mut command = argv![
        "--no-pager",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "diff.external=",
    ];
    command.extend(args);
    command
}

fn read_diff_prefix(path: &Path) -> Result<(String, bool)> {
    use std::io::Read;

    let size = std::fs::metadata(path)?.len();
    let amount = usize::try_from(size.min(REVIEW_DIFF_INLINE_CAP as u64)).map_err(|error| {
        Error::MalformedOutput(format!("diff size did not fit in memory: {error}"))
    })?;
    let mut bytes = vec![0_u8; amount];
    std::fs::File::open(path)?.read_exact(&mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if text.len() > REVIEW_DIFF_INLINE_CAP {
        let mut end = REVIEW_DIFF_INLINE_CAP;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Ok((text, size > REVIEW_DIFF_INLINE_CAP as u64))
}

fn parse_review_numstat(bytes: &[u8], limit: usize) -> Result<(Vec<ReviewFileStat>, bool)> {
    let mut files = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let Some(end) = bytes[position..].iter().position(|byte| *byte == 0) else {
            break;
        };
        let first = &bytes[position..position + end];
        position += end + 1;
        if first.is_empty() {
            continue;
        }
        let Some(first_tab) = first.iter().position(|byte| *byte == b'\t') else {
            return Err(Error::MalformedOutput(
                "unexpected git numstat record".to_owned(),
            ));
        };
        let Some(second_tab) = first[first_tab + 1..]
            .iter()
            .position(|byte| *byte == b'\t')
            .map(|index| first_tab + 1 + index)
        else {
            return Err(Error::MalformedOutput(
                "unexpected git numstat record".to_owned(),
            ));
        };
        let added = parse_review_numstat_count(&first[..first_tab])?;
        let deleted = parse_review_numstat_count(&first[first_tab + 1..second_tab])?;
        let remainder = &first[second_tab + 1..];
        let path = if remainder.is_empty() {
            let Some((from, next)) = nul_field(bytes, position) else {
                break;
            };
            position = next;
            let Some((to, next)) = nul_field(bytes, position) else {
                break;
            };
            position = next;
            format!("{} => {}", lossy(from), lossy(to))
        } else {
            lossy(remainder)
        };
        if files.len() == limit {
            return Ok((files, true));
        }
        files.push(ReviewFileStat {
            path,
            added,
            deleted,
        });
    }
    Ok((files, false))
}

fn nul_field(bytes: &[u8], position: usize) -> Option<(&[u8], usize)> {
    let end = bytes[position..].iter().position(|byte| *byte == 0)?;
    Some((&bytes[position..position + end], position + end + 1))
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_review_numstat_count(bytes: &[u8]) -> Result<Option<u64>> {
    if bytes == b"-" {
        return Ok(None);
    }
    let text = std::str::from_utf8(bytes).map_err(|error| {
        Error::MalformedOutput(format!("git numstat count was not UTF-8: {error}"))
    })?;
    text.parse::<u64>()
        .map(Some)
        .map_err(|error| Error::MalformedOutput(format!("unexpected git numstat count: {error}")))
}

fn without_credentials(url: &str) -> String {
    let url = url.trim();
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let address = rest.rsplit_once('@').map_or(rest, |(_, address)| address);
    let address = address.split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}{address}")
}

fn parse_devin_repo_id(url: &str) -> Option<String> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("git@github.com:") {
        return github_repo_path(rest);
    }
    for scheme in ["https://", "http://", "ssh://"] {
        let Some(rest) = url.strip_prefix(scheme) else {
            continue;
        };
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .split(':')
            .next()
            .unwrap_or("");
        if host == "github.com" {
            return github_repo_path(path);
        }
        return None;
    }
    None
}

fn github_repo_path(path: &str) -> Option<String> {
    let path = path
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or_else(|| path.trim_end_matches('/'));
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() || path.contains('%') {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn stdout_line(output: process::Executed) -> Result<String> {
    let text = String::from_utf8(output.stdout)
        .map_err(|e| Error::MalformedOutput(format!("git output was not UTF-8: {e}")))?;
    let without_lf = text.strip_suffix('\n').unwrap_or(&text);
    Ok(without_lf
        .strip_suffix('\r')
        .unwrap_or(without_lf)
        .to_owned())
}

fn repository_candidates(bytes: &[u8]) -> Vec<PathBuf> {
    let mut candidates = std::collections::BTreeSet::new();
    for field in bytes.split(|byte| *byte == 0) {
        if field.is_empty() {
            continue;
        }
        let path = git_path(field);
        let mut candidate = PathBuf::new();
        for component in path.components() {
            candidate.push(component.as_os_str());
            candidates.insert(candidate.clone());
        }
    }
    candidates.into_iter().collect()
}

#[cfg(unix)]
fn git_path(field: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;

    PathBuf::from(OsStr::from_bytes(field))
}

#[cfg(not(unix))]
fn git_path(field: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(field).into_owned())
}

fn parse_dirty_files(bytes: &[u8]) -> Result<Vec<DirtyFile>> {
    let mut fields = bytes
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    let mut files = Vec::new();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            return Err(Error::MalformedOutput(
                "unexpected git status record".to_owned(),
            ));
        }
        let index_status = entry[0] as char;
        let worktree_status = entry[1] as char;
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        let original_path =
            if matches!(index_status, 'R' | 'C') || matches!(worktree_status, 'R' | 'C') {
                fields
                    .next()
                    .map(|original| String::from_utf8_lossy(original).into_owned())
            } else {
                None
            };
        files.push(DirtyFile {
            path,
            original_path,
            index_status,
            worktree_status,
        });
    }
    Ok(files)
}

fn parse_worktrees(bytes: &[u8]) -> Result<Vec<(PathBuf, Option<String>)>> {
    let mut records = Vec::new();
    let mut path = None::<PathBuf>;
    let mut branch = None::<String>;
    for field in bytes.split(|byte| *byte == 0) {
        if field.is_empty() {
            if let Some(path) = path.take() {
                records.push((path, branch.take()));
            }
            continue;
        }
        if let Some(rest) = field.strip_prefix(b"worktree ") {
            if path
                .replace(PathBuf::from(String::from_utf8_lossy(rest).into_owned()))
                .is_some()
            {
                return Err(Error::MalformedOutput(
                    "a git worktree record had two paths".to_owned(),
                ));
            }
        } else if let Some(rest) = field.strip_prefix(b"branch ") {
            branch = Some(String::from_utf8_lossy(rest).into_owned());
        }
    }
    if let Some(path) = path.take() {
        records.push((path, branch.take()));
    }
    Ok(records)
}

fn valid_review_checkout_name(name: &str) -> bool {
    !name.is_empty()
        && Path::new(name)
            .components()
            .eq([Component::Normal(OsStr::new(name))])
}
