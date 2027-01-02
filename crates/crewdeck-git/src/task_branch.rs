use std::path::Path;

use crewdeck_types::{TaskId, crash_point};

use crate::process::argv;
use crate::{Error, Git, Result, ensure_worktree_path_is_not_symlink, stdout_line};

pub(crate) const SHARED_PREFIX: &str = "crewdeck/task/";
pub(crate) const LOCAL_PREFIX: &str = "crewdeck/work/";
const LOCAL_NAME: &str = "/task";
const CARRY_MESSAGE: &str = "crewdeck: the task branch moved to its own folder";
pub const HELD_REF_FOLDER: &str = "keep";

pub(crate) fn is_task_branch(name: &str) -> bool {
    let name = name.to_uppercase().to_lowercase();
    name.starts_with(SHARED_PREFIX) || name.starts_with(LOCAL_PREFIX)
}

pub(crate) fn branch_ref(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

#[must_use]
pub fn shared_name(branch: String) -> String {
    branch
        .strip_prefix(LOCAL_PREFIX)
        .and_then(|rest| rest.strip_suffix(LOCAL_NAME))
        .and_then(|id| id.parse::<TaskId>().ok())
        .filter(|task_id| Git::local_branch_name(*task_id) == branch)
        .map_or(branch, Git::branch_name)
}

fn task_of(branch: &str) -> Option<TaskId> {
    let task_id = branch.strip_prefix(SHARED_PREFIX)?.parse::<TaskId>().ok()?;
    (Git::branch_name(task_id) == branch).then_some(task_id)
}

fn not_owned(task_id: TaskId, reason: &str) -> Error {
    Error::NotOwned {
        task_id,
        reason: reason.to_owned(),
    }
}

impl Git {
    #[must_use]
    pub fn branch_name(task_id: TaskId) -> String {
        format!("{SHARED_PREFIX}{task_id}")
    }

    #[must_use]
    pub fn local_branch_name(task_id: TaskId) -> String {
        format!("{LOCAL_PREFIX}{task_id}{LOCAL_NAME}")
    }

    pub async fn task_branch_exists(&self, task_id: TaskId) -> Result<bool> {
        Ok(self
            .branch_exists(&Self::local_branch_name(task_id))
            .await?
            || self.branch_exists(&Self::branch_name(task_id)).await?)
    }

    pub async fn has_recorded_base(&self, task_id: TaskId) -> Result<bool> {
        let branch = Self::local_branch_name(task_id);
        Ok(self.configured_base_if_present(&branch).await?.is_some())
    }

    pub async fn local_base(&self, base: &str) -> Result<String> {
        let Some(task_id) = task_of(base) else {
            return Ok(base.to_owned());
        };
        let local = Self::local_branch_name(task_id);
        let is_carried = self.symbolic_target(&Self::marker_ref(task_id)).await?
            == Some(branch_ref(&local))
            || !self.ref_exists(&branch_ref(base)).await?;
        Ok(if is_carried { local } else { base.to_owned() })
    }

    pub(crate) async fn target_below(&self, task_id: TaskId, base: &str) -> Result<Option<String>> {
        let mut passed = vec![task_id];
        let mut target = base.to_owned();
        while let Some(lower) = task_of(&target) {
            if passed.contains(&lower) {
                return Ok(None);
            }
            passed.push(lower);
            let branch = self.local_base(&target).await?;
            let Some(next) = self.configured_base_if_present(&branch).await? else {
                return Ok(None);
            };
            target = next;
        }
        Ok(Some(target))
    }

    pub(crate) async fn base_ref(&self, base: &str) -> Result<String> {
        Ok(branch_ref(&self.local_base(base).await?))
    }

    async fn symbolic_target(&self, reference: &str) -> Result<Option<String>> {
        self.symbolic_target_in(&self.repo, reference).await
    }

    async fn symbolic_target_in(&self, dir: &Path, reference: &str) -> Result<Option<String>> {
        let output = self
            .execute(dir, argv!["symbolic-ref", "-q", reference.to_owned()])
            .await?;
        if output.status.success() {
            Ok(Some(stdout_line(output)?))
        } else if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err(output.failure())
        }
    }

    pub(crate) async fn carry_over(&self, task_id: TaskId) -> Result<()> {
        let shared_branch = Self::branch_name(task_id);
        if self
            .configured_base_if_present(&shared_branch)
            .await?
            .is_none()
        {
            return Ok(());
        }
        let local_branch = Self::local_branch_name(task_id);
        let shared = branch_ref(&shared_branch);
        let local = branch_ref(&local_branch);
        let marker = Self::marker_ref(task_id);
        let marked = self.symbolic_target(&marker).await?;
        if marked
            .as_ref()
            .is_some_and(|target| *target != shared && *target != local)
        {
            return Err(not_owned(task_id, "the branch marker points elsewhere"));
        }
        if self.symbolic_target(&shared).await?.is_some()
            || self.symbolic_target(&local).await?.is_some()
        {
            return Err(not_owned(
                task_id,
                "the task branch only points to another branch",
            ));
        }
        let path = self.worktree_path(task_id);
        ensure_worktree_path_is_not_symlink(task_id, &path)?;
        let checked_out = if path.is_dir() {
            let head = self
                .symbolic_target_in(&path, "HEAD")
                .await?
                .ok_or_else(|| not_owned(task_id, "the worktree is detached"))?;
            if head != shared && head != local {
                return Err(not_owned(task_id, "the worktree is on another branch"));
            }
            Some(head)
        } else {
            None
        };
        let work = self.commit_of(&shared).await?;
        let copy = self.commit_of(&local).await?;
        if work.is_none() && copy.is_none() && checked_out.is_some() {
            return Err(not_owned(task_id, "the task branch is missing"));
        }
        if let Some(work) = &work {
            self.copy_task_branch(task_id, work, copy, checked_out.as_ref() == Some(&local))
                .await?;
            crash_point("git.carry.after-branch");
        }
        if checked_out.is_some_and(|head| head == shared) {
            self.run(
                &path,
                argv!["symbolic-ref", "-m", CARRY_MESSAGE, "HEAD", local.clone()],
            )
            .await?;
            crash_point("git.carry.after-head");
        }
        if let Some(work) = work {
            self.run(
                &self.repo,
                argv!["update-ref", "--no-deref", "-d", shared, work],
            )
            .await?;
            crash_point("git.carry.after-delete");
        }
        if marked.is_some_and(|target| target != local) {
            self.run(&self.repo, argv!["symbolic-ref", marker, local])
                .await?;
            crash_point("git.carry.after-marker");
        }
        self.run(
            &self.repo,
            argv![
                "config",
                "--rename-section",
                format!("branch.{shared_branch}"),
                format!("branch.{local_branch}"),
            ],
        )
        .await?;
        Ok(())
    }

    async fn copy_task_branch(
        &self,
        task_id: TaskId,
        work: &str,
        copy: Option<String>,
        works_on_copy: bool,
    ) -> Result<()> {
        let expected = match copy {
            None => String::new(),
            Some(copy) if copy == work => return Ok(()),
            Some(copy) if works_on_copy => {
                if self.is_ancestor(&self.repo, work, &copy).await? {
                    return Ok(());
                }
                return Err(self.two_branches(task_id));
            }
            Some(copy) if self.is_ancestor(&self.repo, &copy, work).await? => copy,
            Some(_) => return Err(self.two_branches(task_id)),
        };
        self.run(
            &self.repo,
            argv![
                "update-ref",
                "--no-deref",
                "-m",
                CARRY_MESSAGE,
                branch_ref(&Self::local_branch_name(task_id)),
                work.to_owned(),
                expected,
            ],
        )
        .await?;
        Ok(())
    }

    fn two_branches(&self, task_id: TaskId) -> Error {
        Error::NotOwned {
            task_id,
            reason: format!(
                "both {} and {} exist with different work, so crewdeck changed neither",
                Self::branch_name(task_id),
                Self::local_branch_name(task_id)
            ),
        }
    }

    pub(crate) async fn remove_ref_folders(&self, task_id: TaskId) -> Result<()> {
        let common = self
            .run(&self.repo, argv!["rev-parse", "--git-common-dir"])
            .await?;
        let common = self.repo.join(stdout_line(common)?);
        let folder = format!("refs/heads/{LOCAL_PREFIX}{task_id}");
        for unused in [
            common.join(&folder).join(HELD_REF_FOLDER),
            common.join(&folder),
            common.join("logs").join(&folder),
        ] {
            let _ = std::fs::remove_dir(unused);
        }
        Ok(())
    }
}
